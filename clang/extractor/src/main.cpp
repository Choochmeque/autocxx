// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

// autocxx-clang: reads one request, parses it with Clang and writes one
// response. See the autocxx-clang crate for the protocol.

#include "compat.h"
#include "request.h"
#include "session.h"

#include "clang/AST/ASTConsumer.h"
#include "clang/Basic/Version.h"
#include "clang/Frontend/CompilerInstance.h"
#include "clang/Frontend/FrontendAction.h"
#include "clang/Tooling/Tooling.h"
#include "llvm/Support/FileSystem.h"
#include "llvm/Support/JSON.h"
#include "llvm/Support/MemoryBuffer.h"
#include "llvm/Support/Path.h"
#include "llvm/Support/Signals.h"
#include "llvm/Support/VirtualFileSystem.h"
#include "llvm/Support/raw_ostream.h"

#include <string>
#include <vector>

#ifndef AUTOCXX_CLANG_VERSION
#define AUTOCXX_CLANG_VERSION "0.0.0"
#endif
#ifndef AUTOCXX_CLANG_DEFAULT_RESOURCE_DIR
#define AUTOCXX_CLANG_DEFAULT_RESOURCE_DIR ""
#endif

using namespace clang;
namespace json = llvm::json;

namespace acx {
namespace {

constexpr int kExitAnswered = 0;
constexpr int kExitRefused = 2;

int64_t elapsedUs(Clock::time_point Since) {
  return std::chrono::duration_cast<std::chrono::microseconds>(Clock::now() - Since).count();
}

json::Object tool(const std::string &ResourceDir) {
  return json::Object{{"version", AUTOCXX_CLANG_VERSION},
                      {"llvm_version", LLVM_VERSION_STRING},
                      {"clang_version", getClangFullVersion()},
                      {"resource_dir", ResourceDir}};
}

// Every response carries every key, so the client can read it strictly.
json::Object envelope(const std::string &Status, json::Array Errors, const std::string &ResourceDir) {
  return json::Object{
      {"protocol", kProtocol},
      {"tool", tool(ResourceDir)},
      {"status", Status},
      {"errors", std::move(Errors)},
      {"target", nullptr},
      {"files", json::Object{{"prefixes", json::Array{}}, {"entries", json::Array{}}}},
      {"dependencies", nullptr},
      {"selectors", json::Array{}},
      {"instantiations", json::Array{}},
      {"constants", json::Array{}},
      {"macros", json::Array{}},
      {"decls", json::Array{}},
      {"types", json::Array{}},
      {"overload_sets", json::Array{}},
      {"invalid_decls", json::Array{}},
      {"diagnostics", json::Array{}},
      {"sema", json::Object{{"forced_implicit_members", 0},
                            {"resolved_exception_specs", 0},
                            {"completed_specializations", 0},
                            {"passes", 0}}},
  };
}

int emit(json::Object O, int Code) {
  llvm::outs() << json::Value(std::move(O)) << "\n";
  llvm::outs().flush();
  return Code;
}

int refuse(const std::string &Code, const std::string &Message) {
  return emit(envelope("error", json::Array{json::Object{{"code", Code}, {"message", Message}}}, ""), kExitRefused);
}

std::string absUnder(const std::string &WD, const std::string &P) {
  llvm::SmallString<256> S;
  if (llvm::sys::path::is_absolute(P)) {
    S = P;
  } else {
    S = WD;
    llvm::sys::path::append(S, P);
  }
  llvm::sys::path::remove_dots(S, true);
  return std::string(S.str());
}

bool hasResourceHeaders(llvm::StringRef Dir) {
  llvm::SmallString<256> Probe(Dir);
  llvm::sys::path::append(Probe, "include", "stddef.h");
  return llvm::sys::fs::exists(Probe);
}

// The request's choice, then `<exe>/../lib/clang/<major>` as Clang's own
// driver lays it out, then the LLVM this tool was built against.
std::string pickResourceDir(const Request &R, const std::string &Exe) {
  if (!R.resourceDir.empty())
    return R.resourceDir;
  llvm::SmallString<256> Beside(llvm::sys::path::parent_path(Exe));
  llvm::sys::path::append(Beside, "..", "lib", "clang", std::to_string(LLVM_VERSION_MAJOR));
  llvm::sys::path::remove_dots(Beside, true);
  if (hasResourceHeaders(Beside))
    return std::string(Beside.str());
  return AUTOCXX_CLANG_DEFAULT_RESOURCE_DIR;
}

bool namesStandard(const std::string &A) {
  llvm::StringRef S(A);
  return S.starts_with("-std=") || S.starts_with("--std=") || S.starts_with("/std:") || S.starts_with("-std:");
}

class Consumer : public ASTConsumer {
public:
  Consumer(CompilerInstance &CI, Session &S) : CI(CI), S(S) {}
  // Sema reports its changes to the consumer's listener.
  ASTMutationListener *GetASTMutationListener() override { return &S.mutations; }
  void HandleTranslationUnit(ASTContext &) override {
    S.parseUs = elapsedUs(S.start);
    S.reachedConsumer = true;
    buildFiles(CI, S);
    // After a fatal error the AST is not worth reading: sizes come out wrong.
    if (CI.getDiagnostics().hasFatalErrorOccurred())
      return;
    for (const Diag &D : S.diags.diags)
      if (D.phase == Phase::Driver && D.isError())
        return;
    S.diags.phase = Phase::Extraction;
    Clock::time_point T = Clock::now();
    extractGraph(CI, S);
    S.extractUs = elapsedUs(T);
  }

private:
  CompilerInstance &CI;
  Session &S;
};

class Action : public ASTFrontendAction {
public:
  explicit Action(Session &S) : S(S) {}
  std::unique_ptr<ASTConsumer> CreateASTConsumer(CompilerInstance &CI, StringRef) override {
    S.diags.phase = Phase::Parse;
    return std::make_unique<Consumer>(CI, S);
  }

private:
  Session &S;
};

const char *phaseName(Phase P) {
  switch (P) {
  case Phase::Driver:
    return "driver";
  case Phase::Parse:
    return "parse";
  case Phase::Extraction:
    return "extraction";
  }
  return "parse";
}

json::Value attribution(const Attribution &A, const Session &S) {
  switch (A.kind) {
  case Attribution::Kind::None:
    return nullptr;
  case Attribution::Kind::Instantiation:
    return json::Object{{"kind", "instantiation"}, {"index", A.index}};
  case Attribution::Kind::Constant:
    return json::Object{{"kind", "constant"}, {"index", A.index}};
  case Attribution::Kind::Decl:
    if (auto It = S.declIds.find(A.decl); It != S.declIds.end())
      return json::Object{{"kind", "decl"}, {"decl", It->second}};
    // Sema work for a declaration the last pass no longer reached.
    return json::Object{{"kind", "decl"}, {"decl", nullptr}};
  }
  return nullptr;
}

// The synthetic main file: the header, then one line per instantiation and
// three per constant, each line remembered for attribution.
std::string syntheticMain(const std::string &Header, Session &S) {
  const Request &R = *S.req;
  std::string Main = "#include \"" + Header + "\"\n";
  unsigned Line = 2;
  for (size_t I = 0; I < R.instantiations.size(); ++I) {
    S.diags.synthLines[Line++] = {Attribution::Kind::Instantiation, static_cast<int64_t>(I)};
    Main += "using __autocxx_inst_" + std::to_string(I) + " = " + R.instantiations[I].canonical + ";\n";
  }
  for (size_t I = 0; I < R.constants.size(); ++I) {
    const std::string &Name = R.constants[I].canonical;
    if (!isIdentifier(Name))
      continue;
    for (unsigned K = 0; K < 3; ++K)
      S.diags.synthLines[Line++] = {Attribution::Kind::Constant, static_cast<int64_t>(I)};
    Main += "#ifdef " + Name + "\n[[maybe_unused]] static const auto __autocxx_const_" + std::to_string(I) + " = (" +
            Name + ");\n#endif\n";
  }
  return Main;
}

int run(Request &R, const std::string &Exe) {
  if (R.protocol != kProtocol)
    return refuse("protocol_mismatch",
                  "the request speaks protocol " + std::to_string(R.protocol) + ", this tool " +
                      std::to_string(kProtocol));
  Session S;
  S.req = &R;
  S.start = Clock::now();
  if (R.workingDir.empty()) {
    llvm::SmallString<256> Cwd;
    if (llvm::sys::fs::current_path(Cwd))
      return refuse("bad_request", "no 'working_dir' and the current directory cannot be read");
    R.workingDir = std::string(Cwd.str());
  }
  auto Mem = llvm::makeIntrusiveRefCnt<llvm::vfs::InMemoryFileSystem>();
  auto Overlay = llvm::makeIntrusiveRefCnt<llvm::vfs::OverlayFileSystem>(llvm::vfs::getRealFileSystem());
  Overlay->pushOverlay(Mem);
  std::string Header;
  if (R.inMemory) {
    R.inputFile.name = absUnder(R.workingDir, R.inputFile.name);
    Header = R.inputFile.name;
    Mem->addFile(Header, 0, llvm::MemoryBuffer::getMemBufferCopy(R.inputFile.contents));
  } else {
    Header = absUnder(R.workingDir, R.inputPath);
    if (!llvm::sys::fs::exists(Header))
      return refuse("input_not_found", Header);
  }
  for (VirtualFile &V : R.files) {
    V.name = absUnder(R.workingDir, V.name);
    Mem->addFile(V.name, 0, llvm::MemoryBuffer::getMemBufferCopy(V.contents));
  }
  llvm::SmallString<256> Synth(R.workingDir);
  llvm::sys::path::append(Synth, "__autocxx_request__.cpp");
  S.synthPath = std::string(Synth.str());
  S.diags.synthPath = S.synthPath;
  Mem->addFile(S.synthPath, 0, llvm::MemoryBuffer::getMemBufferCopy(syntheticMain(Header, S)));
  if (Overlay->setCurrentWorkingDirectory(R.workingDir))
    return refuse("bad_request", "the working directory " + R.workingDir + " cannot be used");

  FileSystemOptions FSO;
  FSO.WorkingDir = R.workingDir;
  auto Files = llvm::makeIntrusiveRefCnt<FileManager>(FSO, Overlay);
  S.resourceDir = pickResourceDir(R, Exe);
  // The MSVC target defaults to delayed template parsing, which leaves
  // template bodies unparsed, and to C++14.
  std::vector<std::string> Argv = {Exe, "-fsyntax-only", "-x", "c++", "-fno-delayed-template-parsing"};
  if (std::none_of(R.args.begin(), R.args.end(), namesStandard))
    Argv.push_back("-std=c++17");
  if (!S.resourceDir.empty())
    Argv.push_back("-resource-dir=" + S.resourceDir);
  Argv.insert(Argv.end(), R.args.begin(), R.args.end());
  Argv.push_back(S.synthPath);
  tooling::ToolInvocation Inv(Argv, std::make_unique<Action>(S), Files.get());
  Inv.setDiagnosticConsumer(&S.diags);
  // The result says little: a driver error still returns success.
  Inv.run();
  Clock::time_point SerializeStart = Clock::now();

  int64_t Errors = 0;
  bool Driver = false;
  bool Fatal = false;
  json::Array Diags;
  for (const Diag &D : S.diags.diags) {
    if (D.isError() && D.phase == Phase::Driver)
      Driver = true;
    if (D.level == "fatal")
      Fatal = true;
    if (D.isError() && D.attribution.kind == Attribution::Kind::None)
      ++Errors;
    json::Value Loc = nullptr;
    if (int64_t F = D.file.empty() ? -1 : S.files.use(D.file); F >= 0)
      Loc = json::Object{{"file", F}, {"line", static_cast<int64_t>(D.line)}, {"col", static_cast<int64_t>(D.col)}};
    Diags.push_back(json::Object{{"level", D.level},
                                 {"message", D.message},
                                 {"loc", std::move(Loc)},
                                 {"phase", phaseName(D.phase)},
                                 {"attribution", attribution(D.attribution, S)}});
  }
  std::string Status = "ok";
  json::Array Errs;
  if (Driver) {
    Status = "error";
    Errs.push_back(json::Object{{"code", "driver_error"}, {"message", "the compiler driver rejected the arguments"}});
  } else if (Fatal) {
    Status = "error";
    Errs.push_back(json::Object{{"code", "fatal_error"}, {"message", "the parse stopped at a fatal error"}});
  } else if (S.unstable) {
    Status = "error";
    Errs.push_back(json::Object{{"code", "unstable_state"},
                                {"message", "the translation unit kept changing while facts were read"}});
  } else if (!S.extracted) {
    Status = "error";
    Errs.push_back(json::Object{{"code", "no_ast"}, {"message", "the parse produced no AST"}});
  } else if (Errors > 0) {
    Status = "partial";
    Errs.push_back(json::Object{{"code", "clang_errors"}, {"message", std::to_string(Errors) + " error(s)"}});
  }
  json::Object Res = envelope(Status, std::move(Errs), S.resourceDir);
  Res["diagnostics"] = std::move(Diags);
  if (S.reachedConsumer)
    Res["dependencies"] = dependencies(S);
  Res["files"] = json::Object{{"prefixes", std::move(S.files.prefixes)}, {"entries", std::move(S.files.entries)}};
  // Facts after a driver or fatal error are refused.
  if (Status != "error")
    for (auto &KV : S.graph)
      Res[KV.first] = std::move(KV.second);
  int Code = Status == "error" ? kExitRefused : kExitAnswered;
  emit(std::move(Res), Code);
  if (R.timing) {
    json::Object T{{"parse", S.parseUs},
                   {"extract", S.extractUs},
                   {"serialize", elapsedUs(SerializeStart)},
                   {"total", elapsedUs(S.start)}};
    llvm::errs() << "autocxx-clang-timing " << json::Value(std::move(T)) << "\n";
    llvm::errs().flush();
  }
  return Code;
}

const char *kUsage = "usage:\n"
                     "  autocxx-clang                 read a JSON request on stdin\n"
                     "  autocxx-clang version         print the protocol and versions\n"
                     "  autocxx-clang extract --input FILE [--select NAME]... [--instantiate TYPE]...\n"
                     "                [--constant NAME]... [--closure selected|reachable]\n"
                     "                [--dependencies none|paths|include_edges] [--timing]\n"
                     "                [-- CLANG_ARGS...]\n";

int cli(int Argc, char **Argv, Request &R) {
  RawLists Raw;
  for (int I = 2; I < Argc; ++I) {
    std::string A = Argv[I];
    bool HasValue = I + 1 < Argc;
    if (A == "--") {
      for (++I; I < Argc; ++I)
        R.args.push_back(Argv[I]);
      break;
    }
    if (HasValue && A == "--input")
      R.inputPath = Argv[++I];
    else if (HasValue && A == "--select")
      Raw.selectors.push_back(Argv[++I]);
    else if (HasValue && A == "--instantiate")
      Raw.instantiations.push_back(Argv[++I]);
    else if (HasValue && A == "--constant")
      Raw.constants.push_back(Argv[++I]);
    else if (HasValue && A == "--closure") {
      std::string C = Argv[++I];
      if (C != "selected" && C != "reachable")
        return refuse("bad_request", "--closure must be selected or reachable");
      R.closure = C == "reachable" ? Closure::Reachable : Closure::Selected;
    } else if (HasValue && A == "--dependencies") {
      if (!parseDependencies(Argv[++I], R.dependencies))
        return refuse("bad_request", "--dependencies must be none, paths or include_edges");
    } else if (A == "--timing")
      R.timing = true;
    else
      return refuse("bad_request", "unknown option " + A + "\n" + kUsage);
  }
  if (R.inputPath.empty())
    return refuse("bad_request", std::string("--input is required\n") + kUsage);
  RequestError E;
  if (!canonicalise(Raw, R, E))
    return refuse(E.code, E.message);
  return -1;
}

} // namespace
} // namespace acx

