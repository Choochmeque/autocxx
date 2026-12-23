// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

// Builds the declaration and type graph while Sema is still alive.

#include "compat.h"
#include "session.h"

#include "clang/AST/ASTContext.h"
#include "clang/AST/Attr.h"
#include "clang/AST/CXXInheritance.h"
#include "clang/AST/DeclCXX.h"
#include "clang/AST/DeclTemplate.h"
#include "clang/AST/Expr.h"
#include "clang/AST/QualTypeNames.h"
#include "clang/AST/RawCommentList.h"
#include "clang/AST/RecordLayout.h"
#include "clang/Basic/DiagnosticSema.h"
#include "clang/Basic/SourceManager.h"
#include "clang/Basic/TargetInfo.h"
#include "clang/Index/USRGeneration.h"
#include "clang/Lex/HeaderSearchOptions.h"
#include "clang/Lex/MacroInfo.h"
#include "clang/Lex/Preprocessor.h"
#include "clang/Sema/Lookup.h"
#include "clang/Sema/Sema.h"
#include "llvm/Support/Path.h"

#include <algorithm>
#include <deque>
#include <set>

using namespace clang;
namespace json = llvm::json;

namespace acx {

namespace {

// Yes, no or unresolved: every yes-or-no fact of the graph is one of these.
json::Value answer(bool B) { return B; }
json::Value unresolved() { return nullptr; }

int64_t num(uint64_t V) { return static_cast<int64_t>(V); }

const char *accessName(AccessSpecifier A) {
  switch (A) {
  case AS_public:
    return "public";
  case AS_protected:
    return "protected";
  case AS_private:
    return "private";
  case AS_none:
    return "none";
  }
  return "none";
}

std::string absolute(const std::string &WorkingDir, llvm::StringRef P) {
  llvm::SmallString<256> S(P);
  if (!llvm::sys::path::is_absolute(S)) {
    llvm::SmallString<256> Base(WorkingDir);
    llvm::sys::path::append(Base, S);
    S = Base;
  }
  llvm::sys::path::remove_dots(S, true);
  return std::string(S.str());
}

// Whether `Prefix` is `Path` itself or a directory above it.
bool underPrefix(llvm::StringRef Path, llvm::StringRef Prefix) {
  if (Prefix.empty() || !Path.starts_with(Prefix))
    return false;
  if (Path.size() == Prefix.size())
    return true;
  return llvm::sys::path::is_separator(Path[Prefix.size()]) || llvm::sys::path::is_separator(Prefix.back());
}

// Sets the attribution for the Sema work of one request item.
class Attributing {
public:
  Attributing(Collector &C, Attribution A) : C(C), Saved(C.current) { C.current = A; }
  ~Attributing() { C.current = Saved; }
  Attributing(const Attributing &) = delete;
  Attributing &operator=(const Attributing &) = delete;

private:
  Collector &C;
  Attribution Saved;
};

json::Value nothrow(const FunctionProtoType *F) {
  switch (F->getExceptionSpecType()) {
  case EST_Unevaluated:
  case EST_Uninstantiated:
  case EST_Unparsed:
  case EST_DependentNoexcept:
    return unresolved();
  default:
    break;
  }
  if (F->isDependentType())
    return unresolved();
  return answer(F->canThrow() == CT_Cannot);
}

const char *specName(ExceptionSpecificationType E) {
  switch (E) {
  case EST_None:
    return "none";
  case EST_DynamicNone:
    return "throw";
  case EST_Dynamic:
    return "dynamic";
  case EST_MSAny:
    return "ms_any";
  case EST_NoThrow:
    return "nothrow_attribute";
  case EST_BasicNoexcept:
    return "noexcept";
  case EST_DependentNoexcept:
    return "noexcept_dependent";
  case EST_NoexceptFalse:
    return "noexcept_false";
  case EST_NoexceptTrue:
    return "noexcept_true";
  case EST_Unevaluated:
    return "implicit";
  case EST_Uninstantiated:
    return "uninstantiated";
  case EST_Unparsed:
    return "unparsed";
  }
  return "none";
}

const char *specializationKind(TemplateSpecializationKind K) {
  switch (K) {
  case TSK_Undeclared:
    return "undeclared";
  case TSK_ImplicitInstantiation:
    return "implicit_instantiation";
  case TSK_ExplicitSpecialization:
    return "explicit_specialization";
  case TSK_ExplicitInstantiationDeclaration:
    return "explicit_instantiation_declaration";
  case TSK_ExplicitInstantiationDefinition:
    return "explicit_instantiation_definition";
  }
  return "undeclared";
}

const char *specialMember(const CXXMethodDecl *M) {
  if (const auto *Ct = dyn_cast<CXXConstructorDecl>(M)) {
    if (Ct->isDefaultConstructor())
      return "default_constructor";
    if (Ct->isCopyConstructor())
      return "copy_constructor";
    if (Ct->isMoveConstructor())
      return "move_constructor";
    return nullptr;
  }
  if (isa<CXXDestructorDecl>(M))
    return "destructor";
  if (M->isCopyAssignmentOperator())
    return "copy_assignment";
  if (M->isMoveAssignmentOperator())
    return "move_assignment";
  return nullptr;
}

int64_t cplusplusValue(const LangOptions &L) {
  if (L.CPlusPlus26)
    return 202400;
  if (L.CPlusPlus23)
    return 202302;
  if (L.CPlusPlus20)
    return 202002;
  if (L.CPlusPlus17)
    return 201703;
  if (L.CPlusPlus14)
    return 201402;
  return 201103;
}

// The closed list of fundamental types, by the engine's names for them.
const char *builtinName(const BuiltinType *B) {
  switch (B->getKind()) {
  case BuiltinType::Void:
    return "void";
  case BuiltinType::Bool:
    return "bool";
  case BuiltinType::Char_S:
  case BuiltinType::Char_U:
    return "char";
  case BuiltinType::SChar:
    return "signed_char";
  case BuiltinType::UChar:
    return "unsigned_char";
  case BuiltinType::WChar_S:
  case BuiltinType::WChar_U:
    return "w_char";
  case BuiltinType::Char8:
    return "char8";
  case BuiltinType::Char16:
    return "char16";
  case BuiltinType::Char32:
    return "char32";
  case BuiltinType::Short:
    return "short";
  case BuiltinType::UShort:
    return "unsigned_short";
  case BuiltinType::Int:
    return "int";
  case BuiltinType::UInt:
    return "unsigned_int";
  case BuiltinType::Long:
    return "long";
  case BuiltinType::ULong:
    return "unsigned_long";
  case BuiltinType::LongLong:
    return "long_long";
  case BuiltinType::ULongLong:
    return "unsigned_long_long";
  case BuiltinType::Int128:
    return "int128";
  case BuiltinType::UInt128:
    return "unsigned_int128";
  case BuiltinType::Float:
    return "float";
  case BuiltinType::Double:
    return "double";
  case BuiltinType::LongDouble:
    return "long_double";
  case BuiltinType::Float16:
    return "float16";
  case BuiltinType::Float128:
    return "float128";
  case BuiltinType::Half:
    return "half";
  case BuiltinType::BFloat16:
    return "b_float16";
  case BuiltinType::NullPtr:
    return "null_ptr";
  default:
    return nullptr;
  }
}

json::Object cvOf(Qualifiers Q) {
  json::Value Space = nullptr;
  if (Q.hasAddressSpace() && isTargetAddressSpace(Q.getAddressSpace()))
    Space = num(toTargetAddressSpace(Q.getAddressSpace()));
  return json::Object{{"const", Q.hasConst()},
                      {"volatile", Q.hasVolatile()},
                      {"restrict", Q.hasRestrict()},
                      {"address_space", std::move(Space)}};
}

const char *refQualifier(RefQualifierKind RQ) {
  return RQ == RQ_None ? "none" : RQ == RQ_LValue ? "lvalue" : "rvalue";
}

} // namespace

// What survives from one extraction pass to the next: the Sema work already
// done. Every action that changes the translation unit goes through `act`,
// once per subject. A pass that acted is not reported: only a pass that
// changed nothing is, so every fact is read from one final state.
struct Carry {
  // Completions attempted, by canonical declaration: true when it succeeded.
  std::map<const Decl *, bool> completed;
  std::set<const Decl *> forced;
  std::set<const Decl *> resolved;
  // Requested instantiations: true when the type is complete.
  std::map<size_t, bool> instantiated;
  // Every Sema action attempted, by kind and subject.
  std::set<std::pair<int, const void *>> attempted;
  int64_t actions = 0;

  enum Action { ForceMembers, ResolveSpec, Complete, Instantiate };

  // True the first time: the caller then runs the action.
  bool act(Action A, const void *Subject) {
    if (!attempted.emplace(static_cast<int>(A), Subject).second)
      return false;
    ++actions;
    return true;
  }
};

namespace {

class Extractor {
public:
  Extractor(CompilerInstance &CI, Session &S, Carry &K)
      : CI(CI), C(CI.getASTContext()), Sm(CI.getSema()), SM(C.getSourceManager()), S(S), R(*S.req), K(K),
        Written(C.getPrintingPolicy()), Loc(SM.getLocForEndOfFile(SM.getMainFileID())) {
    Written.SuppressTagKeyword = true;
    Reachable = R.closure == Closure::Reachable;
  }

  // Walks the request and the closure of what it uses.
  void walk();
  // Specializations some use needs complete that are not yet.
  std::vector<const ClassTemplateSpecializationDecl *> pending() const;
  // Whether every record's reported completeness is Clang's now.
  bool consistent() const;
  // Writes the graph sections of the response from this pass.
  void finish();

private:
  struct Entry {
    const Decl *D = nullptr;
    bool full = false;
    bool selected = false;
    json::Object row;
    json::Array reasons;
    int64_t moreReasons = 0;
    bool poisoned = false;
    // Some use stores it by value: a layout is needed, not just a name.
    bool layoutUse = false;
    bool isRecord = false;
    // Set for functions: the scope and name their overload set is keyed by.
    bool isFunction = false;
    int64_t scope = -1;
    std::string name;
  };

