// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! What one `exception!` registers, read from how it is spelled.

use crate::cpp_names::DirectiveSpelling;

/// What one `exception!` registers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExceptionRequest<'a> {
    /// A class or an enum the headers declare, named as C++ spells it.
    Named(&'a DirectiveSpelling),
    /// A thrown string of one kind, which is copied into a `std::string`.
    Text(ThrownText),
    /// A built-in arithmetic type or a sized integer typedef, by the one
    /// C++ spelling which stands for all of its spellings: `int` for
    /// `signed int`, `int8_t` for `signed char`.
    Scalar(&'static str),
}

/// The kinds of thrown string `exception!` registers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ThrownText {
    /// `std::string`.
    StdString,
    /// `const char*` or `char*`: a C string. Both are caught as `const
    /// char*`, which a C++ `catch` also matches to a thrown `char*`. Some
    /// compilers match a `catch (char*)` to a thrown `const char*` and others
    /// do not, so the two spellings are not kept apart.
    ConstCharPointer,
}

/// Each scalar spelling `exception!` accepts, and the one it stands for.
const SCALARS: &[(&str, &str)] = &[
    ("bool", "bool"),
    ("char", "char"),
    ("signed char", "int8_t"),
    ("unsigned char", "uint8_t"),
    ("int8_t", "int8_t"),
    ("uint8_t", "uint8_t"),
    ("int16_t", "int16_t"),
    ("uint16_t", "uint16_t"),
    ("int32_t", "int32_t"),
    ("uint32_t", "uint32_t"),
    ("int64_t", "int64_t"),
    ("uint64_t", "uint64_t"),
    ("std::int8_t", "int8_t"),
    ("std::uint8_t", "uint8_t"),
    ("std::int16_t", "int16_t"),
    ("std::uint16_t", "uint16_t"),
    ("std::int32_t", "int32_t"),
    ("std::uint32_t", "uint32_t"),
    ("std::int64_t", "int64_t"),
    ("std::uint64_t", "uint64_t"),
    ("short", "short"),
    ("short int", "short"),
    ("signed short", "short"),
    ("signed short int", "short"),
    ("unsigned short", "unsigned short"),
    ("unsigned short int", "unsigned short"),
    ("int", "int"),
    ("signed", "int"),
    ("signed int", "int"),
    ("unsigned", "unsigned int"),
    ("unsigned int", "unsigned int"),
    ("long", "long"),
    ("long int", "long"),
    ("signed long", "long"),
    ("signed long int", "long"),
    ("unsigned long", "unsigned long"),
    ("unsigned long int", "unsigned long"),
    ("long long", "long long"),
    ("long long int", "long long"),
    ("signed long long", "long long"),
    ("signed long long int", "long long"),
    ("unsigned long long", "unsigned long long"),
    ("unsigned long long int", "unsigned long long"),
    ("float", "float"),
    ("double", "double"),
    ("size_t", "size_t"),
    ("std::size_t", "size_t"),
];

/// Types C++ can throw which `exception!` does not register, though a
/// lookup by name might find something under the spelling.
const REFUSED: &[&str] = &[
    "void",
    "wchar_t",
    "char8_t",
    "char16_t",
    "char32_t",
    "long double",
    "__int128",
    "unsigned __int128",
    "std::nullptr_t",
    "nullptr_t",
    "std::string_view",
    "std::wstring",
    "std::u8string",
    "std::u16string",
    "std::u32string",
    "std::wstring_view",
    "std::u8string_view",
    "std::u16string_view",
    "std::u32string_view",
];

/// What the message refusing a request says `exception!` registers.
const ACCEPTED: &str = "It registers a class or an enum, named as C++ spells it with its \
     namespaces and any enclosing classes, as in exception!(\"ns::Outer::Error\"); a thrown \
     string as std::string, const char* or char*; or bool, char, a built-in integer or \
     floating-point type or a sized integer typedef such as int32_t or size_t.";

impl<'a> ExceptionRequest<'a> {
    /// What `request` registers, or why it registers nothing, as the message
    /// to refuse it with.
    ///
    /// # Errors
    ///
    /// Returns the refusal message when `request` names nothing `exception!`
    /// can register.
    pub fn new(request: &'a DirectiveSpelling) -> Result<Self, String> {
        let spelling = normalize(request.cpp());
        let spelling = spelling.as_str();
        let refuse = |what: &str| {
            Err(format!(
                "exception!(\"{}\") {what}. {ACCEPTED}",
                request.written()
            ))
        };
        if spelling.is_empty() || spelling.contains('*') && spelling.split("::").any(|c| c == "*") {
            return refuse("does not name a class or any other type it can register");
        }
        if let Some(text) = match spelling {
            "std::string" => Some(ThrownText::StdString),
            "const char*" | "char const*" | "char*" => Some(ThrownText::ConstCharPointer),
            _ => None,
        } {
            return Ok(Self::Text(text));
        }
        if let Some((_, canonical)) = SCALARS.iter().find(|(s, _)| *s == spelling) {
            return Ok(Self::Scalar(canonical));
        }
        if spelling.contains('&') {
            refuse("names a reference, which a thrown value never is")
        } else if spelling.contains('[') || spelling.contains(']') {
            refuse("names an array, which a thrown value never is")
        } else if spelling.contains('*') {
            refuse("names a pointer other than const char* or char*")
        } else if REFUSED.contains(&spelling) || spelling.starts_with("std::basic_string") {
            refuse("names a type it does not register")
        } else {
            Ok(Self::Named(request))
        }
    }
}

