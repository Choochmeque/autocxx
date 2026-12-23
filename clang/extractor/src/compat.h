// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

// The Clang API differences between the supported LLVM releases, 21 and 22.

#ifndef AUTOCXX_CLANG_COMPAT_H
#define AUTOCXX_CLANG_COMPAT_H

#include "clang/AST/ASTContext.h"
#include "clang/AST/DeclCXX.h"
#include "clang/AST/Type.h"
#include "llvm/Config/llvm-config.h"

#if LLVM_VERSION_MAJOR < 21 || LLVM_VERSION_MAJOR > 22
#error "autocxx-clang supports LLVM 21 and 22"
#endif

namespace acx {

inline clang::QualType recordType(const clang::ASTContext &C, const clang::RecordDecl *RD) {
#if LLVM_VERSION_MAJOR >= 22
  return C.getCanonicalTagType(RD);
#else
  return C.getRecordType(RD);
#endif
}

// The written qualifier and keyword of a tag or typedef name carry no fact the
// graph needs: the use site keeps the spelling. LLVM 21 wraps such names in an
// ElaboratedType; LLVM 22 stores them in a non-canonical tag type.
inline bool unwrapNameSugar(const clang::Type *P, clang::QualType &Inner) {
#if LLVM_VERSION_MAJOR >= 22
  if (llvm::isa<clang::TagType>(P) && !P->isCanonicalUnqualified()) {
    Inner = P->getCanonicalTypeInternal();
    return true;
  }
#else
  if (const auto *E = llvm::dyn_cast<clang::ElaboratedType>(P)) {
    Inner = E->getNamedType();
    return true;
  }
#endif
  return false;
}

// The class a using-declaration's qualifier names. LLVM 22 made the
// qualifier a value type.
inline const clang::CXXRecordDecl *qualifierClass(const clang::UsingDecl *U) {
#if LLVM_VERSION_MAJOR >= 22
  return U->getQualifier().getAsRecordDecl();
#else
  const clang::NestedNameSpecifier *Q = U->getQualifier();
  return Q ? Q->getAsRecordDecl() : nullptr;
#endif
}

} // namespace acx

#endif
