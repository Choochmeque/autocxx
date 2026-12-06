// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The Rust names of a class's conversion operators, made from the type each
//! one converts to as the declaration spells it.
//!
//! `operator double` is `to_double` and `operator const ns::Unit&` is
//! `to_Unit`: the type's last name, its qualification, cv-qualifiers, `*` and
//! `&` left out, and the words of a builtin type joined by `_`
//! (`to_unsigned_int`). Where two conversion operators of one class would get
//! the same name that way and convert to differently spelled types, each of
//! them is named from the whole spelling instead: every name in it, in order,
//! with `*` read as `ptr`, `&` as `ref` and `&&` as `rvalue_ref`
//! (`to_const_ns_Unit_ref`). Two declarations of one spelling - a `const` and
//! a non-`const` overload - share their name, and the overload tracker numbers
//! the second as it numbers any overload.
//!
//! Also the spelling the generated C++ names a conversion operator's target
//! type by: see [`globally_qualified`].

use indexmap::map::IndexMap as HashMap;

use crate::conversion::{generated_names, ConversionTarget};

#[derive(Debug, PartialEq, Eq)]
enum Token<'a> {
    Word(&'a str),
    Punct(&'static str),
}

/// The words and punctuation of a C++ type's spelling, and whether anything
/// else was passed over: whitespace never counts, anything else does.
fn tokenize(spelling: &str) -> (Vec<Token<'_>>, bool) {
    const PUNCTUATION: &[&str] = &["::", "&&", "&", "*", "<", ">", ",", "(", ")", "[", "]"];
    let mut out = Vec::new();
    let mut skipped = false;
    let mut rest = spelling;
    while let Some(c) = rest.chars().next() {
        if c.is_alphanumeric() || c == '_' {
            let end = rest
                .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                .unwrap_or(rest.len());
            out.push(Token::Word(&rest[..end]));
            rest = &rest[end..];
        } else if let Some(punct) = PUNCTUATION.iter().find(|p| rest.starts_with(**p)) {
            out.push(Token::Punct(punct));
            rest = &rest[punct.len()..];
        } else {
            skipped |= !c.is_whitespace();
            rest = &rest[c.len_utf8()..];
        }
    }
    (out, skipped)
}

/// The words and punctuation of a C++ type's spelling, anything else passed
/// over.
fn tokens(spelling: &str) -> Vec<Token<'_>> {
    tokenize(spelling).0
}

/// The words of a type's spelling which name no entity, so take no `::`.
fn is_keyword(word: &str) -> bool {
    matches!(
        word,
        "const"
            | "volatile"
            | "__restrict"
            | "void"
            | "bool"
            | "char"
            | "wchar_t"
            | "char8_t"
            | "char16_t"
            | "char32_t"
            | "short"
            | "int"
            | "long"
            | "signed"
            | "unsigned"
            | "float"
            | "double"
            | "__int128"
            | "__float128"
            | "_Float16"
            | "__fp16"
            | "__bf16"
            | "true"
            | "false"
    ) || word.starts_with(|c: char| c.is_ascii_digit())
}

/// A canonical type's spelling with every name it holds qualified from the
/// global namespace: `const ns::Unit &` becomes `const ::ns::Unit &`.
///
/// The generated C++ names a conversion function by this, `operator` and the
/// type, and C++ looks the names in such a type up in the receiver's class
/// before anywhere else, so a member of that class could otherwise stand in
/// for one. A name qualified from the global namespace is looked up there
/// alone. `None` for a spelling which cannot follow `operator` or which holds
/// something unrecognised: a pointer or reference to a function or an array,
/// a type in an unnamed namespace, anything with a parenthesis or a bracket.
pub(crate) fn globally_qualified(spelling: &str) -> Option<String> {
    let (tokens, skipped) = tokenize(spelling);
    if skipped || tokens.is_empty() {
        return None;
    }
    let mut out = String::new();
    let mut after_name = false;
    for token in tokens {
        match token {
            Token::Punct("(" | ")" | "[" | "]") => return None,
            Token::Punct("::") if after_name => {
                out.push_str("::");
                after_name = false;
                continue;
            }
            // A space after `<` too: `<:` is a digraph.
            Token::Punct("::") => {
                if !out.is_empty() && !out.ends_with(' ') {
                    out.push(' ');
                }
                out.push_str("::");
                after_name = false;
                continue;
            }
            Token::Word(word) if is_keyword(word) => {
                if !out.is_empty() && !out.ends_with(['<', ' ']) {
                    out.push(' ');
                }
                out.push_str(word);
                after_name = false;
                continue;
            }
            Token::Word(word) => {
                if !out.ends_with("::") {
                    if !out.is_empty() && !out.ends_with(' ') {
                        out.push(' ');
                    }
                    out.push_str("::");
                }
                out.push_str(word);
                after_name = true;
                continue;
            }
            Token::Punct(">") => {
                out.push('>');
                after_name = true;
                continue;
            }
            Token::Punct(",") => out.push_str(", "),
            Token::Punct("<") => out.push('<'),
            Token::Punct(punct) => {
                if !out.is_empty() && !out.ends_with(['<', ' ']) {
                    out.push(' ');
                }
                out.push_str(punct);
            }
        }
        after_name = false;
    }
    Some(out)
}

