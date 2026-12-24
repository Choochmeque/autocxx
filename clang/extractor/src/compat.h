// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

// Every use of a Clang API that changes between LLVM releases goes through
// this file; the rest of the extractor calls these helpers. The supported
// release is LLVM 22. To support another major, widen the check below and the
// one in CMakeLists.txt, then give each helper whose API differs an
// `#if LLVM_VERSION_MAJOR` branch here.

#ifndef AUTOCXX_CLANG_COMPAT_H
#define AUTOCXX_CLANG_COMPAT_H

#include "clang/AST/ASTContext.h"
#include "clang/AST/DeclCXX.h"
#include "clang/AST/Type.h"
#include "llvm/Config/llvm-config.h"

#if LLVM_VERSION_MAJOR != 22
#error "autocxx-clang supports LLVM 22"
#endif

namespace acx {

inline clang::QualType recordType(const clang::ASTContext &C, const clang::RecordDecl *RD) {
  return C.getCanonicalTagType(RD);
}

// The written qualifier and keyword of a tag or typedef name carry no fact the
// graph needs: the use site keeps the spelling. Clang stores them in a
// non-canonical tag type.
inline bool unwrapNameSugar(const clang::Type *P, clang::QualType &Inner) {
  if (llvm::isa<clang::TagType>(P) && !P->isCanonicalUnqualified()) {
    Inner = P->getCanonicalTypeInternal();
    return true;
  }
  return false;
}

// The class a using-declaration's qualifier names.
inline const clang::CXXRecordDecl *qualifierClass(const clang::UsingDecl *U) {
  return U->getQualifier().getAsRecordDecl();
}

} // namespace acx

#endif
