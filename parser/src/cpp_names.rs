// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Shapes of C++ names which directives accept.

use std::borrow::Cow;
use std::fmt::{self, Display};
use std::hash::{Hash, Hasher};

/// A word or a piece of punctuation of a C++ spelling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CppToken<'a> {
    /// An identifier, a keyword or a number.
    Word(&'a str),
    /// `::`, `&&`, `&`, `*`, `<`, `>`, `,` or a parenthesis or bracket.
    Punct(&'static str),
    /// A string or character literal, quotes included, from
    /// [`Literals::Opaque`] tokens only. A prefix such as `u8` or `R` is the
    /// [`CppToken::Word`] before it.
    Literal(&'a str),
    /// Any other character but whitespace.
    Other(char),
}

/// What [`cpp_tokens`] makes of a string or character literal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Literals {
    /// One [`CppToken::Literal`], so nothing in it reads as C++.
    Opaque,
    /// Its quotes as [`CppToken::Other`] and what is between them as tokens.
    Tokenized,
}

/// The tokens of a C++ spelling, each with the byte offset it starts at.
/// Whitespace separates tokens and is none.
pub fn cpp_tokens(
    spelling: &str,
    literals: Literals,
) -> impl Iterator<Item = (usize, CppToken<'_>)> {
    const PUNCTUATION: &[&str] = &["::", "&&", "&", "*", "<", ">", ",", "(", ")", "[", "]"];
    const RAW_PREFIXES: &[&str] = &["R", "u8R", "uR", "UR", "LR"];
    let word_char = |c: char| c.is_alphanumeric() || c == '_';
    let mut at = 0;
    let mut last_word: Option<(usize, &str)> = None;
    std::iter::from_fn(move || loop {
        let rest = &spelling[at..];
        let c = rest.chars().next()?;
        let start = at;
        if word_char(c) {
            let mut end = rest.find(|c: char| !word_char(c)).unwrap_or(rest.len());
            // A digit separator, as in `1'000`, belongs to the number.
            if c.is_ascii_digit() && literals == Literals::Opaque {
                while rest[end..].starts_with('\'')
                    && rest[end + 1..].starts_with(|c: char| c.is_ascii_alphanumeric())
                {
                    end += 1 + rest[end + 1..]
                        .find(|c: char| !word_char(c))
                        .unwrap_or(rest.len() - end - 1);
                }
            }
            at += end;
            last_word = Some((at, &rest[..end]));
            return Some((start, CppToken::Word(&rest[..end])));
        }
        let after_word = last_word
            .filter(|(end, _)| *end == start)
            .map(|(_, word)| word);
        last_word = None;
        if literals == Literals::Opaque && (c == '"' || c == '\'') {
            let raw = c == '"' && after_word.is_some_and(|word| RAW_PREFIXES.contains(&word));
            let len = if raw {
                raw_literal_len(rest)
            } else {
                quoted_literal_len(rest, c)
            };
            at += len;
            return Some((start, CppToken::Literal(&rest[..len])));
        }
        if let Some(punct) = PUNCTUATION.iter().find(|p| rest.starts_with(**p)) {
            at += punct.len();
            return Some((start, CppToken::Punct(punct)));
        }
        at += c.len_utf8();
        if !c.is_whitespace() {
            return Some((start, CppToken::Other(c)));
        }
    })
}

/// The length of the literal `rest` starts with, quoted by `quote` with `\`
/// escapes: all of `rest` where it is not closed.
fn quoted_literal_len(rest: &str, quote: char) -> usize {
    let mut escaped = false;
    for (index, c) in rest.char_indices().skip(1) {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            _ if c == quote => return index + c.len_utf8(),
            _ => {}
        }
    }
    rest.len()
}

/// The length of the raw string literal `rest` starts with, from its `"`:
/// `"delimiter(` to `)delimiter"`, all of `rest` where it is not closed.
fn raw_literal_len(rest: &str) -> usize {
    let Some(open) = rest.find('(') else {
        return rest.len();
    };
    let close = format!("){}\"", &rest[1..open]);
    rest[open..]
        .find(&close)
        .map_or(rest.len(), |found| open + found + close.len())
}

/// The words a name may follow in a type's spelling, so a `::` after which
/// qualifies that name from the global namespace: `const ::ns::A`,
/// `struct ::ns::A`, `operator ::ns::A`.
fn precedes_a_name(word: &str) -> bool {
    matches!(
        word,
        "const"
            | "volatile"
            | "__restrict"
            | "struct"
            | "class"
            | "union"
            | "enum"
            | "typename"
            | "operator"
    )
}