  CompilerInstance &CI;
  ASTContext &C;
  Sema &Sm;
  SourceManager &SM;
  Session &S;
  const Request &R;
  Carry &K;
  PrintingPolicy Written;
  SourceLocation Loc;
  bool Reachable = false;

  std::map<const Decl *, int64_t> DeclIds;
  // A deque: `need` appends while callers hold references to entries.
  std::deque<Entry> Decls;
  std::deque<int64_t> Queue;

  std::map<const void *, int64_t> TypeIds;
  std::map<std::string, int64_t> TypeSigs;
  std::vector<json::Object> Types;

  json::Object Target;
  json::Array Insts, Sels, Consts;

public:
  int Passes = 1;

private:

  static const Decl *key(const Decl *D) {
    if (const auto *T = dyn_cast<TagDecl>(D)) {
      if (const TagDecl *Def = T->getDefinition())
        return Def;
      return T->getCanonicalDecl();
    }
    return D->getCanonicalDecl();
  }

  json::Value locOf(SourceLocation L) const {
    if (L.isInvalid())
      return nullptr;
    PresumedLoc P = SM.getPresumedLoc(SM.getExpansionLoc(L));
    if (P.isInvalid())
      return nullptr;
    int64_t F = S.files.use(P.getFilename());
    if (F < 0)
      return nullptr;
    return json::Object{{"file", F}, {"line", num(P.getLine())}, {"col", num(P.getColumn())}};
  }

  int64_t need(const Decl *D, const char *Why, int64_t From, bool Selected = false, bool MemberOfFull = false) {
    D = key(D);
    int64_t Id;
    auto It = DeclIds.find(D);
    if (It != DeclIds.end()) {
      Id = It->second;
      Entry &E = Decls[static_cast<size_t>(Id)];
      // A later selection upgrades a reference entry; re-emission overwrites the row.
      if ((Selected || MemberOfFull) && !E.full) {
        E.full = true;
        E.selected = E.selected || Selected;
        Queue.push_back(Id);
      }
    } else {
      Id = static_cast<int64_t>(Decls.size());
      DeclIds[D] = Id;
      Entry E;
      E.D = D;
      E.full = Selected || MemberOfFull || Reachable || !SM.isInSystemHeader(D->getLocation());
      E.selected = Selected;
      Decls.push_back(std::move(E));
      Queue.push_back(Id);
    }
    Entry &E = Decls[static_cast<size_t>(Id)];
    E.selected = E.selected || Selected;
    json::Object Reason{{"reason", Why}, {"from", From >= 0 ? json::Value(From) : json::Value(nullptr)}};
    json::Value RV(std::move(Reason));
    bool Dup = std::any_of(E.reasons.begin(), E.reasons.end(), [&](const json::Value &V) { return V == RV; });
    if (!Dup) {
      if (E.reasons.size() < 4)
        E.reasons.push_back(std::move(RV));
      else
        ++E.moreReasons;
    }
    return Id;
  }

  json::Value parentOf(const Decl *D, int64_t Self) {
    const DeclContext *DC = D->getDeclContext();
    while (DC && (isa<LinkageSpecDecl>(DC) || isa<ExportDecl>(DC)))
      DC = DC->getParent();
    if (!DC || DC->isTranslationUnit())
      return nullptr;
    const auto *PD = dyn_cast<Decl>(DC);
    if (!PD)
      return nullptr;
    // A parent already in the graph needs no further reason to be there.
    if (auto It = DeclIds.find(key(PD)); It != DeclIds.end())
      return It->second;
    return need(PD, "parent", Self);
  }

  std::string rowSpelling(QualType T) const {
    if (T->containsErrors())
      return T.getAsString(Written);
    return TypeName::getFullyQualifiedName(T, C, Written, false);
  }

  // A pack contributes its elements in place: a specialization's arguments
  // are its identity however they were grouped.
  void templateArg(const TemplateArgument &A, int64_t From, json::Array &Out) {
    switch (A.getKind()) {
    case TemplateArgument::Type:
      Out.push_back(json::Object{{"kind", "type"}, {"type", typeId(A.getAsType(), From)}});
      return;
    case TemplateArgument::Integral:
      Out.push_back(json::Object{{"kind", "integral"},
                                 {"value", llvm::toString(A.getAsIntegral(), 10)},
                                 {"type", typeId(A.getIntegralType(), From)}});
      return;
    case TemplateArgument::Pack:
      for (const TemplateArgument &P : A.pack_elements())
        templateArg(P, From, Out);
      return;
    case TemplateArgument::NullPtr:
      Out.push_back(json::Object{{"kind", "null_ptr"}, {"type", typeId(A.getNullPtrType(), From)}});
      return;
    case TemplateArgument::Declaration:
      Out.push_back(json::Object{{"kind", "declaration"},
                                 {"decl", need(A.getAsDecl(), "template_argument", From)},
                                 {"address", A.getParamTypeForDecl()->isPointerType()}});
      return;
    case TemplateArgument::Template:
    case TemplateArgument::TemplateExpansion: {
      std::string Name;
      llvm::raw_string_ostream OS(Name);
      A.getAsTemplateOrTemplatePattern().print(OS, Written);
      json::Value Decl = nullptr;
      if (TemplateDecl *TD = A.getAsTemplateOrTemplatePattern().getAsTemplateDecl())
        Decl = need(TD, "template_argument", From);
      Out.push_back(json::Object{{"kind", "template"}, {"name", OS.str()}, {"decl", std::move(Decl)}});
      return;
    }
    case TemplateArgument::Expression:
    case TemplateArgument::StructuralValue:
    case TemplateArgument::Null:
      break;
    }
    std::string Sp;
    llvm::raw_string_ostream OS(Sp);
    A.print(Written, OS, true);
    Out.push_back(json::Object{{"kind", "opaque"}, {"spelling", OS.str()}});
  }

  json::Array templateArgs(llvm::ArrayRef<TemplateArgument> Args, int64_t From) {
    json::Array Out;
    for (const TemplateArgument &A : Args)
      templateArg(A, From, Out);
    return Out;
  }

  // How many trailing arguments equal their parameter's default after
  // substitution, Clang's own test when its printer leaves them out. A
  // list that reaches a parameter pack has no such suffix: a pack has no
  // default.
  int64_t trailingDefaults(const TemplateDecl *TD, llvm::ArrayRef<TemplateArgument> Args) const {
    if (!TD)
      return 0;
    const TemplateParameterList *TPL = TD->getTemplateParameters();
    if (Args.size() > TPL->size())
      return 0;
    for (size_t I = 0; I < Args.size(); ++I)
      if (TPL->getParam(static_cast<unsigned>(I))->isParameterPack())
        return 0;
    int64_t Count = 0;
    for (size_t I = Args.size(); I > 0; --I) {
      if (!isSubstitutedDefaultArgument(C, Args[I - 1], TPL->getParam(static_cast<unsigned>(I - 1)), Args,
                                        TPL->getDepth()))
        break;
      ++Count;
    }
    return Count;
  }

  // Sugar that carries no fact the graph needs collapses onto what it wraps.
  QualType collapse(QualType T) const {
    for (;;) {
      Qualifiers Q = T.getLocalQualifiers();
      const Type *P = T.getTypePtr();
      QualType Inner;
      if (unwrapNameSugar(P, Inner)) {
      } else if (const auto *Pa = dyn_cast<ParenType>(P)) {
        Inner = Pa->getInnerType();
      } else if (const auto *A = dyn_cast<AttributedType>(P)) {
        Inner = A->getModifiedType();
      } else if (const auto *M = dyn_cast<MacroQualifiedType>(P)) {
        Inner = M->getUnderlyingType();
      } else if (const auto *Sb = dyn_cast<SubstTemplateTypeParmType>(P)) {
        Inner = Sb->getReplacementType();
      } else if (const auto *U = dyn_cast<UsingType>(P)) {
        Inner = U->desugar();
      } else if (const auto *Dt = dyn_cast<DecltypeType>(P); Dt && !Dt->isDependentType()) {
        Inner = Dt->desugar();
      } else if (const auto *Au = dyn_cast<AutoType>(P); Au && Au->isDeduced()) {
        Inner = Au->getDeducedType();
      } else if (const auto *Ad = dyn_cast<AdjustedType>(P)) {
        Inner = Ad->getOriginalType();
      } else {
        return T;
      }
      T = C.getQualifiedType(Inner, Q);
    }
  }

  // One row per type: the qualifiers of its outermost level and what that
  // level is. Rows are deduplicated by content.
  int64_t typeId(QualType T, int64_t From) {
    T = collapse(T);
    const void *Key = T.getAsOpaquePtr();
    if (auto It = TypeIds.find(Key); It != TypeIds.end())
      return It->second;
    QualType Can = C.getCanonicalType(T);
    bool IsCanonical = Can.getAsOpaquePtr() == Key;
    int64_t Canon = IsCanonical ? -1 : typeId(Can, From);
    json::Object Shape = shapeOf(T.getTypePtr(), From);
    json::Object Cv = cvOf(T.getLocalQualifiers());
    std::string Spelling = rowSpelling(T);
    // Sugar that changes neither spelling nor shape is its canonical row.
    if (Canon >= 0) {
      const json::Object &CanRow = Types[static_cast<size_t>(Canon)];
      const json::Object *CanShape = CanRow.getObject("shape");
      const json::Object *CanCv = CanRow.getObject("cv");
      if (CanRow.getString("spelling") == llvm::StringRef(Spelling) && CanShape && *CanShape == Shape && CanCv &&
          *CanCv == Cv) {
        TypeIds[Key] = Canon;
        return Canon;
      }
    }
    std::string Sig;
    {
      llvm::raw_string_ostream OS(Sig);
      OS << json::Value(json::Object{{"s", Spelling}, {"c", Canon}, {"q", json::Object(Cv)}, {"t", json::Object(Shape)}});
    }
    if (auto It = TypeSigs.find(Sig); It != TypeSigs.end()) {
      TypeIds[Key] = It->second;
      return It->second;
    }
    int64_t Id = static_cast<int64_t>(Types.size());
    TypeIds[Key] = Id;
    TypeSigs[Sig] = Id;
    Types.push_back(json::Object{{"spelling", Spelling},
                                 {"canonical", IsCanonical ? Id : Canon},
                                 {"cv", std::move(Cv)},
                                 {"shape", std::move(Shape)}});
    return Id;
  }