fn is_cv(word: &str) -> bool {
    matches!(word, "const" | "volatile")
}

/// `to_` and the words, joined by `_` with no `__` anywhere: cxx refuses an
/// identifier holding one.
fn to_name<'a>(words: impl IntoIterator<Item = &'a str>) -> String {
    let joined =
        generated_names::join_without_double_underscores(std::iter::once("to").chain(words));
    let mut out = String::with_capacity(joined.len());
    for c in joined.chars() {
        if !(c == '_' && out.ends_with('_')) {
            out.push(c);
        }
    }
    out
}

/// The name from the type's last name: outside any template argument list,
/// the words after the last `::`, cv-qualifiers left out.
fn short_name(spelling: &str) -> String {
    let mut depth = 0usize;
    let mut words: Vec<&str> = Vec::new();
    for token in tokens(spelling) {
        match token {
            Token::Punct("<") => depth += 1,
            Token::Punct(">") => depth = depth.saturating_sub(1),
            Token::Punct("::") if depth == 0 => words.clear(),
            Token::Word(word) if depth == 0 && !is_cv(word) => words.push(word),
            _ => {}
        }
    }
    to_name(words)
}

/// The name from every word of the spelling, punctuation which changes the
/// type read as a word too.
fn full_name(spelling: &str) -> String {
    let words = tokens(spelling)
        .into_iter()
        .filter_map(|token| match token {
            Token::Word(word) => Some(word),
            Token::Punct("*") => Some("ptr"),
            Token::Punct("&") => Some("ref"),
            Token::Punct("&&") => Some("rvalue_ref"),
            Token::Punct(_) => None,
        });
    to_name(words)
}

/// The name each of one class's conversion operators asks for, by the target
/// type's spelling. Declarations sharing a spelling share an entry.
pub(super) fn conversion_names<'a>(
    targets: impl IntoIterator<Item = &'a str>,
) -> HashMap<&'a str, String> {
    let mut spellings_by_short: HashMap<String, Vec<&'a str>> = HashMap::new();
    for target in targets {
        let spellings = spellings_by_short.entry(short_name(target)).or_default();
        if !spellings.contains(&target) {
            spellings.push(target);
        }
    }
    let mut names = HashMap::new();
    for (short, spellings) in spellings_by_short {
        if spellings.len() == 1 {
            names.insert(spellings[0], short);
        } else {
            for spelling in spellings {
                names.insert(spelling, full_name(spelling));
            }
        }
    }
    names
}

/// A spelling with no space beside punctuation, so that `const Unit &` and
/// `const Unit&` compare equal.
pub(crate) fn compact(spelling: &str) -> String {
    let mut out = String::new();
    let mut pending_space = false;
    for c in spelling.chars() {
        if c.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        let word_char = |c: char| c.is_alphanumeric() || c == '_';
        if pending_space && word_char(c) && out.ends_with(word_char) {
            out.push(' ');
        }
        pending_space = false;
        out.push(c);
    }
    out
}

