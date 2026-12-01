// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use cxx::{CxxString, SharedPtr, UniquePtr};
use std::pin::Pin;

/// A key for a bound C++ map whose key type is `std::string`, given as a C++
/// or a Rust string.
///
/// Implemented for references to a [`CxxString`] (`&CxxString`, `&key` where
/// `key` came from [`cxx::let_cxx_string!`], `&UniquePtr<CxxString>`,
/// `&SharedPtr<CxxString>`), which the map looks up as they are, and for
/// `&str` and `&String`, from whose bytes C++ builds one `std::string` per
/// call: NUL bytes included, allocating beyond the small-string buffer and
/// aborting if that fails. A Rust string is UTF-8, so a key C++ stored which
/// is not is reachable only through a [`CxxString`]. A null pointer panics,
/// as dereferencing it would. Sealed: only `autocxx` implements it.
///
/// ```
/// fn lookups(_key: impl autocxx::StringKeyParam) {}
/// cxx::let_cxx_string!(pears = "pears");
/// lookups("apples");
/// lookups(&String::from("plums"));
/// lookups(&pears);
/// lookups(&*pears);
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a `StringKeyParam`: a string key is a `&str`, `&String` or `&CxxString`",
    label = "expected a `StringKeyParam`"
)]
pub trait StringKeyParam: private::Sealed {
    #[doc(hidden)]
    fn string_key(&self) -> StringKey<'_>;
}

/// The two forms [`StringKeyParam`] reduces a key to.
#[doc(hidden)]
pub enum StringKey<'a> {
    Cxx(&'a CxxString),
    Str(&'a str),
}

impl<T: ?Sized + private::KeySource> private::Sealed for &T {}
impl<T: ?Sized + private::KeySource> private::Sealed for &mut T {}

impl<T: ?Sized + private::KeySource> StringKeyParam for &T {
    fn string_key(&self) -> StringKey<'_> {
        (**self).key_source()
    }
}

impl<T: ?Sized + private::KeySource> StringKeyParam for &mut T {
    fn string_key(&self) -> StringKey<'_> {
        (**self).key_source()
    }
}

mod private {
    use super::*;

    pub trait Sealed {}

    /// What a reference passed as a [`super::StringKeyParam`] may point at.
    #[diagnostic::on_unimplemented(
        message = "`&{Self}` is not a `StringKeyParam`: a string key is a `&str`, `&String` or `&CxxString`",
        label = "expected a `StringKeyParam`"
    )]
    pub trait KeySource {
        fn key_source(&self) -> StringKey<'_>;
    }

    impl KeySource for str {
        fn key_source(&self) -> StringKey<'_> {
            StringKey::Str(self)
        }
    }

    impl KeySource for String {
        fn key_source(&self) -> StringKey<'_> {
            StringKey::Str(self)
        }
    }

    impl KeySource for CxxString {
        fn key_source(&self) -> StringKey<'_> {
            StringKey::Cxx(self)
        }
    }

    impl KeySource for Pin<&mut CxxString> {
        fn key_source(&self) -> StringKey<'_> {
            StringKey::Cxx(self)
        }
    }

    impl KeySource for Pin<&CxxString> {
        fn key_source(&self) -> StringKey<'_> {
            StringKey::Cxx(self)
        }
    }

    impl KeySource for UniquePtr<CxxString> {
        fn key_source(&self) -> StringKey<'_> {
            StringKey::Cxx(self)
        }
    }

    impl KeySource for SharedPtr<CxxString> {
        fn key_source(&self) -> StringKey<'_> {
            StringKey::Cxx(self)
        }
    }

    impl<T: ?Sized + KeySource> KeySource for &T {
        fn key_source(&self) -> StringKey<'_> {
            (**self).key_source()
        }
    }

    impl<T: ?Sized + KeySource> KeySource for &mut T {
        fn key_source(&self) -> StringKey<'_> {
            (**self).key_source()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(key: impl StringKeyParam) -> Option<Vec<u8>> {
        match key.string_key() {
            StringKey::Cxx(key) => Some(key.as_bytes().to_vec()),
            StringKey::Str(_) => None,
        }
    }

    #[test]
    fn rust_strings_are_str_and_cxx_strings_are_cxx() {
        cxx::let_cxx_string!(key = "a\0b");
        assert_eq!(form("x"), None);
        assert_eq!(form(&String::from("x")), None);
        let nested: &&str = &"x";
        assert_eq!(form(nested), None);
        assert_eq!(form(&key).as_deref(), Some(&b"a\0b"[..]));
        assert_eq!(form(&*key).as_deref(), Some(&b"a\0b"[..]));
        let nested: &&CxxString = &&*key;
        assert_eq!(form(nested).as_deref(), Some(&b"a\0b"[..]));
        assert_eq!(form(&key.as_ref()).as_deref(), Some(&b"a\0b"[..]));
        assert_eq!(form(&mut key).as_deref(), Some(&b"a\0b"[..]));
    }

    #[test]
    #[should_panic(expected = "null")]
    fn a_null_unique_ptr_panics() {
        let key: UniquePtr<CxxString> = UniquePtr::null();
        form(&key);
    }
}