  // A class, enum or typedef by its declaration, with template arguments.
  static json::Object named(int64_t Decl, json::Value Args, json::Value Aliased, int64_t Defaults = 0) {
    return json::Object{{"kind", "named"},
                        {"decl", Decl},
                        {"args", std::move(Args)},
                        {"defaults", Defaults},
                        {"aliased", std::move(Aliased)}};
  }

  json::Object specializationNamed(int64_t Id, const Decl *D, int64_t From) {
    if (const auto *Spec = dyn_cast<ClassTemplateSpecializationDecl>(D)) {
      llvm::ArrayRef<TemplateArgument> Args = Spec->getTemplateArgs().asArray();
      return named(Id, templateArgs(Args, From), nullptr, trailingDefaults(Spec->getSpecializedTemplate(), Args));
    }
    return named(Id, nullptr, nullptr);
  }

  json::Object functionShape(const FunctionProtoType *Fp, int64_t From) {
    json::Array Ps;
    for (QualType Q : Fp->param_types())
      Ps.push_back(typeId(Q, From));
    Qualifiers Object = Fp->getMethodQuals();
    return json::Object{
        {"kind", "function"},
        {"return", typeId(Fp->getReturnType(), From)},
        {"params", std::move(Ps)},
        {"variadic", Fp->isVariadic()},
        {"object_cv", cvOf(Object)},
        {"ref_qualifier", refQualifier(Fp->getRefQualifier())},
        {"exception_spec", specName(Fp->getExceptionSpecType())},
        {"noexcept", nothrow(Fp)},
        {"calling_convention", FunctionType::getNameForCallConv(Fp->getCallConv()).str()},
    };
  }

  static json::Object opaqueShape(const char *Kind, const Type *P) {
    return json::Object{{"kind", Kind}, {"clang_class", P->getTypeClassName()}};
  }

  json::Object shapeOf(const Type *P, int64_t From) {
    if (const auto *B = dyn_cast<BuiltinType>(P)) {
      const char *Name = builtinName(B);
      if (!Name)
        return json::Object{{"kind", "unsupported"}, {"clang_class", B->getName(Written).str()}};
      bool Sized = !B->isVoidType() && !B->isDependentType() && !B->isPlaceholderType();
      return json::Object{{"kind", "builtin"},
                          {"builtin", Name},
                          {"size_bits", Sized ? json::Value(num(C.getTypeSize(B))) : json::Value(nullptr)}};
    }
    if (const auto *Pt = dyn_cast<PointerType>(P))
      return json::Object{{"kind", "pointer"}, {"pointee", typeId(Pt->getPointeeType(), From)}};
    if (const auto *Lr = dyn_cast<LValueReferenceType>(P))
      return json::Object{{"kind", "lvalue_reference"}, {"pointee", typeId(Lr->getPointeeTypeAsWritten(), From)}};
    if (const auto *Rr = dyn_cast<RValueReferenceType>(P))
      return json::Object{{"kind", "rvalue_reference"}, {"pointee", typeId(Rr->getPointeeTypeAsWritten(), From)}};
    if (const auto *Mp = dyn_cast<MemberPointerType>(P)) {
      const CXXRecordDecl *RD = Mp->getMostRecentCXXRecordDecl();
      return json::Object{{"kind", "member_pointer"},
                          {"pointee", typeId(Mp->getPointeeType(), From)},
                          {"class", RD ? json::Value(need(RD, "member_pointer_class", From)) : json::Value(nullptr)}};
    }
    if (const auto *Ca = dyn_cast<ConstantArrayType>(P))
      return json::Object{{"kind", "array"}, {"element", typeId(Ca->getElementType(), From)}, {"size", num(Ca->getZExtSize())}};
    if (const auto *Ia = dyn_cast<IncompleteArrayType>(P))
      return json::Object{{"kind", "array"}, {"element", typeId(Ia->getElementType(), From)}, {"size", nullptr}};
    if (const auto *Fp = dyn_cast<FunctionProtoType>(P))
      return functionShape(Fp, From);
    if (const auto *Cx = dyn_cast<ComplexType>(P))
      return json::Object{{"kind", "extension"}, {"extension", "complex"}, {"of", typeId(Cx->getElementType(), From)}};
    if (const auto *At = dyn_cast<AtomicType>(P))
      return json::Object{{"kind", "extension"}, {"extension", "atomic"}, {"of", typeId(At->getValueType(), From)}};
    if (const auto *Td = dyn_cast<TypedefType>(P))
      return named(need(Td->getDecl(), "alias_use", From), nullptr, nullptr);
    if (const auto *Rt = dyn_cast<RecordType>(P)) {
      int64_t Id = need(Rt->getDecl(), "type_use", From);
      return specializationNamed(Id, Rt->getDecl(), From);
    }
    if (const auto *Et = dyn_cast<EnumType>(P))
      return named(need(Et->getDecl(), "type_use", From), nullptr, nullptr);
    if (const auto *Ts = dyn_cast<TemplateSpecializationType>(P); Ts && !Ts->isDependentType()) {
      json::Array Args = templateArgs(Ts->template_arguments(), From);
      TemplateDecl *TD = Ts->getTemplateName().getAsTemplateDecl();
      int64_t Defaults = trailingDefaults(TD, Ts->template_arguments());
      if (Ts->isTypeAlias() && TD)
        return named(need(TD, "template", From), std::move(Args), typeId(Ts->getAliasedType(), From), Defaults);
      if (const CXXRecordDecl *RD = Ts->getAsCXXRecordDecl())
        return named(need(RD, "type_use", From), std::move(Args), nullptr, Defaults);
      return opaqueShape("unsupported", P);
    }
    if (P->isDependentType())
      return opaqueShape("dependent", P);
    return opaqueShape("unsupported", P);
  }

  // A use that stores the type by value: the record it stores needs a layout.
  void storedByValue(QualType T, int64_t From) {
    QualType Base = C.getBaseElementType(C.getCanonicalType(T));
    if (const auto *Rt = Base->getAs<RecordType>()) {
      int64_t Id = need(Rt->getDecl(), "by_value", From);
      Decls[static_cast<size_t>(Id)].layoutUse = true;
    }
  }

  // A type as written at one use. `Invalid` comes from the declaration that
  // holds it: Clang's recovery puts a guess there.
  json::Object useSite(QualType T, int64_t From, bool Invalid, bool ByValue = false) {
    bool Bad = Invalid || T->containsErrors();
    if (Bad && From >= 0)
      Decls[static_cast<size_t>(From)].poisoned = true;
    if (ByValue && !Bad && !T->isDependentType())
      storedByValue(T, From);
    return json::Object{{"type", typeId(T, From)}, {"spelling", T.getAsString(Written)}, {"invalid", Bad}};
  }

  void common(json::Object &O, const NamedDecl *ND, int64_t Id) {
    O["name"] = ND->getNameAsString();
    O["qualified_name"] = ND->getQualifiedNameAsString();
    std::string Display;
    {
      llvm::raw_string_ostream OS(Display);
      ND->getNameForDiagnostic(OS, Written, true);
    }
    O["display_name"] = Display;
    llvm::SmallString<128> Usr;
    O["usr"] = index::generateUSRForDecl(ND, Usr) ? json::Value(nullptr) : json::Value(Usr.str().str());
    O["loc"] = locOf(ND->getLocation());
    O["parent"] = parentOf(ND, Id);
    O["access"] = accessName(ND->getAccess());
    O["implicit"] = answer(ND->isImplicit());
    O["invalid"] = ND->isInvalidDecl();
    if (ND->isInvalidDecl())
      Decls[static_cast<size_t>(Id)].poisoned = true;
    json::Array Attrs;
    for (const Attr *A : ND->attrs())
      if (!A->isImplicit())
        Attrs.push_back(A->getSpelling());
    O["attrs"] = std::move(Attrs);
    const RawComment *RC = C.getRawCommentForDeclNoCache(ND);
    O["comment"] = RC ? json::Value(RC->getRawText(SM).str()) : json::Value(nullptr);
  }

  json::Object exceptionSpec(const FunctionDecl *F, bool Resolve) {
    const auto *FPT = F->getType()->getAs<FunctionProtoType>();
    if (!FPT)
      return json::Object{
          {"state", "unevaluated"}, {"noexcept", unresolved()}, {"spec", "none"}, {"resolved_by_sema", false}};
    ExceptionSpecificationType E = FPT->getExceptionSpecType();
    if (Resolve && (E == EST_Unevaluated || E == EST_Uninstantiated) && K.act(Carry::ResolveSpec, key(F))) {
      Attributing A(S.diags, {Attribution::Kind::Decl, 0, key(F)});
      if (const FunctionProtoType *N = Sm.ResolveExceptionSpec(F->getLocation(), FPT)) {
        FPT = N;
        K.resolved.insert(key(F));
      }
      E = FPT->getExceptionSpecType();
    }
    const char *State = "evaluated";
    if (E == EST_Unevaluated || E == EST_Uninstantiated || E == EST_Unparsed)
      State = "unevaluated";
    else if (E == EST_DependentNoexcept || FPT->isDependentType())
      State = "dependent";
    return json::Object{
        {"state", State}, {"noexcept", nothrow(FPT)}, {"spec", specName(E)}, {"resolved_by_sema", K.resolved.count(key(F)) > 0}};
  }

