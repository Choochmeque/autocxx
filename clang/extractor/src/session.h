// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

// State shared by one run: the request, the diagnostics and the answer.

#ifndef AUTOCXX_CLANG_SESSION_H
#define AUTOCXX_CLANG_SESSION_H

#include "request.h"

#include "clang/AST/ASTMutationListener.h"
#include "clang/AST/DeclBase.h"
#include "clang/Basic/Diagnostic.h"
#include "clang/Frontend/CompilerInstance.h"
#include "llvm/Support/JSON.h"

#include <chrono>
#include <cstdint>
#include <map>
#include <string>
#include <vector>

namespace acx {

using Clock = std::chrono::steady_clock;

// Which part of the request a diagnostic belongs to. Diagnostics with no
// attribution belong to the user's headers. Sema work for one declaration is
// keyed by the declaration: ids are assigned only by the last pass.
struct Attribution {
  enum class Kind { None, Instantiation, Constant, Decl };
  Kind kind = Kind::None;
  int64_t index = 0;
  const clang::Decl *decl = nullptr;
};

enum class Phase { Driver, Parse, Extraction };

struct Diag {
  std::string level;
  std::string message;
  std::string file;
  unsigned line = 0;
  unsigned col = 0;
  Phase phase = Phase::Driver;
  Attribution attribution;
  bool isError() const { return level == "error" || level == "fatal"; }
};

class Collector : public clang::DiagnosticConsumer {
public:
  std::vector<Diag> diags;
  Phase phase = Phase::Driver;
  // Set while the extractor runs Sema on behalf of one request item.
  Attribution current;
  std::string synthPath;
  // Lines of the synthetic main file that belong to one request item.
  std::map<unsigned, Attribution> synthLines;

  void HandleDiagnostic(clang::DiagnosticsEngine::Level L, const clang::Diagnostic &Info) override;
};

// One file the parse read, by the name Clang opened it with.
struct FileInfo {
  std::string prefixKind;
  std::string prefixPath;
  std::string rel;
  const char *origin = "disk";
  bool system = false;
};

// One entry of a file: a header without a guard can be entered twice.
struct Inclusion {
  std::string file;
  std::string includer;
  unsigned line = 0;
};

// The file table: a file gets an id when a location or the dependency list
// first names it. Paths are split into a prefix from the prefix table and
// the rest.
struct FileTable {
  std::map<std::string, FileInfo> known;
  // Clang's order of entering the files.
  std::vector<std::string> order;
  // Every entry, also repeated ones, in the same order.
  std::vector<Inclusion> inclusions;
  std::map<std::string, int64_t> index;
  std::map<std::string, int64_t> prefixIds;
  llvm::json::Array prefixes;
  llvm::json::Array entries;

  // The id of a file Clang read, or -1.
  int64_t use(const std::string &Name);
};

// Counts the changes Clang reports to the AST after parsing: implicit
// members, instantiations, completions, resolved exception specifications.
// A pass is quiet only when this count did not move, whatever caused the
// change, so a Sema side effect of a lookup cannot hide.
class MutationCounter : public clang::ASTMutationListener {
public:
  int64_t changes = 0;
  void CompletedTagDefinition(const clang::TagDecl *) override { ++changes; }
  void AddedVisibleDecl(const clang::DeclContext *, const clang::Decl *) override { ++changes; }
  void AddedCXXImplicitMember(const clang::CXXRecordDecl *, const clang::Decl *) override { ++changes; }
  void AddedCXXTemplateSpecialization(const clang::ClassTemplateDecl *,
                                      const clang::ClassTemplateSpecializationDecl *) override {
    ++changes;
  }
  void AddedCXXTemplateSpecialization(const clang::VarTemplateDecl *,
                                      const clang::VarTemplateSpecializationDecl *) override {
    ++changes;
  }
  void AddedCXXTemplateSpecialization(const clang::FunctionTemplateDecl *, const clang::FunctionDecl *) override {
    ++changes;
  }
  void ResolvedExceptionSpec(const clang::FunctionDecl *) override { ++changes; }
  void DeducedReturnType(const clang::FunctionDecl *, clang::QualType) override { ++changes; }
  void CompletedImplicitDefinition(const clang::FunctionDecl *) override { ++changes; }
  void InstantiationRequested(const clang::ValueDecl *) override { ++changes; }
  void VariableDefinitionInstantiated(const clang::VarDecl *) override { ++changes; }
  void FunctionDefinitionInstantiated(const clang::FunctionDecl *) override { ++changes; }
  void DefaultArgumentInstantiated(const clang::ParmVarDecl *) override { ++changes; }
  void DefaultMemberInitializerInstantiated(const clang::FieldDecl *) override { ++changes; }
};

struct Session {
  const Request *req = nullptr;
  std::string synthPath;
  std::string resourceDir;
  Collector diags;
  bool reachedConsumer = false;
  bool extracted = false;
  // No pass ended with the translation unit unchanged: no graph is given.
  bool unstable = false;
  FileTable files;
  MutationCounter mutations;
  // Ids the last extraction pass gave each declaration, for attribution.
  std::map<const clang::Decl *, int64_t> declIds;
  // The graph sections of the response, filled only when extraction ran.
  llvm::json::Object graph;
  Clock::time_point start;
  int64_t parseUs = 0;
  int64_t extractUs = 0;
};

// Fills `S.files.known`; runs whenever the parse reached the AST consumer.
void buildFiles(clang::CompilerInstance &CI, Session &S);

// The dependency section of the response, `null` when none was requested.
// The synthetic request file is never part of it.
llvm::json::Value dependencies(Session &S);

// Fills `S.graph`. Requires a parse without fatal or driver errors.
void extractGraph(clang::CompilerInstance &CI, Session &S);

} // namespace acx

#endif