/// Why a `::` in a directive's spelling cannot be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlobalQualifierError {
    /// The spelling is `::` alone, the global namespace.
    GlobalNamespace,
    /// A `::` qualifying from the global namespace has no name after it.
    NoName,
}

/// How a directive's string reaches C++: as a name, or as a regular
/// expression bindgen matches names against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpellingKind {
    /// A C++ name or type, matched by autocxx or written into C++.
    Name,
    /// A regular expression, which only a leading `::` (after an optional
    /// `^`) qualifies: anywhere else `::` is part of the pattern.
    Pattern,
}

/// `spelling` without the `::`s which qualify a name from the global
/// namespace: for a [`SpellingKind::Name`] a leading one, one which starts a
/// template argument, after `<` or `,`, and one after a word a name may
/// follow, as in `const ::ns::A`; for a [`SpellingKind::Pattern`] a leading
/// one only.
///
/// Every name a directive holds is looked up from the global namespace, so
/// such a `::` changes nothing it names. The result is what the user would
/// have written without it: the space after a `<`, which only keeps `<::`
/// from reading as a digraph, goes with it, and two words it separated stay
/// apart. Everything else is kept as written, string and character literals
/// whole.
///
/// # Errors
///
/// Refuses `::` alone and a `::` of that kind with no name after it.
pub fn without_global_qualifiers(
    spelling: &str,
    kind: SpellingKind,
) -> Result<Cow<'_, str>, GlobalQualifierError> {
    if kind == SpellingKind::Pattern {
        return without_leading_qualifier(spelling);
    }
    let tokens: Vec<(usize, CppToken)> = cpp_tokens(spelling, Literals::Opaque).collect();
    if let [(_, CppToken::Punct("::"))] = tokens.as_slice() {
        return Err(GlobalQualifierError::GlobalNamespace);
    }
    let mut out = String::new();
    let mut copied = 0;
    for (index, &(at, token)) in tokens.iter().enumerate() {
        if token != CppToken::Punct("::") {
            continue;
        }
        let before = index.checked_sub(1).map(|before| tokens[before]);
        let from_global = match before.map(|(_, token)| token) {
            None | Some(CppToken::Punct("<" | ",")) => true,
            Some(CppToken::Word(word)) => precedes_a_name(word),
            Some(_) => false,
        };
        if !from_global {
            continue;
        }
        let Some(&(name_at, CppToken::Word(_))) = tokens.get(index + 1) else {
            return Err(GlobalQualifierError::NoName);
        };
        let kept_to = match before {
            None => 0,
            Some((before_at, CppToken::Punct("<"))) => before_at + 1,
            Some(_) => at,
        };
        out.push_str(&spelling[copied..kept_to]);
        if matches!(before, Some((_, CppToken::Word(_)))) && !out.ends_with(char::is_whitespace) {
            out.push(' ');
        }
        copied = name_at;
    }
    if copied == 0 {
        return Ok(Cow::Borrowed(spelling));
    }
    out.push_str(&spelling[copied..]);
    Ok(Cow::Owned(out))
}

/// A regular expression without a leading `::`, which may follow a `^`.
/// Whatever comes after it is the pattern's own: only nothing, or `.*` for
/// everything in the global namespace, is refused.
fn without_leading_qualifier(pattern: &str) -> Result<Cow<'_, str>, GlobalQualifierError> {
    let trimmed = pattern.trim_start();
    let (anchor, rest) = trimmed
        .strip_prefix('^')
        .map_or(("", trimmed), |rest| ("^", rest.trim_start()));
    let Some(after) = rest.strip_prefix("::") else {
        return Ok(Cow::Borrowed(pattern));
    };
    let after = after.trim_start();
    match after.trim_end() {
        "" => Err(GlobalQualifierError::GlobalNamespace),
        ".*" => Err(GlobalQualifierError::NoName),
        _ if after.starts_with(':') => Err(GlobalQualifierError::NoName),
        _ => Ok(Cow::Owned(format!("{anchor}{after}"))),
    }
}

/// A C++ name, type or pattern as a directive gives it: as written, for
/// what autocxx says about the directive, and without the `::`s which
/// qualify from the global namespace, for matching what C++ declares. See
/// [`without_global_qualifiers`].
///
/// Hashed as written, which is the block as the user wrote it: see
/// `ConfigHash`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectiveSpelling {
    written: String,
    cpp: String,
}