  void emitFunction(const FunctionDecl *F0, Entry &E, int64_t Id, json::Object &Ent) {
    const FunctionDecl *F = F0->getDefinition() ? F0->getDefinition() : F0->getMostRecentDecl();
    const auto *M = dyn_cast<CXXMethodDecl>(F);
    const char *Role = "free";
    if (isa<CXXConstructorDecl>(F))
      Role = "constructor";
    else if (isa<CXXDestructorDecl>(F))
      Role = "destructor";
    else if (isa<CXXConversionDecl>(F))
      Role = "conversion";
    else if (M)
      Role = "method";
    Ent["kind"] = "function";
    Ent["role"] = Role;
    // A call passes and returns by value: that needs the complete types.
    Ent["return"] = useSite(F->getReturnType(), Id, F->isInvalidDecl(), E.full);
    json::Array Ps;
    for (const ParmVarDecl *P : F->parameters()) {
      json::Object Po = useSite(P->getType(), Id, P->isInvalidDecl(), E.full);
      Po["name"] = P->getNameAsString();
      Po["has_default"] = answer(P->hasDefaultArg());
      Ps.push_back(std::move(Po));
    }
    Ent["params"] = std::move(Ps);
    Ent["variadic"] = answer(F->isVariadic());
    Ent["deleted"] = answer(F->isDeleted());
    Ent["defaulted"] = answer(F->isDefaulted());
    Ent["explicitly_defaulted"] = answer(F->isExplicitlyDefaulted());
    Ent["constexpr"] = answer(F->isConstexpr());
    Ent["consteval"] = answer(F->isConsteval());
    Ent["inline"] = answer(F->isInlined());
    Ent["template_pattern"] = answer(F->getDescribedFunctionTemplate() != nullptr);
    Ent["exception"] = exceptionSpec(F, E.full);
    const TemplateArgumentList *TA = F->getTemplateSpecializationArgs();
    Ent["template_args"] = TA ? json::Value(templateArgs(TA->asArray(), Id)) : json::Value(nullptr);
    Ent["template_defaults"] = TA ? trailingDefaults(F->getPrimaryTemplate(), TA->asArray()) : 0;
    if (!M) {
      Ent["method"] = nullptr;
    } else {
      bool Dependent = M->getParent()->isDependentContext();
      RefQualifierKind RQ = M->getRefQualifier();
      json::Array Ov;
      for (const CXXMethodDecl *B : M->overridden_methods())
        Ov.push_back(need(B, "overridden", Id));
      bool Explicit = false;
      if (const auto *Ct = dyn_cast<CXXConstructorDecl>(M))
        Explicit = Ct->isExplicit();
      if (const auto *Cv = dyn_cast<CXXConversionDecl>(M))
        Explicit = Cv->isExplicit();
      const char *Special = specialMember(M);
      Ent["method"] = json::Object{
          {"const", answer(M->isConst())},
          {"volatile", answer(M->isVolatile())},
          {"ref_qualifier", refQualifier(RQ)},
          {"static", answer(M->isStatic())},
          {"virtual", answer(M->isVirtual())},
          {"pure", answer(M->isPureVirtual())},
          {"trivial", Dependent ? unresolved() : answer(M->isTrivial())},
          {"explicit", answer(Explicit)},
          {"special", Special ? json::Value(Special) : json::Value(nullptr)},
          {"overrides", std::move(Ov)},
      };
    }
    E.isFunction = true;
    E.name = F->getNameAsString();
  }

  // Traits are read from the definition; without a usable one they are unresolved.
  static json::Object recordTraits(const RecordDecl *RD, bool Known) {
    const auto *X = dyn_cast<CXXRecordDecl>(RD);
    auto Fact = [&](auto Get) { return Known && X ? answer(Get(X)) : unresolved(); };
    return json::Object{
        {"abstract", Fact([](const CXXRecordDecl *D) { return D->isAbstract(); })},
        {"polymorphic", Fact([](const CXXRecordDecl *D) { return D->isPolymorphic(); })},
        {"trivially_copyable", Fact([](const CXXRecordDecl *D) { return D->isTriviallyCopyable(); })},
        {"standard_layout", Fact([](const CXXRecordDecl *D) { return D->isStandardLayout(); })},
        {"aggregate", Fact([](const CXXRecordDecl *D) { return D->isAggregate(); })},
        {"final", Fact([](const CXXRecordDecl *D) { return D->hasAttr<FinalAttr>(); })},
        {"passed_in_registers", Fact([](const CXXRecordDecl *D) { return D->canPassInRegisters(); })},
    };
  }

  void emitRecord(const RecordDecl *RD0, Entry &E, int64_t Id, json::Object &Ent) {
    E.isRecord = true;
    const RecordDecl *RD = RD0->getDefinition() ? RD0->getDefinition() : RD0;
    auto *CXX = const_cast<CXXRecordDecl *>(dyn_cast<CXXRecordDecl>(RD));
    bool Complete = RD->isCompleteDefinition();
    bool LayoutOk = Complete && !RD->isInvalidDecl() && !RD->isDependentType();
    Ent["kind"] = "record";
    Ent["tag"] = RD->isUnion() ? "union" : RD->isClass() ? "class" : "struct";
    Ent["complete"] = answer(Complete);
    Ent["redecls"] = num(static_cast<uint64_t>(std::distance(RD->redecls_begin(), RD->redecls_end())));
    Ent["detail"] = E.full ? "full" : "reference";
    json::Value Template = nullptr;
    if (const auto *Spec = dyn_cast<ClassTemplateSpecializationDecl>(RD))
      Template = json::Object{{"template", need(Spec->getSpecializedTemplate(), "template", Id)},
                              {"args", templateArgs(Spec->getTemplateArgs().asArray(), Id)},
                              {"defaults", trailingDefaults(Spec->getSpecializedTemplate(),
                                                            Spec->getTemplateArgs().asArray())},
                              {"specialization_kind", specializationKind(Spec->getSpecializationKind())}};
    Ent["template"] = std::move(Template);
    const ASTRecordLayout *L = LayoutOk ? &C.getASTRecordLayout(RD) : nullptr;
    Ent["layout"] = L ? json::Value(json::Object{{"size", L->getSize().getQuantity()},
                                                 {"align", L->getAlignment().getQuantity()},
                                                 {"data_size", L->getDataSize().getQuantity()}})
                      : json::Value(nullptr);
    bool Members = E.full && Complete;
    bool Forceable = Members && CXX && !CXX->isDependentType() && !CXX->isInvalidDecl();
    if (Forceable && K.act(Carry::ForceMembers, key(CXX))) {
      Attributing A(S.diags, {Attribution::Kind::Decl, 0, key(CXX)});
      Sm.ForceDeclarationOfImplicitMembers(CXX);
      K.forced.insert(key(CXX));
    }
    Ent["implicit_members_declared"] = Forceable;
    Ent["traits"] = recordTraits(RD, LayoutOk);
    json::Array Fields, Bases, Methods, Nested, Statics, MemberTemplates, Usings;
    if (Members) {
      unsigned Idx = 0;
      for (const FieldDecl *F : RD->fields()) {
        json::Object Fo = useSite(F->getType(), Id, F->isInvalidDecl(), true);
        Fo["name"] = F->getNameAsString();
        Fo["access"] = accessName(F->getAccess());
        Fo["offset_bits"] = L ? json::Value(num(L->getFieldOffset(Idx))) : json::Value(nullptr);
        Fo["bit_width"] = F->isBitField() && !F->isInvalidDecl() ? json::Value(num(F->getBitWidthValue()))
                                                                 : json::Value(nullptr);
        Fo["mutable"] = answer(F->isMutable());
        Fields.push_back(std::move(Fo));
        ++Idx;
      }
    }
    if (Members && CXX) {
      for (const CXXBaseSpecifier &B : CXX->bases()) {
        const CXXRecordDecl *BR = B.getType()->getAsCXXRecordDecl();
        if (!B.getType()->isDependentType())
          storedByValue(B.getType(), Id);
        json::Value Offset = nullptr;
        if (L && BR)
          Offset = B.isVirtual() ? L->getVBaseClassOffset(BR).getQuantity() : L->getBaseClassOffset(BR).getQuantity();
        Bases.push_back(json::Object{{"type", typeId(B.getType(), Id)},
                                     {"decl", BR ? json::Value(need(BR, "base", Id)) : json::Value(nullptr)},
                                     {"access", accessName(B.getAccessSpecifier())},
                                     {"virtual", answer(B.isVirtual())},
                                     {"offset", std::move(Offset)}});
      }
      for (const Decl *D : CXX->decls()) {
        if (const auto *M = dyn_cast<CXXMethodDecl>(D)) {
          Methods.push_back(need(M, "member", Id, false, true));
        } else if (const auto *FT = dyn_cast<FunctionTemplateDecl>(D)) {
          MemberTemplates.push_back(FT->getNameAsString());
        } else if (const auto *T = dyn_cast<TagDecl>(D); T && !T->isImplicit() && T->getAccess() != AS_private) {
          Nested.push_back(need(T, "nested", Id));
        } else if (const auto *A = dyn_cast<TypedefNameDecl>(D); A && A->getAccess() != AS_private) {
          Nested.push_back(need(A, "nested", Id));
        } else if (const auto *U = dyn_cast<UsingDecl>(D)) {
          for (const UsingShadowDecl *Sh : U->shadows())
            Usings.push_back(json::Object{{"name", Sh->getNameAsString()},
                                          {"access", accessName(U->getAccess())},
                                          {"target", need(Sh->getTargetDecl(), "using_member", Id, false, true)}});
        } else if (const auto *V = dyn_cast<VarDecl>(D)) {
          json::Object Vo = useSite(V->getType(), Id, V->isInvalidDecl());
          Vo["name"] = V->getNameAsString();
          Vo["access"] = accessName(V->getAccess());
          Statics.push_back(std::move(Vo));
        }
      }
    }
    Ent["fields"] = std::move(Fields);
    Ent["bases"] = std::move(Bases);
    Ent["methods"] = std::move(Methods);
    Ent["nested"] = std::move(Nested);
    Ent["static_fields"] = std::move(Statics);
    Ent["member_templates"] = std::move(MemberTemplates);
    Ent["using_members"] = std::move(Usings);
    Ent["inherited"] = Forceable ? inherited(CXX, Id) : json::Array{};
    Ent["special_members"] = Forceable ? specialMembers(CXX, Id) : json::Value(nullptr);
  }