int main(int Argc, char **Argv) {
  llvm::sys::PrintStackTraceOnErrorSignal(Argv[0]);
  std::string Exe = llvm::sys::fs::getMainExecutable(Argv[0], reinterpret_cast<void *>(&main));
  acx::Request R;
  if (Argc >= 2) {
    std::string Cmd = Argv[1];
    if (Cmd == "version" && Argc == 2) {
      acx::emit(json::Object{{"protocol", acx::kProtocol}, {"tool", acx::tool(acx::pickResourceDir(R, Exe))}}, 0);
      return 0;
    }
    if (Cmd == "extract") {
      int Rc = acx::cli(Argc, Argv, R);
      return Rc >= 0 ? Rc : acx::run(R, Exe);
    }
    return acx::refuse("bad_request", std::string("unknown command ") + Cmd + "\n" + acx::kUsage);
  }
  llvm::ErrorOr<std::unique_ptr<llvm::MemoryBuffer>> Buf = llvm::MemoryBuffer::getSTDIN();
  if (!Buf)
    return acx::refuse("bad_request", "stdin cannot be read");
  llvm::Expected<json::Value> V = json::parse((*Buf)->getBuffer());
  if (!V)
    return acx::refuse("bad_request", "malformed JSON: " + llvm::toString(V.takeError()));
  acx::RequestError E;
  if (!acx::parseRequest(*V, R, E))
    return acx::refuse(E.code, E.message);
  return acx::run(R, Exe);
}