/// The C++ names a conversion function answers to: `operator` and the target
/// type, as the declaration spells it or as the canonical type, each with or
/// without the spaces beside punctuation. A typedef and the type it names
/// declare conversion functions to one type, so either names it.
pub(crate) fn conversion_function_names(target: &ConversionTarget) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for spelling in [&target.written, &target.canonical] {
        for name in [
            format!("operator {spelling}"),
            format!("operator {}", compact(spelling)),
        ] {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::{compact, conversion_names, full_name, globally_qualified, short_name};

    #[test]
    fn test_compact() {
        assert_eq!(compact("const Unit &"), "const Unit&");
        assert_eq!(compact("unsigned  int"), "unsigned int");
        assert_eq!(compact("ns::Box<int, char> *"), "ns::Box<int,char>*");
        assert_eq!(compact("operator unsigned int"), "operator unsigned int");
    }

    #[test]
    fn test_globally_qualified() {
        let q = |s| globally_qualified(s);
        assert_eq!(q("double").as_deref(), Some("double"));
        assert_eq!(q("unsigned int").as_deref(), Some("unsigned int"));
        assert_eq!(q("const ns::Unit &").as_deref(), Some("const ::ns::Unit &"));
        assert_eq!(q("Unit").as_deref(), Some("::Unit"));
        assert_eq!(q("volatile int *").as_deref(), Some("volatile int *"));
        assert_eq!(q("int *const").as_deref(), Some("int * const"));
        assert_eq!(q("::ns::Unit").as_deref(), Some("::ns::Unit"));
        assert_eq!(
            q("std::__1::basic_string<char, std::__1::char_traits<char>>").as_deref(),
            Some("::std::__1::basic_string<char, ::std::__1::char_traits<char>>")
        );
        assert_eq!(
            q("ns::Box<ns::Unit, 3>::Inner *").as_deref(),
            Some("::ns::Box< ::ns::Unit, 3>::Inner *")
        );
        assert_eq!(q("void (*)()"), None);
        assert_eq!(q("int (&)[3]"), None);
        assert_eq!(q("(anonymous namespace)::Unit"), None);
        assert_eq!(q("Box<-1>"), None);
    }

    #[test]
    fn test_short_names() {
        assert_eq!(short_name("double"), "to_double");
        assert_eq!(short_name("bool"), "to_bool");
        assert_eq!(short_name("unsigned int"), "to_unsigned_int");
        assert_eq!(short_name("long long"), "to_long_long");
        assert_eq!(short_name("const ns::Unit &"), "to_Unit");
        assert_eq!(short_name("ns::Outer::Inner"), "to_Inner");
        assert_eq!(short_name("std::string"), "to_string");
        assert_eq!(short_name("const char *"), "to_char");
        assert_eq!(short_name("ns::Box<ns::Unit, 3>"), "to_Box");
        assert_eq!(short_name("volatile int"), "to_int");
        assert_eq!(short_name("__int128"), "to_int128");
        assert_eq!(short_name("Weird__name_"), "to_Weird_name_");
    }

    #[test]
    fn test_full_names() {
        assert_eq!(full_name("double"), "to_double");
        assert_eq!(full_name("const ns::Unit &"), "to_const_ns_Unit_ref");
        assert_eq!(full_name("ns::Unit *"), "to_ns_Unit_ptr");
        assert_eq!(full_name("ns::Unit &&"), "to_ns_Unit_rvalue_ref");
        assert_eq!(full_name("const char *const"), "to_const_char_ptr_const");
        assert_eq!(full_name("ns::Box<ns::Unit, 3>"), "to_ns_Box_ns_Unit_3");
    }

    #[test]
    fn test_collisions_take_full_names() {
        let names = conversion_names(["a::Len", "b::Len", "double", "double"]);
        assert_eq!(names["a::Len"], "to_a_Len");
        assert_eq!(names["b::Len"], "to_b_Len");
        assert_eq!(names["double"], "to_double");
        assert_eq!(names.len(), 3);
    }

    #[test]
    fn test_value_and_reference_of_one_class() {
        let names = conversion_names(["Unit", "const Unit &"]);
        assert_eq!(names["Unit"], "to_Unit");
        assert_eq!(names["const Unit &"], "to_const_Unit_ref");
    }

    #[test]
    fn test_lone_reference_keeps_the_short_name() {
        let names = conversion_names(["const Unit &", "int"]);
        assert_eq!(names["const Unit &"], "to_Unit");
        assert_eq!(names["int"], "to_int");
    }
}