/// `request` with each run of whitespace made one space and none beside a
/// `*`, `&`, `[`, `]` or `::`.
fn normalize(request: &str) -> String {
    let mut spelling = request.split_whitespace().collect::<Vec<_>>().join(" ");
    for token in ["*", "&", "[", "]", "::"] {
        spelling = spelling
            .replace(&format!(" {token}"), token)
            .replace(&format!("{token} "), token);
    }
    spelling
}

#[cfg(test)]
mod tests {
    use super::{ExceptionRequest, ThrownText};
    use crate::cpp_names::DirectiveSpelling;

    fn spelling(text: &str) -> DirectiveSpelling {
        DirectiveSpelling::new(text.to_string()).expect("a spelling the rule takes")
    }

    #[test]
    fn test_exception_request_kinds() {
        for (text, expected) in [
            ("ParseError", None),
            ("ns::Outer::Error", None),
            ("std::runtime_error", None),
            (
                "std::string",
                Some(ExceptionRequest::Text(ThrownText::StdString)),
            ),
            (
                "::std::string",
                Some(ExceptionRequest::Text(ThrownText::StdString)),
            ),
            (
                "const char*",
                Some(ExceptionRequest::Text(ThrownText::ConstCharPointer)),
            ),
            (
                "const  char *",
                Some(ExceptionRequest::Text(ThrownText::ConstCharPointer)),
            ),
            (
                "char const*",
                Some(ExceptionRequest::Text(ThrownText::ConstCharPointer)),
            ),
            (
                "char*",
                Some(ExceptionRequest::Text(ThrownText::ConstCharPointer)),
            ),
            ("int", Some(ExceptionRequest::Scalar("int"))),
            ("signed int", Some(ExceptionRequest::Scalar("int"))),
            ("unsigned", Some(ExceptionRequest::Scalar("unsigned int"))),
            (
                "unsigned  long long",
                Some(ExceptionRequest::Scalar("unsigned long long")),
            ),
            ("int32_t", Some(ExceptionRequest::Scalar("int32_t"))),
            ("std::int32_t", Some(ExceptionRequest::Scalar("int32_t"))),
            ("signed char", Some(ExceptionRequest::Scalar("int8_t"))),
            ("unsigned char", Some(ExceptionRequest::Scalar("uint8_t"))),
            ("char", Some(ExceptionRequest::Scalar("char"))),
            ("bool", Some(ExceptionRequest::Scalar("bool"))),
            ("double", Some(ExceptionRequest::Scalar("double"))),
            ("std::size_t", Some(ExceptionRequest::Scalar("size_t"))),
        ] {
            let request = spelling(text);
            let got = ExceptionRequest::new(&request);
            match expected {
                None => assert_eq!(got, Ok(ExceptionRequest::Named(&request)), "{text}"),
                Some(expected) => assert_eq!(got, Ok(expected), "{text}"),
            }
        }
    }

    #[test]
    fn test_exception_request_refusals() {
        for (text, reason) in [
            ("", "does not name"),
            ("*", "does not name"),
            ("ns::*", "does not name"),
            ("int&", "a reference"),
            ("const int &", "a reference"),
            ("std::string&&", "a reference"),
            ("int[4]", "an array"),
            ("int*", "a pointer other than"),
            ("void*", "a pointer other than"),
            ("const wchar_t*", "a pointer other than"),
            ("unsigned char*", "a pointer other than"),
            ("void", "does not register"),
            ("wchar_t", "does not register"),
            ("char16_t", "does not register"),
            ("long double", "does not register"),
            ("std::string_view", "does not register"),
            ("std::wstring", "does not register"),
            ("std::basic_string<char>", "does not register"),
        ] {
            let request = spelling(text);
            let message = ExceptionRequest::new(&request).expect_err(text);
            assert!(message.contains(reason), "{text}: {message}");
            assert!(
                message.contains("std::string, const char* or char*"),
                "{text}: {message}"
            );
        }
    }
}