  // Each special member slot after every implicit member is declared: who
  // declared it, whether it is deleted (every declaration in the slot is)
  // and the declarations. No declaration means the class has none.
  json::Value specialMembers(const CXXRecordDecl *CXX, int64_t Id) {
    static const char *const Slots[] = {"default_constructor", "copy_constructor", "move_constructor",
                                        "copy_assignment",     "move_assignment",  "destructor"};
    json::Object Out;
    for (const char *Slot : Slots) {
      json::Array Ids;
      bool Any = false;
      bool User = false;
      bool Deleted = true;
      for (const Decl *D : CXX->decls()) {
        const auto *M = dyn_cast<CXXMethodDecl>(D);
        const char *Kind = M ? specialMember(M) : nullptr;
        if (!Kind || llvm::StringRef(Kind) != Slot)
          continue;
        Any = true;
        User = User || !M->isImplicit();
        Deleted = Deleted && M->isDeleted();
        Ids.push_back(need(M, "member", Id, false, true));
      }
      Out[Slot] = json::Object{{"declared", !Any ? "not_declared" : User ? "user" : "implicit"},
                               {"deleted", answer(Any && Deleted)},
                               {"decls", std::move(Ids)}};
    }
    return Out;
  }

  // Lower is more open; `none` is a private member of a base.
  static int openness(AccessSpecifier A) {
    switch (A) {
    case AS_public:
      return 0;
    case AS_protected:
      return 1;
    case AS_private:
      return 2;
    case AS_none:
      break;
    }
    return 3;
  }

  // How a member of `Owner` with access `Member` is reached from `Derived`:
  // the most open access over every base path, as Clang merges it, and
  // whether some path is a single derivation step.
  struct Reach {
    AccessSpecifier access = AS_none;
    bool direct = false;
  };
  static Reach reach(const CXXRecordDecl *Derived, const CXXRecordDecl *Owner, AccessSpecifier Member) {
    Reach Out;
    CXXBasePaths Paths(/*FindAmbiguities=*/true, /*RecordPaths=*/true, /*DetectVirtual=*/false);
    if (!Derived->isDerivedFrom(Owner, Paths))
      return Out;
    bool First = true;
    for (const CXXBasePath &P : Paths) {
      AccessSpecifier A = CXXRecordDecl::MergeAccess(P.Access, Member);
      if (First || openness(A) < openness(Out.access))
        Out.access = A;
      Out.direct = Out.direct || P.size() == 1;
      First = false;
    }
    return Out;
  }

  // A reference to a member: rows hold functions, types and templates;
  // fields, static fields and enumerators are positions in their holder's
  // row, which is made full so the position exists.
  json::Object memberRef(const NamedDecl *M, int64_t Owner, int64_t From) {
    if (const auto *F = dyn_cast<FieldDecl>(M))
      return json::Object{{"kind", "field"}, {"index", num(F->getFieldIndex())}};
    if (const auto *V = dyn_cast<VarDecl>(M)) {
      int64_t Index = 0;
      for (const Decl *D : V->getDeclContext()->decls()) {
        if (D == V)
          break;
        Index += isa<VarDecl>(D) ? 1 : 0;
      }
      return json::Object{{"kind", "static_field"}, {"index", Index}};
    }
    if (const auto *E = dyn_cast<EnumConstantDecl>(M)) {
      const auto *En = cast<EnumDecl>(E->getDeclContext());
      int64_t Index = 0;
      for (const EnumConstantDecl *X : En->enumerators()) {
        if (X == E)
          break;
        ++Index;
      }
      return json::Object{{"kind", "enumerator"}, {"enum", need(En, "inherited_member", Owner, false, true)}, {"index", Index}};
    }
    return json::Object{{"kind", "decl"}, {"decl", need(M, "inherited_member", From, false, true)}};
  }

  static const CXXRecordDecl *ownerOf(const NamedDecl *M) {
    for (const DeclContext *DC = M->getDeclContext(); DC; DC = DC->getParent())
      if (const auto *RD = dyn_cast<CXXRecordDecl>(DC))
        return RD->getDefinition() ? RD->getDefinition() : RD;
    return nullptr;
  }

  // The members a class has through its bases, as qualified lookup into it
  // sees them. Each is referenced, never copied: the member, the class that
  // declares it, the access it has through this class, how it is reached
  // and whether lookup finds it (visible), finds something else first
  // (hidden) or finds it among candidates from different subobjects
  // (ambiguous).
  json::Array inherited(CXXRecordDecl *CXX, int64_t Id) {
    // Every base class once, depth first in base order.
    std::vector<const CXXRecordDecl *> Classes;
    std::set<const Decl *> Seen;
    auto Visit = [&](const CXXRecordDecl *R, auto &Self) -> void {
      for (const CXXBaseSpecifier &B : R->bases())
        if (const CXXRecordDecl *BR = B.getType()->getAsCXXRecordDecl())
          if (const CXXRecordDecl *Def = BR->getDefinition(); Def && Seen.insert(Def->getCanonicalDecl()).second) {
            Classes.push_back(Def);
            Self(Def, Self);
          }
    };
    Visit(CXX, Visit);
    // What lookup can find: this class's own using-declarations of base
    // members, then every named member of every base.
    struct Candidate {
      const NamedDecl *found;
      const CXXRecordDecl *in;
    };
    std::vector<Candidate> Cands;
    auto Add = [&](const NamedDecl *ND, const CXXRecordDecl *In) {
      if (ND->getDeclName().isEmpty() || isa<CXXConstructorDecl>(ND) || isa<CXXDestructorDecl>(ND) ||
          isa<UsingDecl>(ND) || isa<UsingDirectiveDecl>(ND) || isa<ConstructorUsingShadowDecl>(ND) ||
          isa<ClassTemplateSpecializationDecl>(ND))
        return;
      if (const auto *RD = dyn_cast<CXXRecordDecl>(ND); RD && RD->isInjectedClassName())
        return;
      Cands.push_back({ND, In});
      // An unscoped enum's enumerators are members of the class too.
      if (const auto *En = dyn_cast<EnumDecl>(ND); En && !En->isScoped())
        for (const EnumConstantDecl *E : En->enumerators())
          Cands.push_back({E, In});
    };
    for (const Decl *D : CXX->decls())
      if (const auto *Sh = dyn_cast<UsingShadowDecl>(D))
        Add(Sh, CXX);
    for (const CXXRecordDecl *R : Classes)
      for (const Decl *D : R->decls())
        if (const auto *ND = dyn_cast<NamedDecl>(D))
          Add(ND, R);
    struct Look {
      bool ambiguous = false;
      std::set<const NamedDecl *> found;
    };
    // Keyed by name for lookup only; never iterated.
    std::map<const void *, Look> Looks;
    auto Lookup = [&](DeclarationName N) -> const Look & {
      auto [It, New] = Looks.try_emplace(N.getAsOpaquePtr());
      if (New) {
        LookupResult LR(Sm, N, Loc, Sema::LookupMemberName);
        LR.suppressDiagnostics();
        Sm.LookupQualifiedName(LR, CXX);
        It->second.ambiguous = LR.isAmbiguous();
        for (const NamedDecl *F : LR)
          It->second.found.insert(F);
      }
      return It->second;
    };
    json::Array Out;
    auto Emit = [&](const NamedDecl *M, const CXXRecordDecl *Owner, AccessSpecifier A, const char *Path,
                    json::Value UsingIn, const char *State) {
      int64_t OwnerId = need(Owner, "inherited_from", Id, false, true);
      Out.push_back(json::Object{{"name", M->getNameAsString()},
                                 {"member", memberRef(M, OwnerId, Id)},
                                 {"declaring_class", OwnerId},
                                 {"access", accessName(A)},
                                 {"path", Path},
                                 {"using_in", std::move(UsingIn)},
                                 {"state", State}});
    };
    for (const Candidate &Cand : Cands) {
      const Look &L = Lookup(Cand.found->getDeclName());
      const char *State = !L.found.count(Cand.found) ? "hidden" : L.ambiguous ? "ambiguous" : "visible";
      if (const auto *Sh = dyn_cast<UsingShadowDecl>(Cand.found)) {
        const NamedDecl *M = Sh->getTargetDecl();
        const CXXRecordDecl *Owner = ownerOf(M);
        if (!Owner)
          continue;
        AccessSpecifier A = Cand.in == CXX ? Sh->getAccess() : reach(CXX, Cand.in, Sh->getAccess()).access;
        json::Value UsingIn = Cand.in == CXX ? json::Value(Id) : json::Value(need(Cand.in, "inherited_from", Id, false, true));
        Emit(M, Owner, A, "using_declaration", std::move(UsingIn), State);
        continue;
      }
      Reach Rc = reach(CXX, Cand.in, Cand.found->getAccess());
      Emit(Cand.found, Cand.in, Rc.access, Rc.direct ? "direct_base" : "indirect_base", nullptr, State);
    }
    // Inheriting constructors. Clang keeps a shadow for each constructor
    // the using-declaration brings in and drops the ones a constructor of
    // this class hides. A copy or move constructor of the base is never a
    // candidate when constructing this class from one argument
    // ([over.match.funcs]), so with one parameter it is hidden too. The
    // using-declaration's own access does not apply: each keeps its own.
    for (const Decl *D : CXX->decls()) {
      const auto *U = dyn_cast<UsingDecl>(D);
      if (!U || U->getDeclName().getNameKind() != DeclarationName::CXXConstructorName)
        continue;
      const CXXRecordDecl *Base = qualifierClass(U);
      if (!Base || !Base->getDefinition())
        continue;
      Base = Base->getDefinition();
      std::vector<const CXXConstructorDecl *> Ctors;
      for (const CXXConstructorDecl *X : Base->ctors())
        Ctors.push_back(X);
      for (const UsingShadowDecl *Sh : U->shadows())
        if (const auto *T = dyn_cast<CXXConstructorDecl>(Sh->getTargetDecl());
            T && std::find(Ctors.begin(), Ctors.end(), T) == Ctors.end())
          Ctors.push_back(T);
      for (const CXXConstructorDecl *Ctor : Ctors) {
        bool Shadowed = std::any_of(U->shadow_begin(), U->shadow_end(),
                                    [&](const UsingShadowDecl *Sh) { return Sh->getTargetDecl() == Ctor; });
        bool Excluded = Ctor->isCopyOrMoveConstructor() && Ctor->getNumParams() == 1;
        const CXXRecordDecl *Owner = ownerOf(Ctor);
        if (!Owner)
          continue;
        Emit(Ctor, Owner, Ctor->getAccess(), "using_declaration", Id, Shadowed && !Excluded ? "visible" : "hidden");
      }
    }
    return Out;
  }

