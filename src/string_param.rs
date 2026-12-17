// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use cxx::{CxxString, SharedPtr, UniquePtr};
use std::pin::Pin;

/// A `std::string` argument of a bound C++ map's method, given as a C++ or a
/// Rust string.
///
/// It is a key where the key type is `std::string`, and the value `try_insert` and
/// `insert_or_assign` take where the mapped type is.
///
/// Implemented for references to a [`CxxString`] (`&CxxString`, `&s` where
/// `s` came from [`cxx::let_cxx_string!`], `&UniquePtr<CxxString>`,
/// `&SharedPtr<CxxString>`), which C++ uses as they are, and for `&str` and
/// `&String`, from whose bytes C++ builds the `std::string`: NUL bytes
/// included, allocating beyond the small-string buffer and aborting if that
/// fails. A Rust string is UTF-8, so a key C++ stored which is not is
/// reachable only through a [`CxxString`]. A null pointer panics, as
/// dereferencing it would. Sealed: only `autocxx` implements it.
///
/// ```
/// fn strings(_s: impl autocxx::StringParam) {}
/// cxx::let_cxx_string!(pears = "pears");
/// strings("apples");
/// strings(&String::from("plums"));
/// strings(&pears);
/// strings(&*pears);
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a `StringParam`: a std::string argument is a `&str`, `&String` or `&CxxString`",
    label = "expected a `StringParam`"
)]
pub trait StringParam: private::Sealed {
    #[doc(hidden)]
    fn string_form(&self) -> StringForm<'_>;
}

/// The two forms [`StringParam`] reduces a string to.
#[doc(hidden)]
pub enum StringForm<'a> {
    Cxx(&'a CxxString),
    Str(&'a str),
}

impl<T: ?Sized + private::StringSource> private::Sealed for &T {}
impl<T: ?Sized + private::StringSource> private::Sealed for &mut T {}

impl<T: ?Sized + private::StringSource> StringParam for &T {
    fn string_form(&self) -> StringForm<'_> {
        (**self).string_source()
    }
}

impl<T: ?Sized + private::StringSource> StringParam for &mut T {
    fn string_form(&self) -> StringForm<'_> {
        (**self).string_source()
    }
}

mod private {
    use super::{CxxString, Pin, SharedPtr, StringForm, UniquePtr};

    pub trait Sealed {}

    /// What a reference passed as a [`super::StringParam`] may point at.
    #[diagnostic::on_unimplemented(
        message = "`&{Self}` is not a `StringParam`: a std::string argument is a `&str`, `&String` or `&CxxString`",
        label = "expected a `StringParam`"
    )]
    pub trait StringSource {
        fn string_source(&self) -> StringForm<'_>;
    }

    impl StringSource for str {
        fn string_source(&self) -> StringForm<'_> {
            StringForm::Str(self)
        }
    }

    impl StringSource for String {
        fn string_source(&self) -> StringForm<'_> {
            StringForm::Str(self)
        }
    }

    impl StringSource for CxxString {
        fn string_source(&self) -> StringForm<'_> {
            StringForm::Cxx(self)
        }
    }

    impl StringSource for Pin<&mut CxxString> {
        fn string_source(&self) -> StringForm<'_> {
            StringForm::Cxx(self)
        }
    }

    impl StringSource for Pin<&CxxString> {
        fn string_source(&self) -> StringForm<'_> {
            StringForm::Cxx(self)
        }
    }

    impl StringSource for UniquePtr<CxxString> {
        fn string_source(&self) -> StringForm<'_> {
            StringForm::Cxx(self)
        }
    }

    impl StringSource for SharedPtr<CxxString> {
        fn string_source(&self) -> StringForm<'_> {
            StringForm::Cxx(self)
        }
    }

    impl<T: ?Sized + StringSource> StringSource for &T {
        fn string_source(&self) -> StringForm<'_> {
            (**self).string_source()
        }
    }

    impl<T: ?Sized + StringSource> StringSource for &mut T {
        fn string_source(&self) -> StringForm<'_> {
            (**self).string_source()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(s: impl StringParam) -> Option<Vec<u8>> {
        match s.string_form() {
            StringForm::Cxx(s) => Some(s.as_bytes().to_vec()),
            StringForm::Str(_) => None,
        }
    }

    #[cfg_attr(miri, ignore = "calls into the C++ runtime")]
    #[test]
    fn rust_strings_are_str_and_cxx_strings_are_cxx() {
        cxx::let_cxx_string!(s = "a\0b");
        assert_eq!(form("x"), None);
        assert_eq!(form(&String::from("x")), None);
        let nested: &&str = &"x";
        assert_eq!(form(nested), None);
        assert_eq!(form(&s).as_deref(), Some(&b"a\0b"[..]));
        assert_eq!(form(&*s).as_deref(), Some(&b"a\0b"[..]));
        let nested: &&CxxString = &&*s;
        assert_eq!(form(nested).as_deref(), Some(&b"a\0b"[..]));
        assert_eq!(form(&s.as_ref()).as_deref(), Some(&b"a\0b"[..]));
        assert_eq!(form(&mut s).as_deref(), Some(&b"a\0b"[..]));
    }

    #[cfg_attr(miri, ignore = "calls into the C++ runtime")]
    #[test]
    #[should_panic(expected = "null")]
    fn a_null_unique_ptr_panics() {
        let s: UniquePtr<CxxString> = UniquePtr::null();
        form(&s);
    }
}
