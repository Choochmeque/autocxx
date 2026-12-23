// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

#include "request.h"

#include <algorithm>
#include <cctype>
#include <map>
#include <set>

namespace json = llvm::json;

namespace acx {

namespace {

bool identChar(char C) { return std::isalnum(static_cast<unsigned char>(C)) || C == '_'; }

bool strings(const json::Object &O, const char *Key, std::vector<std::string> &Out, RequestError &E) {
  const json::Value *V = O.get(Key);
  if (!V)
    return true;
  const json::Array *A = V->getAsArray();
  if (!A) {
    E = {"bad_request", std::string("'") + Key + "' must be an array of strings"};
    return false;
  }
  for (const json::Value &Item : *A) {
    std::optional<llvm::StringRef> S = Item.getAsString();
    if (!S) {
      E = {"bad_request", std::string("'") + Key + "' must be an array of strings"};
      return false;
    }
    Out.push_back(S->str());
  }
  return true;
}

bool virtualFile(const json::Value &V, const char *What, VirtualFile &Out, RequestError &E) {
  const json::Object *O = V.getAsObject();
  std::optional<llvm::StringRef> Name = O ? O->getString("name") : std::nullopt;
  std::optional<llvm::StringRef> Contents = O ? O->getString("contents") : std::nullopt;
  if (!Name || !Contents || O->size() != 2) {
    E = {"bad_request", std::string(What) + " needs exactly 'name' and 'contents'"};
    return false;
  }
  Out = {Name->str(), Contents->str()};
  return true;
}

// Groups spellings by their normalised form, in byte order of that form.
bool group(const std::vector<std::string> &Raw, const char *What, std::vector<Requested> &Out, RequestError &E) {
  std::map<std::string, std::set<std::string>> ByName;
  for (const std::string &S : Raw) {
    std::string N = normaliseName(S);
    if (N.empty()) {
      E = {"bad_request", std::string("empty name in '") + What + "'"};
      return false;
    }
    ByName[N].insert(S);
  }
  for (auto &Entry : ByName)
    Out.push_back({Entry.first, std::vector<std::string>(Entry.second.begin(), Entry.second.end())});
  return true;
}

} // namespace

bool parseDependencies(llvm::StringRef S, Dependencies &Out) {
  if (S == "none")
    Out = Dependencies::None;
  else if (S == "paths")
    Out = Dependencies::Paths;
  else if (S == "include_edges")
    Out = Dependencies::IncludeEdges;
  else
    return false;
  return true;
}

bool isIdentifier(const std::string &S) {
  if (S.empty() || std::isdigit(static_cast<unsigned char>(S[0])))
    return false;
  return std::all_of(S.begin(), S.end(), identChar);
}

std::string normaliseName(const std::string &S) {
  std::string Out;
  bool PendingSpace = false;
  for (char C : S) {
    if (std::isspace(static_cast<unsigned char>(C))) {
      PendingSpace = !Out.empty();
      continue;
    }
    if (PendingSpace && identChar(C) && identChar(Out.back()))
      Out += ' ';
    PendingSpace = false;
    Out += C;
  }
  if (Out.size() >= 2 && Out[0] == ':' && Out[1] == ':')
    Out.erase(0, 2);
  return Out;
}

bool canonicalise(const RawLists &Raw, Request &R, RequestError &E) {
  // A selector naming a specialization is answered by instantiating it.
  std::vector<std::string> Inst = Raw.instantiations;
  for (const std::string &S : Raw.selectors)
    if (S.find('<') != std::string::npos)
      Inst.push_back(S);
  return group(Raw.selectors, "select", R.selectors, E) && group(Inst, "instantiate", R.instantiations, E) &&
         group(Raw.constants, "constants", R.constants, E);
}

bool parseRequest(const json::Value &V, Request &R, RequestError &E) {
  static const std::set<std::string> Known = {"protocol", "working_dir", "input",       "files",
                                              "args",     "select",      "instantiate", "constants",
                                              "closure",  "dependencies", "resource_dir",
                                              "timing"};
  const json::Object *O = V.getAsObject();
  if (!O) {
    E = {"bad_request", "the request is not a JSON object"};
    return false;
  }
  // json::Object is a hash table: the first unknown key in byte order is
  // named, so the message does not depend on hashing.
  std::set<std::string> Unknown;
  for (const auto &KV : *O)
    if (!Known.count(KV.first.str()))
      Unknown.insert(KV.first.str());
  if (!Unknown.empty()) {
    E = {"bad_request", "unknown request key '" + *Unknown.begin() + "'"};
    return false;
  }
  const json::Value *PV = O->get("protocol");
  if (!PV) {
    E = {"bad_request", "missing 'protocol'"};
    return false;
  }
  std::optional<int64_t> P = PV->getAsInteger();
  if (!P) {
    E = {"bad_request", "'protocol' must be an integer in the signed 64-bit range"};
    return false;
  }
  // Kept at full width: a number outside int compares unequal instead of
  // wrapping onto a valid one.
  R.protocol = *P;
  if (const json::Value *WD = O->get("working_dir")) {
    std::optional<llvm::StringRef> S = WD->getAsString();
    if (!S) {
      E = {"bad_request", "'working_dir' must be a string"};
      return false;
    }
    R.workingDir = S->str();
  }
  const json::Object *In = O->getObject("input");
  if (!In) {
    E = {"bad_request", "missing object 'input'"};
    return false;
  }
  if (std::optional<llvm::StringRef> Path = In->getString("path"); Path && In->size() == 1) {
    R.inputPath = Path->str();
  } else if (In->get("name")) {
    if (!virtualFile(*O->get("input"), "'input'", R.inputFile, E))
      return false;
    R.inMemory = true;
  } else {
    E = {"bad_request", "'input' needs 'path' alone, or 'name' and 'contents'"};
    return false;
  }
  if (const json::Value *Files = O->get("files")) {
    const json::Array *A = Files->getAsArray();
    if (!A) {
      E = {"bad_request", "'files' must be an array"};
      return false;
    }
    for (const json::Value &F : *A) {
      VirtualFile VF;
      if (!virtualFile(F, "every entry of 'files'", VF, E))
        return false;
      R.files.push_back(std::move(VF));
    }
    std::sort(R.files.begin(), R.files.end(),
              [](const VirtualFile &A, const VirtualFile &B) { return A.name < B.name; });
  }
  RawLists Raw;
  if (!strings(*O, "args", R.args, E) || !strings(*O, "select", Raw.selectors, E) ||
      !strings(*O, "instantiate", Raw.instantiations, E) || !strings(*O, "constants", Raw.constants, E))
    return false;
  if (const json::Value *C = O->get("closure")) {
    std::optional<llvm::StringRef> S = C->getAsString();
    if (S && *S == "selected") {
      R.closure = Closure::Selected;
    } else if (S && *S == "reachable") {
      R.closure = Closure::Reachable;
    } else {
      E = {"bad_request", "'closure' must be \"selected\" or \"reachable\""};
      return false;
    }
  }
  if (const json::Value *D = O->get("dependencies")) {
    std::optional<llvm::StringRef> S = D->getAsString();
    if (!S || !parseDependencies(*S, R.dependencies)) {
      E = {"bad_request", "'dependencies' must be \"none\", \"paths\" or \"include_edges\""};
      return false;
    }
  }
  if (const json::Value *RD = O->get("resource_dir")) {
    std::optional<llvm::StringRef> S = RD->getAsString();
    if (!S) {
      E = {"bad_request", "'resource_dir' must be a string"};
      return false;
    }
    R.resourceDir = S->str();
  }
  if (const json::Value *T = O->get("timing")) {
    std::optional<bool> B = T->getAsBoolean();
    if (!B) {
      E = {"bad_request", "'timing' must be a boolean"};
      return false;
    }
    R.timing = *B;
  }
  return canonicalise(Raw, R, E);
}

} // namespace acx