  void emitOne(int64_t Id) {
    Entry &E = Decls[static_cast<size_t>(Id)];
    const Decl *D = E.D;
    json::Object Row;
    json::Object Ent;
    const auto *ND = dyn_cast<NamedDecl>(D);
    if (ND)
      common(Row, ND, Id);
    if (const auto *F = dyn_cast<FunctionDecl>(D)) {
      emitFunction(F, E, Id, Ent);
    } else if (const auto *RD = dyn_cast<RecordDecl>(D)) {
      emitRecord(RD, E, Id, Ent);
    } else if (const auto *En = dyn_cast<EnumDecl>(D)) {
      Ent["kind"] = "enum";
      Ent["scoped"] = answer(En->isScoped());
      Ent["complete"] = answer(En->isComplete());
      Ent["underlying"] = En->getIntegerType().isNull() ? json::Value(nullptr)
                                                        : json::Value(typeId(En->getIntegerType(), Id));
      json::Array Es;
      for (const EnumConstantDecl *K : En->enumerators())
        Es.push_back(json::Object{{"name", K->getNameAsString()}, {"value", llvm::toString(K->getInitVal(), 10)}});
      Ent["enumerators"] = std::move(Es);
    } else if (const auto *A = dyn_cast<TypedefNameDecl>(D)) {
      Ent["kind"] = "alias";
      Ent["keyword"] = isa<TypeAliasDecl>(A) ? "using" : "typedef";
      // Promote first: the target's detail level is fixed when it is first queued.
      if (E.selected)
        if (const TagDecl *T = A->getUnderlyingType()->getAsTagDecl())
          need(T, "alias_target_selected", Id, true);
      Ent["target"] = typeId(A->getUnderlyingType(), Id);
      Ent["canonical"] = typeId(C.getCanonicalType(A->getUnderlyingType()), Id);
    } else if (const auto *N = dyn_cast<NamespaceDecl>(D)) {
      Ent["kind"] = "namespace";
      Ent["inline"] = answer(N->isInline());
      Ent["anonymous"] = answer(N->isAnonymousNamespace());
    } else if (const auto *CT = dyn_cast<ClassTemplateDecl>(D)) {
      Ent["kind"] = "class_template";
      json::Array Tps;
      for (const NamedDecl *TP : *CT->getTemplateParameters()) {
        const char *K = isa<TemplateTypeParmDecl>(TP) ? "type" : isa<NonTypeTemplateParmDecl>(TP) ? "value" : "template";
        Tps.push_back(json::Object{{"kind", K}, {"name", TP->getNameAsString()}, {"pack", answer(TP->isParameterPack())}});
      }
      Ent["template_params"] = std::move(Tps);
    } else if (const auto *V = dyn_cast<VarDecl>(D)) {
      Ent["kind"] = "variable";
      Ent["type"] = useSite(V->getType(), Id, V->isInvalidDecl(), E.full);
      Ent["constexpr"] = answer(V->isConstexpr());
      json::Value Value = nullptr;
      if (const Expr *I = V->getInit(); I && !I->isValueDependent()) {
        Expr::EvalResult ER;
        if (I->EvaluateAsRValue(ER, C))
          Value = ER.Val.getAsString(C, V->getType());
      }
      Ent["value"] = std::move(Value);
    } else {
      Ent["kind"] = "unsupported";
      Ent["clang_kind"] = D->getDeclKindName();
    }
    if (!ND) {
      Row["name"] = "";
      Row["qualified_name"] = "";
      Row["display_name"] = "";
      Row["usr"] = nullptr;
      Row["loc"] = locOf(D->getLocation());
      Row["parent"] = parentOf(D, Id);
      Row["access"] = accessName(D->getAccess());
      Row["implicit"] = answer(D->isImplicit());
      Row["invalid"] = D->isInvalidDecl();
      Row["attrs"] = json::Array{};
      Row["comment"] = nullptr;
    }
    // The parent decides the overload set, for functions only.
    if (E.isFunction) {
      const json::Value *P = Row.get("parent");
      E.scope = P && P->getAsInteger() ? *P->getAsInteger() : -1;
    }
    Row["entity"] = std::move(Ent);
    Decls[static_cast<size_t>(Id)].row = std::move(Row);
  }

  void drain() {
    while (!Queue.empty()) {
      int64_t Id = Queue.front();
      Queue.pop_front();
      emitOne(Id);
    }
  }

  // Resolves one `::`-separated name with Sema's qualified lookup.
  std::vector<NamedDecl *> lookup(const std::string &Sel, std::string &Why, bool &Ambiguous);