impl DirectiveSpelling {
    /// # Errors
    ///
    /// Returns the message refusing a spelling [`without_global_qualifiers`]
    /// refuses.
    pub fn new(written: String) -> Result<Self, String> {
        Self::of_kind(written, SpellingKind::Name)
    }

    /// A regular expression a directive gives, which bindgen matches names
    /// against.
    ///
    /// # Errors
    ///
    /// As [`Self::new`].
    pub fn pattern(written: String) -> Result<Self, String> {
        Self::of_kind(written, SpellingKind::Pattern)
    }

    fn of_kind(written: String, kind: SpellingKind) -> Result<Self, String> {
        let cpp = match without_global_qualifiers(&written, kind) {
            Ok(cpp) => cpp.into_owned(),
            Err(GlobalQualifierError::GlobalNamespace) => {
                return Err(format!(
                    "\"{written}\" is the global namespace, which no directive names: name a C++ item in it, or write generate_all!() for all of them"
                ))
            }
            Err(GlobalQualifierError::NoName) => {
                return Err(format!(
                    "\"{written}\" has a `::` with no name after it: a name qualified from the global namespace is written as \"::ns::Widget\""
                ))
            }
        };
        Ok(Self { written, cpp })
    }

    /// A name autocxx found itself, which holds no `::` from the global
    /// namespace, so is matched as written.
    #[must_use]
    pub fn discovered(cpp: String) -> Self {
        Self {
            written: cpp.clone(),
            cpp,
        }
    }

    /// The spelling a directive's string literal holds, refused where the
    /// literal is.
    pub(crate) fn parse(literal: &syn::LitStr) -> syn::Result<Self> {
        Self::parse_as(literal, SpellingKind::Name)
    }

    /// The spelling of `kind` a directive's string literal holds, refused
    /// where the literal is.
    pub(crate) fn parse_as(literal: &syn::LitStr, kind: SpellingKind) -> syn::Result<Self> {
        Self::of_kind(literal.value(), kind)
            .map_err(|message| syn::Error::new(literal.span(), message))
    }

    /// As the directive writes it.
    #[must_use]
    pub fn written(&self) -> &str {
        &self.written
    }

    /// As autocxx matches it against C++.
    #[must_use]
    pub fn cpp(&self) -> &str {
        &self.cpp
    }
}

impl Hash for DirectiveSpelling {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.written.hash(state);
    }
}

impl Display for DirectiveSpelling {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.written)
    }
}

