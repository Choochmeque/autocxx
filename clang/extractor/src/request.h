// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

// The request half of protocol 1.

#ifndef AUTOCXX_CLANG_REQUEST_H
#define AUTOCXX_CLANG_REQUEST_H

#include "llvm/Support/JSON.h"

#include <cstdint>
#include <string>
#include <vector>

namespace acx {

constexpr int kProtocol = 1;

struct VirtualFile {
  std::string name;
  std::string contents;
};

// One requested name with every spelling that normalised to it.
struct Requested {
  std::string canonical;
  std::vector<std::string> spellings;
};

enum class Closure { Selected, Reachable };

// What the response says about the files the parse read. Locations name
// files in every mode.
enum class Dependencies { None, Paths, IncludeEdges };

struct Request {
  int64_t protocol = kProtocol;
  std::string workingDir;
  bool inMemory = false;
  std::string inputPath;
  VirtualFile inputFile;
  std::vector<VirtualFile> files;
  std::vector<std::string> args;
  std::vector<Requested> selectors;
  std::vector<Requested> instantiations;
  std::vector<Requested> constants;
  Closure closure = Closure::Selected;
  Dependencies dependencies = Dependencies::Paths;
  std::string resourceDir;
  bool timing = false;
};

struct RequestError {
  std::string code;
  std::string message;
};

// Strict: an unknown key or a value of the wrong type is a bad request.
bool parseRequest(const llvm::json::Value &V, Request &R, RequestError &E);

// Collects the raw names of one request list; `canonicalise` turns them into
// the sorted, deduplicated form the response is built from.
struct RawLists {
  std::vector<std::string> selectors, instantiations, constants;
};
bool canonicalise(const RawLists &Raw, Request &R, RequestError &E);

// Removes whitespace that does not separate two identifier characters,
// collapses the rest to one space and drops a leading `::`.
std::string normaliseName(const std::string &S);

bool isIdentifier(const std::string &S);

bool parseDependencies(llvm::StringRef S, Dependencies &Out);

} // namespace acx

#endif