  json::Array selectors(const json::Array &Insts);
  json::Array instantiations();
  json::Array constants();
  json::Array macros();
  json::Array overloadSets();
  json::Object target();
};

// Splits "a::b<c::d>::e" at the top-level "::".
std::vector<std::string> splitQualified(const std::string &S) {
  std::vector<std::string> Out;
  std::string Cur;
  int Depth = 0;
  for (size_t I = 0; I < S.size(); ++I) {
    char Ch = S[I];
    if (Ch == '<' || Ch == '(')
      ++Depth;
    if (Ch == '>' || Ch == ')')
      --Depth;
    if (Depth == 0 && Ch == ':' && I + 1 < S.size() && S[I + 1] == ':') {
      Out.push_back(Cur);
      Cur.clear();
      ++I;
      continue;
    }
    Cur += Ch;
  }
  Out.push_back(Cur);
  return Out;
}

std::vector<NamedDecl *> Extractor::lookup(const std::string &Sel, std::string &Why, bool &Ambiguous) {
  Ambiguous = false;
  std::vector<std::string> Parts = splitQualified(Sel);
  DeclContext *DC = C.getTranslationUnitDecl();
  for (size_t I = 0; I < Parts.size(); ++I) {
    const std::string &Comp = Parts[I];
    bool Last = I + 1 == Parts.size();
    if (Comp == "(anonymous namespace)") {
      NamespaceDecl *A = nullptr;
      if (auto *TU = dyn_cast<TranslationUnitDecl>(DC))
        A = TU->getAnonymousNamespace();
      else if (auto *N = dyn_cast<NamespaceDecl>(DC))
        A = N->getAnonymousNamespace();
      if (!A || Last) {
        Why = "no anonymous namespace here";
        return {};
      }
      DC = A;
      continue;
    }
    if (!isIdentifier(Comp)) {
      Why = "component '" + Comp + "' is not an identifier";
      return {};
    }
    DeclarationName Name(&C.Idents.get(Comp));
    if (!Last) {
      LookupResult LR(Sm, Name, Loc, Sema::LookupNestedNameSpecifierName);
      LR.suppressDiagnostics();
      Sm.LookupQualifiedName(LR, DC);
      if (!LR.isSingleResult()) {
        Why = "scope '" + Comp + "' not found or ambiguous";
        return {};
      }
      NamedDecl *ND = LR.getFoundDecl()->getUnderlyingDecl();
      if (auto *NA = dyn_cast<NamespaceAliasDecl>(ND))
        ND = NA->getNamespace();
      if (auto *TD = dyn_cast<TypedefNameDecl>(ND))
        if (TagDecl *Tag = TD->getUnderlyingType()->getAsTagDecl())
          ND = Tag;
      auto *NDC = dyn_cast<DeclContext>(ND);
      if (!NDC) {
        Why = "'" + Comp + "' is not a scope";
        return {};
      }
      if (auto *Tag = dyn_cast<TagDecl>(ND); Tag && Tag->getDefinition())
        NDC = Tag->getDefinition();
      DC = NDC;
      continue;
    }
    for (Sema::LookupNameKind Kind : {Sema::LookupOrdinaryName, Sema::LookupTagName}) {
      LookupResult LR(Sm, Name, Loc, Kind);
      LR.suppressDiagnostics();
      Sm.LookupQualifiedName(LR, DC);
      if (LR.empty())
        continue;
      Ambiguous = LR.isAmbiguous();
      return std::vector<NamedDecl *>(LR.begin(), LR.end());
    }
    Why = "no declaration named '" + Comp + "'";
    return {};
  }
  Why = "empty selector";
  return {};
}

json::Array strings(const std::vector<std::string> &V) {
  json::Array A;
  for (const std::string &S : V)
    A.push_back(S);
  return A;
}

json::Array Extractor::selectors(const json::Array &Insts) {
  json::Array Out;
  for (const Requested &Sel : R.selectors) {
    json::Object O{{"selector", Sel.canonical}, {"spellings", strings(Sel.spellings)}};
    json::Array Ids, Via;
    std::string Why;
    const char *Status = "unmatched";
    if (Sel.canonical.find('<') != std::string::npos) {
      // Answered by the instantiation of the same name.
      for (const json::Value &V : Insts) {
        const json::Object *I = V.getAsObject();
        if (!I || I->getString("spelling") != llvm::StringRef(Sel.canonical))
          continue;
        if (std::optional<int64_t> D = I->getInteger("decl"); D && I->getString("status") == llvm::StringRef("complete")) {
          Ids.push_back(*D);
          need(Decls[static_cast<size_t>(*D)].D, "selected", -1, true);
          Status = "matched";
        } else {
          Why = "the specialization could not be instantiated";
        }
      }
    } else {
      bool Ambiguous = false;
      std::vector<NamedDecl *> Found = lookup(Sel.canonical, Why, Ambiguous);
      for (NamedDecl *ND : Found) {
        if (auto *US = dyn_cast<UsingShadowDecl>(ND)) {
          Via.push_back(json::Object{{"kind", "using_declaration"}, {"loc", locOf(US->getLocation())}});
          ND = US->getTargetDecl();
        }
        if (auto *FT = dyn_cast<FunctionTemplateDecl>(ND))
          ND = FT->getTemplatedDecl();
        Ids.push_back(need(ND, "selected", -1, true));
      }
      if (!Found.empty())
        Status = Ambiguous ? "ambiguous" : "matched";
    }
    O["status"] = Status;
    O["decls"] = std::move(Ids);
    O["via"] = std::move(Via);
    O["reason"] = std::string(Status) == "unmatched" ? json::Value(Why) : json::Value(nullptr);
    Out.push_back(std::move(O));
  }
  return Out;
}

json::Array Extractor::instantiations() {
  json::Array Out;
  for (size_t I = 0; I < R.instantiations.size(); ++I) {
    const Requested &Req = R.instantiations[I];
    json::Object O{{"spelling", Req.canonical}, {"spellings", strings(Req.spellings)}};
    std::string Why;
    bool Ambiguous = false;
    std::vector<NamedDecl *> Found = lookup("__autocxx_inst_" + std::to_string(I), Why, Ambiguous);
    const TypedefNameDecl *TD = Found.size() == 1 ? dyn_cast<TypedefNameDecl>(Found[0]) : nullptr;
    if (!TD || TD->isInvalidDecl()) {
      O["status"] = "failed";
      O["reason"] = "the spelling did not name a type";
      O["type"] = nullptr;
      O["decl"] = nullptr;
      Out.push_back(std::move(O));
      continue;
    }
    QualType T = TD->getUnderlyingType();
    // Done once: a later pass reads the result.
    auto Done = K.instantiated.find(I);
    if (Done == K.instantiated.end()) {
      K.act(Carry::Instantiate, TD);
      Attributing A(S.diags, {Attribution::Kind::Instantiation, static_cast<int64_t>(I)});
      bool Ok = !Sm.RequireCompleteType(Loc, T, diag::err_incomplete_type);
      Done = K.instantiated.emplace(I, Ok).first;
    }
    bool Failed = !Done->second;
    O["status"] = Failed ? "failed" : "complete";
    O["reason"] = Failed ? json::Value("the type is incomplete after instantiation") : json::Value(nullptr);
    O["type"] = typeId(T, -1);
    const TagDecl *Tag = T->getAsTagDecl();
    O["decl"] = Tag ? json::Value(need(Tag, "instantiated", -1, true)) : json::Value(nullptr);
    Out.push_back(std::move(O));
  }
  return Out;
}

json::Array Extractor::constants() {
  json::Array Out;
  for (size_t I = 0; I < R.constants.size(); ++I) {
    const std::string &Name = R.constants[I].canonical;
    json::Object O{{"name", Name}, {"spellings", strings(R.constants[I].spellings)}};
    std::string Why;
    bool Ambiguous = false;
    std::vector<NamedDecl *> F = lookup("__autocxx_const_" + std::to_string(I), Why, Ambiguous);
    bool ViaMacro = !F.empty();
    if (F.empty())
      F = lookup(Name, Why, Ambiguous);
    const auto *V = F.size() == 1 ? dyn_cast<VarDecl>(F[0]) : nullptr;
    O["source"] = nullptr;
    O["value"] = nullptr;
    O["type"] = nullptr;
    if (!V || !V->getInit()) {
      const MacroInfo *MI = isIdentifier(Name) ? CI.getPreprocessor().getMacroInfo(&C.Idents.get(Name)) : nullptr;
      O["status"] = MI && MI->isFunctionLike() ? "function_like_macro" : MI ? "not_constant" : "not_found";
      Out.push_back(std::move(O));
      continue;
    }
    O["source"] = ViaMacro ? "macro" : "variable";
    Expr::EvalResult ER;
    if (!V->getInit()->isValueDependent() && V->getInit()->EvaluateAsRValue(ER, C)) {
      O["status"] = "evaluated";
      O["value"] = ER.Val.getAsString(C, V->getType());
      O["type"] = typeId(V->getType().getUnqualifiedType(), -1);
    } else {
      O["status"] = "not_constant";
    }
    Out.push_back(std::move(O));
  }
  return Out;
}

json::Array Extractor::macros() {
  Preprocessor &PP = CI.getPreprocessor();
  // PP.macros() is a hash table. Locations assign file ids, so they are
  // read only after the macros are in name order.
  std::vector<std::pair<std::string, const MacroInfo *>> Sorted;
  for (const auto &M : PP.macros()) {
    const MacroInfo *MI = PP.getMacroInfo(M.first);
    if (!MI || MI->isBuiltinMacro() || MI->getDefinitionLoc().isInvalid())
      continue;
    if (SM.isInSystemHeader(MI->getDefinitionLoc()))
      continue;
    if (!SM.getFileEntryRefForID(SM.getFileID(SM.getExpansionLoc(MI->getDefinitionLoc()))))
      continue;
    Sorted.emplace_back(M.first->getName().str(), MI);
  }
  std::sort(Sorted.begin(), Sorted.end(), [](const auto &A, const auto &B) { return A.first < B.first; });
  json::Array Out;
  for (const auto &[Name, MI] : Sorted) {
    std::string Toks;
    for (const Token &T : MI->tokens()) {
      if (!Toks.empty())
        Toks += ' ';
      Toks += PP.getSpelling(T);
    }
    Out.push_back(json::Object{{"name", Name},
                               {"function_like", answer(MI->isFunctionLike())},
                               {"tokens", Toks},
                               {"loc", locOf(MI->getDefinitionLoc())}});
  }
  return Out;
}

json::Array Extractor::overloadSets() {
  std::map<std::pair<int64_t, std::string>, int64_t> SetOf;
  std::vector<json::Array> Members;
  std::vector<std::pair<int64_t, std::string>> Keys;
  for (size_t I = 0; I < Decls.size(); ++I) {
    Entry &E = Decls[I];
    if (!E.isFunction)
      continue;
    auto K = std::make_pair(E.scope, E.name);
    auto It = SetOf.find(K);
    int64_t Set;
    if (It == SetOf.end()) {
      Set = static_cast<int64_t>(Members.size());
      SetOf[K] = Set;
      Members.emplace_back();
      Keys.push_back(K);
    } else {
      Set = It->second;
    }
    Members[static_cast<size_t>(Set)].push_back(static_cast<int64_t>(I));
    if (json::Object *Ent = E.row.getObject("entity"))
      (*Ent)["overload_set"] = Set;
  }
  json::Array Out;
  for (size_t I = 0; I < Members.size(); ++I)
    Out.push_back(json::Object{{"id", static_cast<int64_t>(I)},
                               {"scope", Keys[I].first >= 0 ? json::Value(Keys[I].first) : json::Value(nullptr)},
                               {"name", Keys[I].second},
                               {"members", std::move(Members[I])}});
  return Out;
}

json::Object Extractor::target() {
  const TargetInfo &TI = C.getTargetInfo();
  const LangOptions &L = C.getLangOpts();
  return json::Object{
      {"triple", TI.getTriple().str()},
      {"pointer_bits", num(TI.getPointerWidth(LangAS::Default))},
      {"long_bits", num(C.getTypeSize(C.LongTy))},
      {"wchar_bits", num(C.getTypeSize(C.WCharTy))},
      {"long_double_bits", num(C.getTypeSize(C.LongDoubleTy))},
      {"char_signed", answer(L.CharIsSigned)},
      {"cxx_abi", TI.getCXXABI().isMicrosoft() ? "microsoft" : "itanium"},
      {"cplusplus", cplusplusValue(L)},
      {"msvc_version", L.MSCompatibilityVersion ? json::Value(num(L.MSCompatibilityVersion)) : json::Value(nullptr)},
  };
}

void Extractor::walk() {
  Target = target();
  // Instantiations first: selectors naming a specialization read their result.
  Insts = instantiations();
  drain();
  Sels = selectors(Insts);
  drain();
  Consts = constants();
  drain();
}

std::vector<const ClassTemplateSpecializationDecl *> Extractor::pending() const {
  std::vector<const ClassTemplateSpecializationDecl *> Out;
  for (const Entry &E : Decls) {
    const auto *Spec = dyn_cast<ClassTemplateSpecializationDecl>(E.D);
    if (!Spec || !(E.selected || E.layoutUse) || Spec->hasDefinition() || Spec->isDependentType())
      continue;
    if (!K.completed.count(Spec->getCanonicalDecl()))
      Out.push_back(Spec);
  }
  return Out;
}

bool Extractor::consistent() const {
  for (const Entry &E : Decls) {
    const auto *RD = E.isRecord ? dyn_cast<RecordDecl>(E.D) : nullptr;
    const json::Object *Ent = E.row.getObject("entity");
    if (!RD || !Ent)
      continue;
    const RecordDecl *Def = RD->getDefinition();
    bool Now = Def && Def->isCompleteDefinition();
    if (Ent->getBoolean("complete") != std::optional<bool>(Now))
      return false;
  }
  return true;
}

// How a record came to have, or not to have, the layout its uses need.
const char *completion(const Carry &K, const Decl *D, bool Needed, bool Complete) {
  if (auto It = K.completed.find(D->getCanonicalDecl()); It != K.completed.end())
    return It->second ? "completed" : "failed";
  if (!Needed)
    return "not_needed";
  return Complete ? "already_complete" : "unavailable";
}

void Extractor::finish() {
  for (const auto &KV : DeclIds)
    S.declIds[KV.first] = KV.second;
  // Errors raised by Sema work for one declaration make that declaration
  // unreliable, like Clang's own invalid flag. The error stays local to it.
  for (const Diag &D : S.diags.diags)
    if (D.isError() && D.attribution.kind == Attribution::Kind::Decl && D.attribution.decl)
      if (auto It = DeclIds.find(key(D.attribution.decl)); It != DeclIds.end())
        Decls[static_cast<size_t>(It->second)].poisoned = true;
  json::Array Sets = overloadSets();
  json::Array DeclRows, TypeRows, Invalid;
  for (size_t I = 0; I < Decls.size(); ++I) {
    Entry &E = Decls[I];
    json::Object Row = std::move(E.row);
    Row["id"] = static_cast<int64_t>(I);
    Row["included_because"] = std::move(E.reasons);
    Row["more_reasons"] = E.moreReasons;
    if (json::Object *Ent = Row.getObject("entity"); Ent && E.isRecord) {
      // Selection or a by-value use needs a layout; detail alone does not.
      bool Needed = E.selected || E.layoutUse;
      std::optional<bool> Complete = Ent->getBoolean("complete");
      (*Ent)["required"] = Needed ? "layout" : "declaration";
      (*Ent)["completion"] = completion(K, E.D, Needed, Complete && *Complete);
    }
    DeclRows.push_back(std::move(Row));
    if (E.poisoned)
      Invalid.push_back(static_cast<int64_t>(I));
  }
  for (size_t I = 0; I < Types.size(); ++I) {
    json::Object Row = std::move(Types[I]);
    Row["id"] = static_cast<int64_t>(I);
    TypeRows.push_back(std::move(Row));
  }
  int64_t Completed = 0;
  for (const auto &KV : K.completed)
    Completed += KV.second ? 1 : 0;
  json::Object &G = S.graph;
  G["target"] = std::move(Target);
  G["selectors"] = std::move(Sels);
  G["instantiations"] = std::move(Insts);
  G["constants"] = std::move(Consts);
  G["macros"] = macros();
  G["decls"] = std::move(DeclRows);
  G["types"] = std::move(TypeRows);
  G["overload_sets"] = std::move(Sets);
  G["invalid_decls"] = std::move(Invalid);
  G["sema"] = json::Object{{"forced_implicit_members", num(K.forced.size())},
                           {"resolved_exception_specs", num(K.resolved.size())},
                           {"completed_specializations", Completed},
                           {"passes", Passes}};
}

} // namespace

void Collector::HandleDiagnostic(DiagnosticsEngine::Level L, const Diagnostic &Info) {
  DiagnosticConsumer::HandleDiagnostic(L, Info);
  Diag D;
  switch (L) {
  case DiagnosticsEngine::Ignored:
    return;
  case DiagnosticsEngine::Note:
    D.level = "note";
    break;
  case DiagnosticsEngine::Remark:
    D.level = "remark";
    break;
  case DiagnosticsEngine::Warning:
    D.level = "warning";
    break;
  case DiagnosticsEngine::Error:
    D.level = "error";
    break;
  case DiagnosticsEngine::Fatal:
    D.level = "fatal";
    break;
  }
  llvm::SmallString<256> Msg;
  Info.FormatDiagnostic(Msg);
  D.message = Msg.str().str();
  D.phase = phase;
  D.attribution = current;
  if (Info.hasSourceManager() && Info.getLocation().isValid()) {
    const SourceManager &SM = Info.getSourceManager();
    PresumedLoc P = SM.getPresumedLoc(SM.getFileLoc(Info.getLocation()));
    if (P.isValid()) {
      D.file = P.getFilename();
      D.line = P.getLine();
      D.col = P.getColumn();
      if (D.attribution.kind == Attribution::Kind::None && D.file == synthPath) {
        auto It = synthLines.find(D.line);
        if (It != synthLines.end())
          D.attribution = It->second;
      }
    }
  }
  diags.push_back(std::move(D));
}

void buildFiles(CompilerInstance &CI, Session &S) {
  SourceManager &SM = CI.getSourceManager();
  const HeaderSearchOptions &HS = CI.getHeaderSearchOpts();
  const std::string &WD = S.req->workingDir;
  std::vector<std::pair<std::string, std::string>> Candidates;
  Candidates.emplace_back("working_dir", absolute(WD, WD));
  if (!HS.ResourceDir.empty())
    Candidates.emplace_back("resource_dir", absolute(WD, HS.ResourceDir));
  if (!HS.Sysroot.empty() && HS.Sysroot != "/")
    Candidates.emplace_back("sysroot", absolute(WD, HS.Sysroot));
  for (const HeaderSearchOptions::Entry &E : HS.UserEntries)
    Candidates.emplace_back("include_dir", absolute(WD, E.Path));
  for (unsigned I = 0; I < SM.local_sloc_entry_size(); ++I) {
    const SrcMgr::SLocEntry &E = SM.getLocalSLocEntry(I);
    if (!E.isFile())
      continue;
    const SrcMgr::FileInfo &FI = E.getFile();
    std::string Name = FI.getName().str();
    if (Name.empty() || Name == "<built-in>" || Name == "<command line>" || Name == "<scratch space>")
      continue;
    // Every entry is an inclusion, even of a file entered before.
    Inclusion Inc{Name, {}, 0};
    if (SourceLocation IL = FI.getIncludeLoc(); IL.isValid())
      if (PresumedLoc P = SM.getPresumedLoc(IL); P.isValid()) {
        Inc.includer = P.getFilename();
        Inc.line = P.getLine();
      }
    S.files.inclusions.push_back(std::move(Inc));
    if (S.files.known.count(Name))
      continue;
    // The path is reported as Clang opened it: made absolute, never
    // canonicalised, so symlinks and letter case stay as the build wrote them.
    std::string Abs = absolute(WD, Name);
    FileInfo Info;
    const std::pair<std::string, std::string> *Best = nullptr;
    for (const auto &Cand : Candidates)
      if (underPrefix(Abs, Cand.second) && (!Best || Cand.second.size() > Best->second.size()))
        Best = &Cand;
    Info.rel = Abs;
    if (Best) {
      Info.prefixKind = Best->first;
      Info.prefixPath = Best->second;
      std::string Rel = Abs.substr(std::min(Abs.size(), Best->second.size()));
      while (!Rel.empty() && llvm::sys::path::is_separator(Rel.front()))
        Rel.erase(0, 1);
      Info.rel = llvm::sys::path::convert_to_slash(Rel);
    }
    bool InMemory = S.req->inMemory && Abs == S.req->inputFile.name;
    for (const VirtualFile &V : S.req->files)
      InMemory = InMemory || V.name == Abs;
    Info.origin = Name == S.synthPath ? "synthetic" : InMemory ? "in_memory" : "disk";
    Info.system = SrcMgr::isSystem(FI.getFileCharacteristic());
    S.files.known.emplace(Name, std::move(Info));
    S.files.order.push_back(Name);
  }
  // With a dependency list every file the parse read has an id, in the
  // order Clang entered them, whatever the locations name.
  if (S.req->dependencies != Dependencies::None)
    for (const std::string &Name : S.files.order)
      if (Name != S.synthPath)
        S.files.use(Name);
}

int64_t FileTable::use(const std::string &Name) {
  if (auto It = index.find(Name); It != index.end())
    return It->second;
  auto K = known.find(Name);
  if (K == known.end())
    return -1;
  const FileInfo &Info = K->second;
  json::Value Prefix = nullptr;
  if (!Info.prefixPath.empty()) {
    auto P = prefixIds.find(Info.prefixPath);
    if (P == prefixIds.end()) {
      int64_t Pid = static_cast<int64_t>(prefixes.size());
      P = prefixIds.emplace(Info.prefixPath, Pid).first;
      prefixes.push_back(json::Object{{"kind", Info.prefixKind}, {"path", Info.prefixPath}});
    }
    Prefix = P->second;
  }
  int64_t Id = static_cast<int64_t>(entries.size());
  index[Name] = Id;
  entries.push_back(json::Object{
      {"prefix", std::move(Prefix)}, {"path", Info.rel}, {"origin", Info.origin}, {"system", Info.system}});
  return Id;
}

json::Value dependencies(Session &S) {
  Dependencies Mode = S.req->dependencies;
  if (Mode == Dependencies::None)
    return nullptr;
  json::Array Files;
  for (const std::string &Name : S.files.order)
    if (Name != S.synthPath)
      if (int64_t Id = S.files.use(Name); Id >= 0)
        Files.push_back(Id);
  json::Array Edges;
  for (const Inclusion &Inc : S.files.inclusions) {
    if (Inc.file == S.synthPath)
      continue;
    int64_t Id = S.files.use(Inc.file);
    if (Id < 0)
      continue;
    // An include written by the synthetic request file is the request's own.
    json::Value From = nullptr;
    if (!Inc.includer.empty() && Inc.includer != S.synthPath)
      if (int64_t F = S.files.use(Inc.includer); F >= 0)
        From = json::Object{{"file", F}, {"line", num(Inc.line)}};
    Edges.push_back(json::Object{{"file", Id}, {"included_from", std::move(From)}});
  }
  if (Mode == Dependencies::Paths)
    return json::Object{{"mode", "paths"}, {"files", std::move(Files)}};
  return json::Object{{"mode", "include_edges"}, {"edges", std::move(Edges)}};
}

// Each pass walks the whole request. Sema actions (implicit members,
// exception specifications, instantiations) run during the walk and
// completions after it; a pass that ran any, or in which Clang reported any
// change to the AST, starts another. The first pass that changes nothing is
// reported, and its completeness is checked against
// Clang's. The bound stops a chain of templates that keeps asking for more.
void extractGraph(CompilerInstance &CI, Session &S) {
  constexpr int kMaxPasses = 16;
  Carry K;
  Sema &Sm = CI.getSema();
  ASTContext &C = CI.getASTContext();
  SourceManager &SM = C.getSourceManager();
  SourceLocation Loc = SM.getLocForEndOfFile(SM.getMainFileID());
  // The AST reports to the context's listener: the same counter.
  if (!C.getASTMutationListener())
    C.setASTMutationListener(&S.mutations);
  for (int Pass = 1;; ++Pass) {
    int64_t Before = K.actions;
    int64_t ChangesBefore = S.mutations.changes;
    Extractor X(CI, S, K);
    X.Passes = Pass;
    X.walk();
    for (const ClassTemplateSpecializationDecl *Spec : X.pending()) {
      if (!K.act(Carry::Complete, Spec->getCanonicalDecl()))
        continue;
      Attributing A(S.diags, {Attribution::Kind::Decl, 0, Spec->getCanonicalDecl()});
      bool Ok = !Sm.RequireCompleteType(Loc, recordType(C, Spec), diag::err_incomplete_type);
      K.completed[Spec->getCanonicalDecl()] = Ok;
    }
    bool Quiet = K.actions == Before && S.mutations.changes == ChangesBefore;
    if (Quiet && X.consistent()) {
      X.finish();
      break;
    }
    if (Pass == kMaxPasses) {
      S.unstable = true;
      break;
    }
  }
  S.extracted = true;
}

} // namespace acx