/// Whether `name` is a `::`-separated run of plain Rust/C++ identifiers, and
/// so means only itself when `bindgen` reads it as a regex.
///
/// Directives which have to recognize the same type again later - to know not
/// to synthesize constructors for something which is really an enum, or which
/// bindgen definition to put a `derive!`'s traits on - match the name
/// literally. Rather than let the two readings drift apart silently, they
/// insist on a name that means the same thing either way.
pub fn is_plain_qualified_name(name: &str) -> bool {
    !name.is_empty()
        && name.split("::").all(|segment| {
            let mut chars = segment.chars();
            matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strip(spelling: &str) -> Result<String, GlobalQualifierError> {
        without_global_qualifiers(spelling, SpellingKind::Name).map(Cow::into_owned)
    }

    #[test]
    fn test_leading_global_qualifier() {
        assert_eq!(strip("").as_deref(), Ok(""));
        assert_eq!(strip("ns::A").as_deref(), Ok("ns::A"));
        assert!(matches!(
            without_global_qualifiers("ns::A", SpellingKind::Name),
            Ok(Cow::Borrowed("ns::A"))
        ));
        assert_eq!(strip("::A").as_deref(), Ok("A"));
        assert_eq!(
            strip("::ns::Outer::Inner").as_deref(),
            Ok("ns::Outer::Inner")
        );
        assert_eq!(strip(":: a").as_deref(), Ok("a"));
        assert_eq!(strip("  ::\ta").as_deref(), Ok("a"));
        assert_eq!(strip(" a ").as_deref(), Ok(" a "));
        assert_eq!(strip("ns::*").as_deref(), Ok("ns::*"));
        assert_eq!(strip("::ns::*").as_deref(), Ok("ns::*"));
        assert_eq!(strip("*").as_deref(), Ok("*"));
    }

    #[test]
    fn test_global_namespace_and_no_name() {
        assert_eq!(strip("::"), Err(GlobalQualifierError::GlobalNamespace));
        assert_eq!(strip(" :: "), Err(GlobalQualifierError::GlobalNamespace));
        assert_eq!(strip(":::a"), Err(GlobalQualifierError::NoName));
        assert_eq!(strip("::::a"), Err(GlobalQualifierError::NoName));
        assert_eq!(strip("::*"), Err(GlobalQualifierError::NoName));
        assert_eq!(strip("std::vector<::>"), Err(GlobalQualifierError::NoName));
    }

    #[test]
    fn test_global_qualifiers_in_template_arguments() {
        assert_eq!(
            strip("::std::vector<::ns::A>").as_deref(),
            Ok("std::vector<ns::A>")
        );
        assert_eq!(
            strip("std::map< ::a::K, ::b::V>").as_deref(),
            Ok("std::map<a::K, b::V>")
        );
        assert_eq!(strip("A<B<::c::D>>").as_deref(), Ok("A<B<c::D>>"));
        assert_eq!(
            strip("A<const ::b::C&, ::d::E*>").as_deref(),
            Ok("A<const b::C&, d::E*>")
        );
        assert_eq!(strip("const ::ns::A *").as_deref(), Ok("const ns::A *"));
        assert_eq!(
            strip("Outer<int>::Inner").as_deref(),
            Ok("Outer<int>::Inner")
        );
        assert_eq!(
            strip("::ns::A::operator const ::ns::Unit &").as_deref(),
            Ok("ns::A::operator const ns::Unit &")
        );
        assert_eq!(
            strip("ns::A::operator ::ns::Unit").as_deref(),
            Ok("ns::A::operator ns::Unit")
        );
    }

    #[test]
    fn test_global_qualifiers_leave_patterns_alone() {
        assert_eq!(strip(".*::Foo").as_deref(), Ok(".*::Foo"));
        assert_eq!(strip("ns::.*").as_deref(), Ok("ns::.*"));
        assert_eq!(strip("(a|b)::C").as_deref(), Ok("(a|b)::C"));
        assert_eq!(strip("::ns::Foo.*").as_deref(), Ok("ns::Foo.*"));
    }

    #[test]
    fn test_dropped_qualifier_keeps_tokens_apart() {
        assert_eq!(
            strip("Box<const::ns::W>").as_deref(),
            Ok("Box<const ns::W>")
        );
        assert_eq!(
            strip("A::operator::ns::W").as_deref(),
            Ok("A::operator ns::W")
        );
        assert_eq!(strip("struct  ::ns::W").as_deref(), Ok("struct  ns::W"));
        assert_eq!(strip("Box<A,::W>").as_deref(), Ok("Box<A,W>"));
        assert_eq!(strip("Box< ::W >").as_deref(), Ok("Box<W >"));
        assert_eq!(strip("Box<\t::W>").as_deref(), Ok("Box<W>"));
    }

    #[test]
    fn test_literals_are_left_as_written() {
        for spelling in [
            r#"Box<sizeof("const::W")>"#,
            r#"Box<sizeof("<::W")>"#,
            r#"Box<sizeof("a\"<::W")>"#,
            r#"Box<sizeof(R"x(")<::W)x")>"#,
            r#"Box<sizeof(u8R"(<::W)")>"#,
            "Box<':'>",
            r"Box<'\''>",
            "Box<1'000>",
        ] {
            assert_eq!(strip(spelling).as_deref(), Ok(spelling));
        }
        assert_eq!(
            strip(r#"::Box<sizeof("::W"), ::W>"#).as_deref(),
            Ok(r#"Box<sizeof("::W"), W>"#)
        );
        assert_eq!(strip("Box<1'0, ::W>").as_deref(), Ok("Box<1'0, W>"));
    }

    #[test]
    fn test_digits_precede_no_name() {
        assert_eq!(strip("A<0::b>").as_deref(), Ok("A<0::b>"));
        assert_eq!(strip("int ::x").as_deref(), Ok("int ::x"));
    }

    #[test]
    fn test_patterns_lose_a_leading_qualifier_only() {
        let pattern = |spelling| {
            without_global_qualifiers(spelling, SpellingKind::Pattern).map(Cow::into_owned)
        };
        assert_eq!(pattern(".*0::Foo").as_deref(), Ok(".*0::Foo"));
        assert_eq!(pattern("(a|b)::C").as_deref(), Ok("(a|b)::C"));
        assert_eq!(pattern("ns::Box<::W>").as_deref(), Ok("ns::Box<::W>"));
        assert_eq!(pattern("const ::A").as_deref(), Ok("const ::A"));
        assert_eq!(pattern("::ns::.*").as_deref(), Ok("ns::.*"));
        assert_eq!(pattern(":: ns::A").as_deref(), Ok("ns::A"));
        assert_eq!(pattern("^::ns::A").as_deref(), Ok("^ns::A"));
        assert_eq!(pattern("^ns::A").as_deref(), Ok("^ns::A"));
        assert_eq!(pattern("::"), Err(GlobalQualifierError::GlobalNamespace));
        assert_eq!(pattern("^::"), Err(GlobalQualifierError::GlobalNamespace));
        assert_eq!(pattern("::.*"), Err(GlobalQualifierError::NoName));
        assert_eq!(pattern("::(a|b)::T").as_deref(), Ok("(a|b)::T"));
        assert_eq!(pattern("^::[ab]::T").as_deref(), Ok("^[ab]::T"));
        assert_eq!(pattern(":: .*::T").as_deref(), Ok(".*::T"));
        assert_eq!(pattern("^:: "), Err(GlobalQualifierError::GlobalNamespace));
        assert_eq!(pattern("^::.*"), Err(GlobalQualifierError::NoName));
    }

    #[test]
    fn test_global_qualifiers_kept_in_function_parameters() {
        assert_eq!(
            strip("::std::function<void(::ns::A)>").as_deref(),
            Ok("std::function<void(::ns::A)>")
        );
    }

    #[test]
    fn test_directive_spelling_keeps_what_was_written() {
        let spelling = DirectiveSpelling::new("::ns::A".to_string()).expect("a name");
        assert_eq!(spelling.written(), "::ns::A");
        assert_eq!(spelling.cpp(), "ns::A");
        assert_eq!(spelling.to_string(), "::ns::A");
        let message = DirectiveSpelling::new("::".to_string()).expect_err("no name");
        assert!(
            message.starts_with("\"::\" is the global namespace"),
            "{message}"
        );
        let message = DirectiveSpelling::new(":::a".to_string()).expect_err("no name");
        assert!(
            message.starts_with("\":::a\" has a `::` with no name"),
            "{message}"
        );
    }

    #[test]
    fn test_tokens_and_offsets() {
        let tokens: Vec<_> = cpp_tokens(" a::b<c> *", Literals::Opaque).collect();
        assert_eq!(
            tokens,
            [
                (1, CppToken::Word("a")),
                (2, CppToken::Punct("::")),
                (4, CppToken::Word("b")),
                (5, CppToken::Punct("<")),
                (6, CppToken::Word("c")),
                (7, CppToken::Punct(">")),
                (9, CppToken::Punct("*")),
            ]
        );
        assert_eq!(
            cpp_tokens("a.b", Literals::Opaque)
                .map(|(_, token)| token)
                .collect::<Vec<_>>(),
            [
                CppToken::Word("a"),
                CppToken::Other('.'),
                CppToken::Word("b")
            ]
        );
    }

    #[test]
    fn test_literal_tokens() {
        let tokens = |spelling, literals| {
            cpp_tokens(spelling, literals)
                .map(|(_, token)| token)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            tokens(r#"f("a::b", 'c', 1'0)"#, Literals::Opaque),
            [
                CppToken::Word("f"),
                CppToken::Punct("("),
                CppToken::Literal(r#""a::b""#),
                CppToken::Punct(","),
                CppToken::Literal("'c'"),
                CppToken::Punct(","),
                CppToken::Word("1'0"),
                CppToken::Punct(")"),
            ]
        );
        assert_eq!(
            tokens(r#"R"d()")d""#, Literals::Opaque),
            [CppToken::Word("R"), CppToken::Literal(r#""d()")d""#)]
        );
        assert_eq!(
            tokens("'c' 1'0", Literals::Tokenized),
            [
                CppToken::Other('\''),
                CppToken::Word("c"),
                CppToken::Other('\''),
                CppToken::Word("1"),
                CppToken::Other('\''),
                CppToken::Word("0"),
            ]
        );
    }

    #[test]
    fn test_plain_qualified_names() {
        assert!(is_plain_qualified_name("Flags"));
        assert!(is_plain_qualified_name("_Flags2"));
        assert!(is_plain_qualified_name("ns::Flags"));
        assert!(is_plain_qualified_name("Holder_Inner"));
        assert!(!is_plain_qualified_name(""));
        assert!(!is_plain_qualified_name("Flags.*"));
        assert!(!is_plain_qualified_name(".*"));
        assert!(!is_plain_qualified_name("ns::"));
        assert!(!is_plain_qualified_name("2Flags"));
    }
}
