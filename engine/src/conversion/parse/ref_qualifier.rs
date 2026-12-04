// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! C++ *ref-qualifiers* (`void foo() &` / `void foo() &&`), which bindgen
//! reports through `ParseCallbacks::denote_ref_qualifier` and its output
//! otherwise does not show: a ref-qualified method's Rust is identical to an
//! unqualified one's. See google/autocxx#837.
//!
//! # Why this matters
//!
//! `cxx` calls a method by forming a pointer-to-member-function, and a
//! pointer-to-member type cannot express a ref-qualifier, so the generated C++
//! does not compile:
//!
//! ```text
//! error: cannot initialize a variable of type 'void (A::*)()' with an rvalue
//!        of type 'void (A::*)() &'
//!   void (::A::*foo$)() = &::A::foo;
//! ```
//!
//! Knowing the qualifier lets us generate a C++ wrapper which calls the method
//! directly (fine for `&`), or decline to generate anything at all (`&&`).

use crate::vendored_bindgen::callbacks::RefQualifier;

/// The *ref-qualifier* of a C++ member function; that is, what restriction the
/// function places on the value category of the object it is called on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum CppRefQualifier {
    /// No ref-qualifier: callable on lvalues and rvalues alike.
    #[default]
    None,
    /// `void foo() &` (possibly also cv-qualified, e.g. `void foo() const &`).
    /// Callable only on lvalues, which is exactly what autocxx has anyway.
    LValue,
    /// `void foo() &&` (possibly also cv-qualified). Callable only on rvalues.
    RValue,
}

impl From<RefQualifier> for CppRefQualifier {
    fn from(ref_qualifier: RefQualifier) -> Self {
        match ref_qualifier {
            RefQualifier::None => Self::None,
            RefQualifier::LValue => Self::LValue,
            RefQualifier::RValue => Self::RValue,
        }
    }
}
