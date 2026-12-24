// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! A [`CppType`] read from the text clang or bindgen printed for it.
//!
//! [`CppType::parse_clang`] reads the grammar those printers write: names
//! with `::` and template arguments, qualifiers, pointers, references,
//! member pointers, arrays and function types with what follows their
//! parameters, and clang's spellings of types no C++ can name. It is lenient
//! about spaces; which printer wrote a text is decided by the [`Style`] that
//! writes it back.
//!
//! What the text does not establish stays so: its scopes are
//! [`ScopeKind::Unestablished`], an argument which is a bare name or an
//! integer without its type is [`TemplateArg::Unestablished`].
//!
//! [`CppType::parse_as_written`] reads a type as written, with clang's answer
//! for its outermost function's computed `noexcept`.
//!
//! [`observe`] checks a text where it reaches the engine: where
//! [`AUTOCXX_CLANG_TYPE_TEXTS`] names a file, it appends the text with the
//! style which writes its structure back, or why none does.

use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use super::analysis::cv_type::Cv;
use super::calling_convention::CallingConvention;
use super::cpp_name::{ClangSpelling, CppName, NamePosition, ScopeKind, ANONYMOUS_NAMESPACE};
use super::cpp_type::{
    read_character_literal, Builtin, CppType, ExceptionSpec, Extension, FunctionType,
    GeneratedStyle, NamedType, Style, TemplateArg, Unestablished, Unnameable, UnnameableReason,
    OPERATORS,
};
use super::parse::{marker_argument_type, CppRefQualifier};
use crate::vendored_bindgen::callbacks::CppTypeFacts;

/// Names a file to append each C++ type text clang printed to, where it
/// reaches the engine, with its verdict: see [`observe`].
pub const AUTOCXX_CLANG_TYPE_TEXTS: &str = "AUTOCXX_CLANG_TYPE_TEXTS";

/// Why a text is not read as a type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unparsed {
    /// The byte offset reading stopped at.
    pub at: usize,
    pub reason: &'static str,
}

impl std::fmt::Display for Unparsed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} at byte {}", self.reason, self.at)
    }
}

/// What one token is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Word,
    Number,
    Character,
    Punct,
    /// `(anonymous namespace)`.
    AnonymousNamespace,
    Unnameable(UnnameableReason),
    /// `__attribute__((...))`.
    Attribute,
}

#[derive(Clone, Copy, Debug)]
struct Token<'a> {
    kind: Kind,
    text: &'a str,
    start: usize,
}

const PUNCTUATION: &[&str] = &[
    "::", "...", "&&", "<", ">", ",", "(", ")", "[", "]", "*", "&",
];

/// The texts clang prints in parentheses for a type it has no name for.
const UNNAMED_OPENINGS: &[(&str, UnnameableReason)] = &[
    ("(lambda at ", UnnameableReason::Lambda),
    ("(unnamed ", UnnameableReason::Unnamed),
    ("(anonymous struct", UnnameableReason::Unnamed),
    ("(anonymous union", UnnameableReason::Unnamed),
    ("(anonymous class", UnnameableReason::Unnamed),
    ("(anonymous enum", UnnameableReason::Unnamed),
    ("(anonymous at ", UnnameableReason::Unnamed),
];

/// The prefixes of character literals of types other than `char`.
const CHARACTER_PREFIXES: [&str; 4] = ["u8", "L", "u", "U"];

/// How deep types, template arguments and declarators nest in a text read.
const MAX_DEPTH: usize = 128;

const TOO_DEEP: &str = "nesting deeper than the reader takes";

/// Why a vector type is not read: the model has no place for one.
const VECTOR: &str = "a vector type";

/// The byte length of the character literal `text` starts with, from its
/// opening quote to its closing one.
fn quoted(text: &str) -> Option<usize> {
    let mut chars = text.char_indices().skip(1);
    while let Some((at, c)) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            '\'' => return Some(at + 1),
            _ => {}
        }
    }
    None
}

/// The byte length of the text from `text`'s start to its parenthesis
/// balancing the first one, inclusive.
fn balanced(text: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (at, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(at + 1);
                }
            }
            _ => {}
        }
    }
    None
}

const fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '$'
}

/// The C++ tokens `operator` is spelled with, between which whitespace may
/// go: `new`, `[` and `]` for `new[]`, `(` and `)` for `()`.
fn operator_parts(operator: &str) -> impl Iterator<Item = &str> {
    let mut rest = operator;
    std::iter::from_fn(move || {
        let first = rest.chars().next()?;
        let len = if is_word_char(first) {
            rest.find(|c: char| !is_word_char(c)).unwrap_or(rest.len())
        } else if matches!(first, '(' | ')' | '[' | ']') {
            1
        } else {
            rest.find(|c: char| is_word_char(c) || matches!(c, '(' | ')' | '[' | ']'))
                .unwrap_or(rest.len())
        };
        let (part, after) = rest.split_at(len);
        rest = after;
        Some(part)
    })
}

fn tokenize(text: &str) -> Result<Vec<Token<'_>>, Unparsed> {
    let mut tokens = Vec::new();
    let mut at = 0;
    while at < text.len() {
        let rest = &text[at..];
        let Some(c) = rest.chars().next() else {
            break;
        };
        if c.is_whitespace() {
            at += c.len_utf8();
            continue;
        }
        let (kind, len) = token_at(rest).ok_or(Unparsed {
            at,
            reason: "an unknown character",
        })?;
        tokens.push(Token {
            kind,
            text: &rest[..len],
            start: at,
        });
        at += len;
    }
    Ok(tokens)
}

/// The kind and byte length of the token `rest` starts with.
fn token_at(rest: &str) -> Option<(Kind, usize)> {
    if rest.starts_with(ANONYMOUS_NAMESPACE) {
        return Some((Kind::AnonymousNamespace, ANONYMOUS_NAMESPACE.len()));
    }
    if let Some((_, reason)) = UNNAMED_OPENINGS
        .iter()
        .find(|(opening, _)| rest.starts_with(opening))
    {
        return Some((Kind::Unnameable(*reason), balanced(rest)?));
    }
    if let Some(parameter) = rest.strip_prefix("type-parameter-") {
        let digits = parameter
            .find(|c: char| !(c.is_ascii_digit() || c == '-'))
            .unwrap_or(parameter.len());
        return Some((
            Kind::Unnameable(UnnameableReason::TemplateParameter),
            "type-parameter-".len() + digits,
        ));
    }
    for (keyword, kind) in [
        ("decltype", Kind::Unnameable(UnnameableReason::Decltype)),
        ("__attribute__", Kind::Attribute),
    ] {
        if let Some(after) = rest.strip_prefix(keyword) {
            if after.starts_with('(') {
                return Some((kind, keyword.len() + balanced(after)?));
            }
        }
    }
    if let Some(prefix) = std::iter::once("")
        .chain(CHARACTER_PREFIXES)
        .find(|prefix| {
            rest.strip_prefix(prefix)
                .is_some_and(|after| after.starts_with('\''))
        })
    {
        return Some((
            Kind::Character,
            prefix.len() + quoted(&rest[prefix.len()..])?,
        ));
    }
    let first = rest.chars().next()?;
    if first.is_ascii_digit() {
        let len = rest.find(|c: char| !is_word_char(c)).unwrap_or(rest.len());
        return Some((Kind::Number, len));
    }
    if is_word_char(first) {
        let len = rest.find(|c: char| !is_word_char(c)).unwrap_or(rest.len());
        return Some((Kind::Word, len));
    }
    if let Some(punct) = PUNCTUATION.iter().find(|punct| rest.starts_with(**punct)) {
        return Some((Kind::Punct, punct.len()));
    }
    first
        .is_ascii_punctuation()
        .then_some((Kind::Punct, first.len_utf8()))
}

/// The type clang spells `text`, which has no name for `reason`.
fn unnameable(reason: UnnameableReason, text: &str) -> CppType {
    CppType::Unnameable(Unnameable {
        cv: Cv::default(),
        reason,
        spelling: ClangSpelling::part_of_checked(text.to_string()),
    })
}

/// What one level of an abstract declarator makes of the type it wraps.
enum Operation {
    Pointer(Cv),
    LvalueReference,
    RvalueReference,
    MemberPointer(NamedType, Cv),
    Array(Option<u64>),
    Function(FunctionSuffix),
}

/// What a function declarator says beyond its return type.
struct FunctionSuffix {
    params: Vec<CppType>,
    variadic: bool,
    object_cv: Cv,
    ref_qualifier: CppRefQualifier,
    exception: ExceptionSpec,
    calling_convention: CallingConvention,
}

/// One segment of a name: `vector<int>` in `std::vector<int>::iterator`.
struct Segment {
    name: String,
    args: Option<Vec<TemplateArg>>,
}

struct Parser<'a> {
    text: &'a str,
    tokens: Vec<Token<'a>>,
    at: usize,
    depth: usize,
    /// Where reading went deeper than [`MAX_DEPTH`], which fails the text
    /// whatever else read it.
    too_deep: Option<usize>,
    /// The token opening the outermost function's computed `noexcept`
    /// operand, with clang's answer for it.
    computed_noexcept: Option<(usize, ExceptionSpec)>,
}

/// How a type as written is read: the outermost function's
/// `noexcept(expr)` other than `noexcept(true)` or `noexcept(false)` is
/// clang's evaluated answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AsWritten {
    /// clang's answer for the outermost function's `noexcept(expr)`; `None`
    /// where clang gave none, which leaves it unread, as is any other.
    pub computed_noexcept: Option<ExceptionSpec>,
}

const CLASS_KEYS: &[&str] = &["struct", "class", "union", "enum"];

/// Whether `word` is one of those fundamental types are spelled with.
fn is_builtin_word(word: &str) -> bool {
    Builtin::ALL
        .iter()
        .any(|builtin| builtin.spelling().split(' ').any(|part| part == word))
}

/// clang's nullability annotations of a pointer.
const NULLABILITY: [&str; 4] = [
    "_Nonnull",
    "_Nullable",
    "_Nullable_result",
    "_Null_unspecified",
];

/// Words which are no name.
const RESERVED_WORDS: &[&str] = &[
    "const",
    "volatile",
    "__restrict",
    "restrict",
    "_Complex",
    "_Atomic",
    "typename",
    "template",
    "auto",
    "noexcept",
    "throw",
    "operator",
];

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<Token<'a>> {
        self.tokens.get(self.at).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<Token<'a>> {
        self.tokens.get(self.at + offset).copied()
    }

    fn is_kind(&self, offset: usize, kind: Kind) -> bool {
        self.peek_at(offset).is_some_and(|token| token.kind == kind)
    }

    fn is(&self, offset: usize, kind: Kind, text: &str) -> bool {
        self.peek_at(offset)
            .is_some_and(|token| token.kind == kind && token.text == text)
    }

    fn is_punct(&self, text: &str) -> bool {
        self.is(0, Kind::Punct, text)
    }

    fn is_word(&self, text: &str) -> bool {
        self.is(0, Kind::Word, text)
    }

    fn offset(&self) -> usize {
        self.peek().map_or(self.text.len(), |token| token.start)
    }

    fn fail<T>(&self, reason: &'static str) -> Result<T, Unparsed> {
        Err(Unparsed {
            at: self.offset(),
            reason,
        })
    }

    fn expect_punct(&mut self, text: &'static str) -> Result<(), Unparsed> {
        if self.is_punct(text) {
            self.at += 1;
            Ok(())
        } else {
            self.fail(text)
        }
    }

    fn eat_punct(&mut self, text: &str) -> bool {
        let found = self.is_punct(text);
        if found {
            self.at += 1;
        }
        found
    }

    fn eat_word(&mut self, text: &str) -> bool {
        let found = self.is_word(text);
        if found {
            self.at += 1;
        }
        found
    }

    /// The qualifiers, in any order, added to `cv`. A nullability
    /// annotation is passed over: it names the same type.
    fn cv(&mut self, mut cv: Cv) -> Result<Cv, Unparsed> {
        loop {
            if self.eat_word("const") {
                cv.is_const = true;
            } else if self.eat_word("volatile") {
                cv.is_volatile = true;
            } else if self.eat_word("__restrict") {
                cv.is_restrict = true;
            } else if let Some(space) = self.address_space() {
                cv.address_space = Some(space);
                self.at += 1;
            } else if NULLABILITY.iter().any(|word| self.is_word(word)) {
                self.at += 1;
            } else {
                return Ok(cv);
            }
        }
    }

    /// The address space the attribute here names.
    fn address_space(&self) -> Option<u32> {
        let token = self.peek().filter(|token| token.kind == Kind::Attribute)?;
        token
            .text
            .strip_prefix("__attribute__((address_space(")?
            .strip_suffix(")))")
            .filter(|digits| digits.bytes().all(|b| b.is_ascii_digit()))?
            .parse()
            .ok()
    }

    /// What `read` reads, one level deeper.
    fn nested<T>(
        &mut self,
        read: impl FnOnce(&mut Self) -> Result<T, Unparsed>,
    ) -> Result<T, Unparsed> {
        if self.depth == MAX_DEPTH {
            let at = self.offset();
            self.too_deep.get_or_insert(at);
            return self.fail(TOO_DEEP);
        }
        self.depth += 1;
        let read = read(self);
        self.depth -= 1;
        read
    }

    fn ty(&mut self) -> Result<CppType, Unparsed> {
        let base = self.base()?;
        let operations = self.declarator()?;
        if self.at_vector() {
            return self.fail(VECTOR);
        }
        Ok(operations.into_iter().fold(base, apply))
    }

    /// Whether a vector type's attribute or keyword is here: clang writes
    /// `__attribute__((__vector_size__(4 * sizeof(float)))) float`,
    /// `__attribute__((neon_vector_type(4))) float`, `__vector float`, and
    /// `float *const __attribute__((ext_vector_type(4)))` for a pointer to
    /// one.
    fn at_vector(&self) -> bool {
        self.is_word("__vector")
            || self
                .peek()
                .is_some_and(|token| token.kind == Kind::Attribute && token.text.contains("vector"))
    }

    /// The type an abstract declarator wraps, with its qualifiers.
    fn base(&mut self) -> Result<CppType, Unparsed> {
        let cv = self.cv(Cv::default())?;
        let mut class_key = None;
        if let Some(token) = self.peek() {
            if token.kind == Kind::Word {
                if let Some(key) = CLASS_KEYS.iter().find(|key| **key == token.text) {
                    class_key = Some(*key);
                    self.at += 1;
                }
            }
        }
        if self.at_vector() {
            return self.fail(VECTOR);
        }
        let complex = class_key.is_none() && self.eat_word("_Complex");
        let mut words = Vec::new();
        while let Some(token) = self.peek() {
            if class_key.is_some() || token.kind != Kind::Word {
                break;
            }
            if !is_builtin_word(token.text) {
                break;
            }
            words.push(token.text);
            self.at += 1;
        }
        let ty = if words.is_empty() {
            match self.peek() {
                Some(Token {
                    kind: Kind::Word,
                    text: "_Atomic",
                    ..
                }) if class_key.is_none() && !complex => {
                    self.at += 1;
                    let of = self.nested(|parser| {
                        parser.expect_punct("(")?;
                        let of = parser.ty()?;
                        parser.expect_punct(")")?;
                        Ok(of)
                    })?;
                    CppType::Extension {
                        cv: Cv::default(),
                        kind: Extension::Atomic,
                        of: Box::new(of),
                    }
                }
                Some(Token {
                    kind: Kind::Unnameable(reason),
                    text,
                    ..
                }) if class_key.is_none() => {
                    self.at += 1;
                    unnameable(reason, text)
                }
                _ => {
                    if let Some((count, reason, text)) =
                        self.scoped_unnameable().filter(|_| class_key.is_none())
                    {
                        self.at += count;
                        unnameable(reason, text)
                    } else {
                        let mut name = self.name()?;
                        name.class_key = class_key;
                        CppType::named(name)
                    }
                }
            }
        } else {
            let Some(builtin) = Builtin::from_spelling(&words.join(" ")) else {
                return self.fail("a fundamental type clang spells otherwise");
            };
            CppType::builtin(builtin)
        };
        let ty = match (complex, ty) {
            (false, ty) => ty,
            (true, of @ CppType::Builtin { .. }) => CppType::Extension {
                cv: Cv::default(),
                kind: Extension::Complex,
                of: Box::new(of),
            },
            (true, _) => return self.fail("a complex type of no fundamental type"),
        };
        let cv = self.cv(cv)?;
        Ok(ty.qualified(cv))
    }

    /// The type clang names by its scopes and its own spelling of a type
    /// with no name, `ns::(unnamed enum at a.h:1:2)`: the tokens it takes,
    /// why it has no name and its text.
    fn scoped_unnameable(&self) -> Option<(usize, UnnameableReason, &'a str)> {
        let first = usize::from(self.is_punct("::"));
        let start = self.peek_at(first)?.start;
        let mut at = first;
        loop {
            let scope = self.peek_at(at)?;
            if !matches!(scope.kind, Kind::Word | Kind::AnonymousNamespace)
                || !self.is(at + 1, Kind::Punct, "::")
            {
                return None;
            }
            let next = self.peek_at(at + 2)?;
            if let Kind::Unnameable(reason) = next.kind {
                let end = next.start + next.text.len();
                return Some((at + 3, reason, &self.text[start..end]));
            }
            at += 2;
        }
    }

    /// A name, from its first segment to the last which is not followed by
    /// `::*`.
    fn name(&mut self) -> Result<NamedType, Unparsed> {
        self.eat_punct("::");
        let mut segments = Vec::new();
        loop {
            let name = match self.peek() {
                Some(Token {
                    kind: Kind::Word,
                    text: "operator",
                    ..
                }) => {
                    let Some((count, operator)) = self.operator_tokens() else {
                        return self.fail("a name");
                    };
                    self.at += count;
                    if operator.starts_with(|c: char| c.is_ascii_alphabetic()) {
                        format!("operator {operator}")
                    } else {
                        format!("operator{operator}")
                    }
                }
                Some(Token {
                    kind: Kind::Word,
                    text,
                    ..
                }) if !RESERVED_WORDS.contains(&text) && !CLASS_KEYS.contains(&text) => {
                    text.to_string()
                }
                Some(Token {
                    kind: Kind::AnonymousNamespace,
                    text,
                    ..
                }) => text.to_string(),
                _ => return self.fail("a name"),
            };
            self.at += 1;
            let args = if self.is_punct("<") {
                Some(self.arguments()?)
            } else {
                None
            };
            segments.push(Segment { name, args });
            let continues = self.is_punct("::")
                && self.peek_at(1).is_some_and(|token| {
                    matches!(token.kind, Kind::Word | Kind::AnonymousNamespace)
                });
            if !continues {
                break;
            }
            self.at += 1;
        }
        named_type(segments).map_or_else(|| self.fail("a name"), Ok)
    }

    /// The operator an operator function's name names, after the
    /// `operator` here, with the number of tokens it takes: the longest
    /// after which a template argument can go on, so that `operator>>`
    /// ending `T<&C::operator>>` is `operator>`.
    fn operator_tokens(&self) -> Option<(usize, &'static str)> {
        let first = self.peek_at(1)?;
        let rest = &self.text[first.start..];
        OPERATORS.into_iter().find_map(|operator| {
            let after = operator_parts(operator)
                .try_fold(rest, |rest, part| rest.trim_start().strip_prefix(part))?;
            if operator.ends_with(is_word_char) && after.starts_with(is_word_char) {
                return None;
            }
            let end = first.start + (rest.len() - after.len());
            let mut count = 0;
            while let Some(token) = self.peek_at(1 + count) {
                if token.start >= end {
                    break;
                }
                if token.start + token.text.len() > end {
                    return None;
                }
                count += 1;
            }
            let next = self.peek_at(1 + count)?;
            (next.kind == Kind::Punct && matches!(next.text, "," | ">" | "<" | "(" | ")"))
                .then_some((count, operator))
        })
    }

    fn arguments(&mut self) -> Result<Vec<TemplateArg>, Unparsed> {
        self.nested(|parser| {
            parser.expect_punct("<")?;
            let mut args = Vec::new();
            if parser.eat_punct(">") {
                return Ok(args);
            }
            loop {
                args.push(parser.argument()?);
                if parser.eat_punct(">") {
                    return Ok(args);
                }
                parser.expect_punct(",")?;
            }
        })
    }

    /// One template argument: a value, an entity or a type, or else the
    /// text up to the next `,` or `>` which closes nothing it opened.
    fn argument(&mut self) -> Result<TemplateArg, Unparsed> {
        let start = self.at;
        if let Some(arg) = self.structured_argument() {
            if self.is_punct(",") || self.is_punct(">") {
                return Ok(arg);
            }
        }
        if self.too_deep.is_some() {
            return self.fail(TOO_DEEP);
        }
        self.at = start;
        self.opaque_argument()
    }

    fn structured_argument(&mut self) -> Option<TemplateArg> {
        let token = self.peek()?;
        match (token.kind, token.text) {
            (Kind::Word, "true" | "false") => {
                self.at += 1;
                Some(TemplateArg::Integral {
                    value: i128::from(token.text == "true"),
                    ty: CppType::builtin(Builtin::Bool),
                })
            }
            (Kind::Word, "nullptr") => {
                self.at += 1;
                Some(TemplateArg::NullPtr)
            }
            (Kind::Number, _) | (Kind::Punct, "-") => self.literal(),
            (Kind::Character, text) => {
                self.at += 1;
                let (prefix, literal) = text.split_at(text.find('\'')?);
                let code = read_character_literal(literal)?;
                if prefix.is_empty() {
                    return (code < 0x100)
                        .then_some(TemplateArg::Unestablished(Unestablished::Character(code)));
                }
                let builtin = Builtin::of_character_prefix(prefix)?;
                let value = i128::from(code);
                builtin.holds(value).then(|| TemplateArg::Integral {
                    value,
                    ty: CppType::builtin(builtin),
                })
            }
            // A value of a type with no name, cast by its spelling alone.
            (Kind::Unnameable(reason), text) if self.is_kind(1, Kind::Number) => {
                self.at += 1;
                let ty = unnameable(reason, text);
                let value = self.cast_operand(&ty)?;
                Some(TemplateArg::Integral { value, ty })
            }
            (Kind::Punct, "(") => {
                self.at += 1;
                let ty = self.ty().ok()?;
                if !self.eat_punct(")") {
                    return None;
                }
                let value = self.cast_operand(&ty)?;
                Some(TemplateArg::Integral { value, ty })
            }
            (Kind::Punct, "&") => {
                self.at += 1;
                let name = self.name().ok()?;
                let plain = name.member_of.is_none() && name.args.is_none();
                plain.then_some(TemplateArg::Declaration {
                    name: name.name,
                    address: true,
                })
            }
            _ => Some(match self.ty().ok()? {
                CppType::Named { cv, name } if cv == Cv::default() && name.class_key.is_none() => {
                    TemplateArg::Unestablished(Unestablished::Name(*name))
                }
                ty => TemplateArg::Type(ty),
            }),
        }
    }

    /// An integer literal: of the type its suffix gives, which must hold
    /// it, or of none without one.
    fn literal(&mut self) -> Option<TemplateArg> {
        let (value, builtin) = self.integer()?;
        builtin.map_or(
            Some(TemplateArg::Unestablished(Unestablished::Value(value))),
            |builtin| {
                builtin.holds(value).then(|| TemplateArg::Integral {
                    value,
                    ty: CppType::builtin(builtin),
                })
            },
        )
    }

    /// The value cast to `ty`, which it must hold: digits, or for `signed
    /// char` and `unsigned char` a character literal, as clang writes them.
    fn cast_operand(&mut self, ty: &CppType) -> Option<i128> {
        let builtin = match ty {
            CppType::Builtin { builtin, .. } => Some(*builtin),
            CppType::Named { .. } | CppType::Unnameable(_) => None,
            _ => return None,
        };
        let value = match (self.peek()?, builtin) {
            (
                Token {
                    kind: Kind::Character,
                    text,
                    ..
                },
                Some(builtin @ (Builtin::SignedChar | Builtin::UnsignedChar)),
            ) => {
                self.at += 1;
                let code = i128::from(read_character_literal(text)?);
                if builtin == Builtin::SignedChar && code > 0x7f {
                    code - 0x100
                } else {
                    code
                }
            }
            _ => match self.integer()? {
                (value, None) => value,
                (_, Some(_)) => return None,
            },
        };
        builtin
            .is_none_or(|builtin| builtin.holds(value))
            .then_some(value)
    }

    /// A decimal integer literal, `-` before it for a negative one, and the
    /// type its suffix gives: `None` for none.
    fn integer(&mut self) -> Option<(i128, Option<Builtin>)> {
        let negative = self.is_punct("-");
        let token = self.peek_at(usize::from(negative))?;
        if token.kind != Kind::Number {
            return None;
        }
        let digits = token.text.trim_end_matches(['u', 'U', 'l', 'L']);
        let suffix = &token.text[digits.len()..];
        let builtin = if suffix.is_empty() {
            None
        } else {
            Some(Builtin::of_literal_suffix(suffix)?)
        };
        if !digits.bytes().all(|b| b.is_ascii_digit())
            || (digits.len() > 1 && digits.starts_with('0'))
        {
            return None;
        }
        let magnitude: i128 = digits.parse().ok()?;
        self.at += 1 + usize::from(negative);
        Some((if negative { -magnitude } else { magnitude }, builtin))
    }

    fn opaque_argument(&mut self) -> Result<TemplateArg, Unparsed> {
        let start = self.offset();
        let mut depth = 0usize;
        while let Some(token) = self.peek() {
            if token.kind == Kind::Word && token.text == "operator" {
                if let Some((count, _)) = self.operator_tokens() {
                    self.at += 1 + count;
                    continue;
                }
            }
            if token.kind == Kind::Punct {
                match token.text {
                    "(" | "[" | "<" => depth += 1,
                    ")" | "]" | "," | ">" if depth == 0 => break,
                    ")" | "]" | ">" => depth -= 1,
                    _ => {}
                }
            }
            self.at += 1;
        }
        let end = self.offset();
        let text = self.text[start..end].trim();
        if text.is_empty() {
            return self.fail("a template argument");
        }
        Ok(TemplateArg::Opaque(ClangSpelling::part_of_checked(
            text.to_string(),
        )))
    }

    /// An abstract declarator: the operations it applies to the type before
    /// it, innermost first.
    fn declarator(&mut self) -> Result<Vec<Operation>, Unparsed> {
        self.nested(Self::declarator_here)
    }

    fn declarator_here(&mut self) -> Result<Vec<Operation>, Unparsed> {
        let mut operations = Vec::new();
        loop {
            if self.eat_punct("*") {
                operations.push(Operation::Pointer(self.cv(Cv::default())?));
            } else if self.eat_punct("&") {
                operations.push(Operation::LvalueReference);
            } else if self.eat_punct("&&") {
                operations.push(Operation::RvalueReference);
            } else if self.member_pointer_follows(0) {
                let class = self.name()?;
                self.expect_punct("::")?;
                self.expect_punct("*")?;
                operations.push(Operation::MemberPointer(class, self.cv(Cv::default())?));
            } else {
                break;
            }
        }
        let inner = if self.is_punct("(") && self.groups() {
            self.at += 1;
            let inner = self.declarator()?;
            self.expect_punct(")")?;
            inner
        } else {
            Vec::new()
        };
        let mut suffixes = Vec::new();
        loop {
            if self.eat_punct("[") {
                let size = match self.peek() {
                    Some(Token {
                        kind: Kind::Number,
                        text,
                        ..
                    }) => {
                        self.at += 1;
                        let Ok(size) = text.parse() else {
                            return self.fail("an array bound");
                        };
                        Some(size)
                    }
                    _ => None,
                };
                self.expect_punct("]")?;
                suffixes.push(Operation::Array(size));
            } else if self.is_punct("(") {
                suffixes.push(Operation::Function(self.function_suffix()?));
            } else {
                break;
            }
        }
        operations.extend(suffixes.into_iter().rev());
        operations.extend(inner);
        Ok(operations)
    }

    /// Whether the `(` here opens a nested declarator rather than a
    /// function's parameters.
    fn groups(&self) -> bool {
        self.peek_at(1).is_some_and(|token| {
            token.kind == Kind::Punct && matches!(token.text, "*" | "&" | "&&")
        }) || self.member_pointer_follows(1)
    }

    /// Whether a member pointer's `C::*` starts `offset` tokens on.
    fn member_pointer_follows(&self, offset: usize) -> bool {
        let mut at = offset;
        if self.is(at, Kind::Punct, "::") {
            at += 1;
        }
        loop {
            match self.peek_at(at) {
                Some(Token {
                    kind: Kind::Word | Kind::AnonymousNamespace,
                    ..
                }) => at += 1,
                _ => return false,
            }
            if self.is(at, Kind::Punct, "<") {
                let mut depth = 0usize;
                loop {
                    match self.peek_at(at) {
                        Some(token) if token.kind == Kind::Punct && token.text == "<" => {
                            depth += 1;
                        }
                        Some(token) if token.kind == Kind::Punct && token.text == ">" => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        Some(_) => {}
                        None => return false,
                    }
                    at += 1;
                }
                at += 1;
            }
            if !self.is(at, Kind::Punct, "::") {
                return false;
            }
            at += 1;
            if self.is(at, Kind::Punct, "*") {
                return true;
            }
        }
    }

    fn function_suffix(&mut self) -> Result<FunctionSuffix, Unparsed> {
        self.expect_punct("(")?;
        let mut params = Vec::new();
        let mut variadic = false;
        if !self.eat_punct(")") {
            loop {
                if self.eat_punct("...") {
                    variadic = true;
                    self.expect_punct(")")?;
                    break;
                }
                params.push(self.ty()?);
                if self.eat_punct(")") {
                    break;
                }
                self.expect_punct(",")?;
            }
        }
        let mut suffix = FunctionSuffix {
            params,
            variadic,
            object_cv: Cv::default(),
            ref_qualifier: CppRefQualifier::None,
            exception: ExceptionSpec::None,
            calling_convention: CallingConvention::Default,
        };
        loop {
            if let Some(Token {
                kind: Kind::Attribute,
                text,
                ..
            }) = self.peek()
            {
                let Some(convention) = CallingConvention::from_clang_attribute(text) else {
                    return self.fail("an attribute which is no calling convention");
                };
                suffix.calling_convention = convention;
                self.at += 1;
            } else if ["const", "volatile", "__restrict"]
                .into_iter()
                .any(|word| self.is_word(word))
            {
                suffix.object_cv = self.cv(suffix.object_cv)?;
            } else if self.eat_punct("&") {
                suffix.ref_qualifier = CppRefQualifier::LValue;
            } else if self.eat_punct("&&") {
                suffix.ref_qualifier = CppRefQualifier::RValue;
            } else if self.eat_word("noexcept") {
                suffix.exception = self.noexcept_operand()?;
            } else if self.eat_word("throw") {
                self.expect_punct("(")?;
                if !self.eat_punct(")") {
                    return self.fail("a dynamic exception specification");
                }
                suffix.exception = ExceptionSpec::ThrowNothing;
            } else {
                return Ok(suffix);
            }
        }
    }

    /// Past the `)` closing the parenthesis already entered.
    fn skip_to_closing_parenthesis(&mut self) {
        let mut depth = 0usize;
        while let Some(token) = self.peek() {
            self.at += 1;
            if token.kind != Kind::Punct {
                continue;
            }
            match token.text {
                "(" => depth += 1,
                ")" if depth == 0 => return,
                ")" => depth -= 1,
                _ => {}
            }
        }
    }

    fn noexcept_operand(&mut self) -> Result<ExceptionSpec, Unparsed> {
        let open = self.at;
        if !self.eat_punct("(") {
            return Ok(ExceptionSpec::Noexcept);
        }
        if let Some(spec) = literal_operand(&self.tokens, open) {
            self.at += 2;
            return Ok(spec);
        }
        match self.computed_noexcept {
            Some((at, spec)) if at == open => {
                self.skip_to_closing_parenthesis();
                Ok(spec)
            }
            _ => self.fail("a computed noexcept"),
        }
    }
}

fn is_punct(token: Option<&Token>, text: &str) -> bool {
    token.is_some_and(|token| token.kind == Kind::Punct && token.text == text)
}

/// The index of the `)` matching the `(` at `open`.
fn closing(tokens: &[Token], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (at, token) in tokens.iter().enumerate().skip(open) {
        if is_punct(Some(token), "(") {
            depth += 1;
        } else if is_punct(Some(token), ")") {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(at);
            }
        }
    }
    None
}

/// The index of the `)` closing the declarator group `(` opens at `open`: a
/// `*`, `&` or `&&` with no parenthesis outside template arguments.
fn declarator_group(tokens: &[Token], open: usize) -> Option<usize> {
    let mut angles = 0usize;
    let mut declares = false;
    for (at, token) in tokens.iter().enumerate().skip(open + 1) {
        if token.kind != Kind::Punct {
            continue;
        }
        match token.text {
            "<" => angles += 1,
            ">" => angles = angles.checked_sub(1)?,
            "*" | "&" | "&&" if angles == 0 => declares = true,
            "(" if angles == 0 => return None,
            ")" if angles == 0 => return declares.then_some(at),
            _ => {}
        }
    }
    None
}

/// The index of the `(` opening the `noexcept` operand of the outermost
/// function of `tokens`, a pointer, reference or member pointer to one: the
/// function the innermost declarator group outside template arguments
/// applies to.
fn outermost_noexcept_operand(tokens: &[Token]) -> Option<usize> {
    let mut angles = 0usize;
    let mut at = 0;
    let params = loop {
        let token = tokens.get(at)?;
        if token.kind == Kind::Punct {
            match token.text {
                "<" => angles += 1,
                ">" => angles = angles.checked_sub(1)?,
                "(" if angles == 0 => {
                    if let Some(close) = declarator_group(tokens, at) {
                        if is_punct(tokens.get(close + 1), "(") {
                            break close + 1;
                        }
                    }
                }
                _ => {}
            }
        }
        at += 1;
    };
    let mut at = closing(tokens, params)? + 1;
    loop {
        let token = tokens.get(at)?;
        match (token.kind, token.text) {
            (Kind::Attribute, _)
            | (Kind::Word, "const" | "volatile")
            | (Kind::Punct, "&" | "&&") => {
                at += 1;
            }
            (Kind::Word, "noexcept") => {
                return is_punct(tokens.get(at + 1), "(").then_some(at + 1);
            }
            _ => return None,
        }
    }
}

/// `noexcept(true)` or `noexcept(false)` for the operand `(` opens at `open`
/// where it is that literal alone.
fn literal_operand(tokens: &[Token], open: usize) -> Option<ExceptionSpec> {
    let spec = match tokens.get(open + 1) {
        Some(Token {
            kind: Kind::Word,
            text: "true",
            ..
        }) => ExceptionSpec::NoexceptTrue,
        Some(Token {
            kind: Kind::Word,
            text: "false",
            ..
        }) => ExceptionSpec::NoexceptFalse,
        _ => return None,
    };
    is_punct(tokens.get(open + 2), ")").then_some(spec)
}

/// The `noexcept(true)` or `noexcept(false)` the outermost function of
/// `text`, a function pointer, reference or member pointer type, is written
/// with, however much else of `text` can be read; `None` for any other.
pub fn written_noexcept_literal(text: &str) -> Option<ExceptionSpec> {
    let tokens = tokenize(text).ok()?;
    literal_operand(&tokens, outermost_noexcept_operand(&tokens)?)
}

/// The type a name of `segments` names: each segment with arguments is a
/// specialization, and what follows one is its member. `None` for no
/// segments.
fn named_type(segments: Vec<Segment>) -> Option<NamedType> {
    let mut outer: Option<NamedType> = None;
    let mut scopes = Vec::new();
    let count = segments.len();
    for (index, segment) in segments.into_iter().enumerate() {
        if segment.args.is_none() && index + 1 < count {
            let kind = if segment.name == ANONYMOUS_NAMESPACE {
                ScopeKind::AnonymousNamespace
            } else {
                ScopeKind::Unestablished
            };
            scopes.push((kind, segment.name));
            continue;
        }
        let name = CppName::in_scopes_of(std::mem::take(&mut scopes), &segment.name);
        outer = Some(NamedType {
            member_of: outer.map(Box::new),
            name,
            args: segment.args,
            class_key: None,
        });
    }
    outer
}

fn apply(ty: CppType, operation: Operation) -> CppType {
    match operation {
        Operation::Pointer(cv) => ty.pointer().qualified(cv),
        Operation::LvalueReference => ty.lvalue_reference(),
        Operation::RvalueReference => ty.rvalue_reference(),
        Operation::MemberPointer(class, cv) => CppType::MemberPointer {
            cv,
            class: Box::new(class),
            pointee: Box::new(ty),
        },
        Operation::Array(size) => CppType::Array {
            element: Box::new(ty),
            size,
        },
        Operation::Function(suffix) => CppType::Function(Box::new(FunctionType {
            ret: ty,
            params: suffix.params,
            variadic: suffix.variadic,
            object_cv: suffix.object_cv,
            ref_qualifier: suffix.ref_qualifier,
            exception: suffix.exception,
            calling_convention: suffix.calling_convention,
        })),
    }
}

impl CppType {
    /// The type clang or bindgen printed as `text`.
    ///
    /// # Errors
    ///
    /// [`Unparsed`] where `text` is not one type in the grammar the module
    /// documentation lists, or holds a form the model has no place for: a
    /// vector type, a computed `noexcept`, a dynamic exception
    /// specification naming types, an attribute which is no calling
    /// convention, a fundamental type spelled otherwise than clang does,
    /// nesting deeper than [`MAX_DEPTH`].
    pub fn parse_clang(text: &str) -> Result<Self, Unparsed> {
        Self::parse(text, None)
    }

    /// The type clang printed as `text` for a type as written, read as
    /// `reading` says.
    ///
    /// # Errors
    ///
    /// As [`Self::parse_clang`], but for what `reading` reads.
    pub fn parse_as_written(text: &str, reading: AsWritten) -> Result<Self, Unparsed> {
        Self::parse(text, Some(reading))
    }

    fn parse(text: &str, as_written: Option<AsWritten>) -> Result<Self, Unparsed> {
        let tokens = tokenize(text)?;
        let computed_noexcept = as_written
            .and_then(|reading| reading.computed_noexcept)
            .and_then(|spec| Some((outermost_noexcept_operand(&tokens)?, spec)));
        let mut parser = Parser {
            text,
            tokens,
            at: 0,
            depth: 0,
            too_deep: None,
            computed_noexcept,
        };
        let ty = parser.ty();
        if let Some(at) = parser.too_deep {
            return Err(Unparsed {
                at,
                reason: TOO_DEEP,
            });
        }
        let ty = ty?;
        if parser.peek().is_some() {
            return parser.fail("text after the type");
        }
        Ok(ty)
    }
}

/// A style a text may be in: one of text clang or bindgen printed, or one
/// of generated C++.
#[derive(Clone, Copy, Debug)]
enum Printer {
    Text(Style),
    Generated(GeneratedStyle),
}

impl Printer {
    /// The type written in this style, where it can be.
    fn write(self, ty: &CppType) -> Option<String> {
        match self {
            Self::Text(style) => Some(ty.render(style)),
            Self::Generated(style) => ty.try_render(style).ok(),
        }
    }
}

impl From<Style> for Printer {
    fn from(style: Style) -> Self {
        Self::Text(style)
    }
}

impl From<GeneratedStyle> for Printer {
    fn from(style: GeneratedStyle) -> Self {
        Self::Generated(style)
    }
}

/// The styles a text clang or bindgen printed may be in, by name.
const STYLES: [(&str, Printer); 4] = [
    ("clang", Printer::Text(Style::CLANG)),
    ("marker", Printer::Text(Style::MARKER)),
    ("global", Printer::Generated(GeneratedStyle::GLOBAL_CLANG)),
    (
        "generated",
        Printer::Generated(GeneratedStyle::generated(NamePosition::Type)),
    ),
];

/// `text` with a space between every two of its tokens which C++ cannot
/// read as one: all but two punctuators neither of which is a bracket.
#[cfg(test)]
pub fn spaced_between_tokens(text: &str) -> Option<String> {
    let tokens = tokenize(text).ok()?;
    let bracket = |token: &Token<'_>| matches!(token.text, "(" | ")" | "[" | "]");
    let mut spaced = String::new();
    let mut before: Option<&Token<'_>> = None;
    for token in &tokens {
        if let Some(before) = before {
            let merges = before.kind == Kind::Punct
                && token.kind == Kind::Punct
                && !bracket(before)
                && !bracket(token);
            if !merges {
                spaced.push(' ');
            }
        }
        spaced.push_str(token.text);
        before = Some(token);
    }
    Some(spaced)
}

/// How `text` reads: `ok <style>` where that style writes its structure
/// back, with `opaque` where part of it stays text, `differs` where none
/// does, or `unparsed` and why.
#[must_use]
pub fn verdict(text: &str) -> String {
    match CppType::parse_clang(text) {
        Ok(ty) => STYLES
            .iter()
            .find(|(_, printer)| printer.write(&ty).as_deref() == Some(text))
            .map_or_else(
                || format!("differs {}", ty.render(Style::CLANG)),
                |(name, _)| {
                    let opaque = if ty.holds_opaque_text() {
                        " opaque"
                    } else {
                        ""
                    };
                    format!("ok {name}{opaque}")
                },
            ),
        Err(unparsed) => format!("unparsed {unparsed}"),
    }
}

/// The [`verdict`] on `text`, a type as written, or where only `reading`
/// reads it, `ruled` and the type in clang's style.
fn verdict_as_written(text: &str, reading: AsWritten) -> String {
    match (
        CppType::parse_clang(text),
        CppType::parse_as_written(text, reading),
    ) {
        (Err(_), Ok(ty)) => format!("ruled {}", ty.render(Style::CLANG)),
        _ => verdict(text),
    }
}

/// [`observe`] for a type as written, read as `reading` says.
///
/// # Panics
///
/// As [`observe`].
#[track_caller]
pub fn observe_as_written(text: &str, reading: AsWritten) {
    if let Some(path) = std::env::var_os(AUTOCXX_CLANG_TYPE_TEXTS) {
        let site = std::panic::Location::caller();
        record(
            Path::new(&path),
            AUTOCXX_CLANG_TYPE_TEXTS,
            &site.to_string(),
            &verdict_as_written(text, reading),
            text,
        );
    }
}

/// Checks the C++ type `text` clang or bindgen printed where it reaches
/// the engine, where [`AUTOCXX_CLANG_TYPE_TEXTS`] names a file: one line,
/// the caller's source location, the [`verdict`] and the text, separated by
/// tabs, is appended to it. Nothing is done otherwise. The variable is read
/// once, at the first text.
///
/// # Panics
///
/// Panics if the file cannot be opened or written, as the other
/// diagnostic files the engine writes on request do.
#[track_caller]
pub fn observe(text: &str) {
    static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    let path = PATH.get_or_init(|| std::env::var_os(AUTOCXX_CLANG_TYPE_TEXTS).map(PathBuf::from));
    if let Some(path) = path {
        let site = std::panic::Location::caller();
        append(path, &site.to_string(), text);
    }
}

/// Checks the structure bindgen reports for a specialization marker's
/// argument, which `facts` builds, against `text`, the spelling the marker
/// carries, where [`AUTOCXX_CLANG_TYPE_TEXTS`] names a file: one line, the
/// caller's source location, the [`structure_verdict`] and the text, is
/// appended to it. Nothing is built, read or written otherwise.
///
/// # Panics
///
/// Panics if the file cannot be opened or written, as [`observe`] does.
#[track_caller]
pub fn observe_marker_argument(text: &str, facts: &mut dyn FnMut() -> Option<CppTypeFacts>) {
    if let Some(path) = std::env::var_os(AUTOCXX_CLANG_TYPE_TEXTS) {
        let site = std::panic::Location::caller();
        let ty = facts().map_or(Err("bindgen does not describe it"), |facts| {
            marker_argument_type(&facts)
        });
        record(
            Path::new(&path),
            AUTOCXX_CLANG_TYPE_TEXTS,
            &site.to_string(),
            &structure_verdict(text, ty),
            text,
        );
    }
}

/// `structure ok` where `ty` written in [`Style::MARKER`] is `text`,
/// `structure differs` with what it writes otherwise, or `structure
/// undescribed` and why there is no `ty`.
#[must_use]
pub fn structure_verdict(text: &str, ty: Result<CppType, &'static str>) -> String {
    match ty {
        Ok(ty) => {
            let rendered = ty.render(Style::MARKER);
            if rendered == text {
                "structure ok".to_string()
            } else {
                format!("structure differs {rendered}")
            }
        }
        Err(reason) => format!("structure undescribed {reason}"),
    }
}

fn append(path: &Path, site: &str, text: &str) {
    record(path, AUTOCXX_CLANG_TYPE_TEXTS, site, &verdict(text), text);
}

/// Appends one line to `path`, the file the variable `variable` named: the
/// site, the verdict and the text, separated by tabs.
///
/// # Panics
///
/// Panics if the file cannot be opened or written.
pub fn record(path: &Path, variable: &str, site: &str, verdict: &str, text: &str) {
    let line = format!("{site}\t{verdict}\t{}\n", text.replace('\n', "\\n"));
    let written = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| file.write_all(line.as_bytes()));
    if let Err(err) = written {
        panic!("{variable} {}: {err}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::{
        append, structure_verdict, verdict, verdict_as_written, written_noexcept_literal,
        AsWritten, CppType, GeneratedStyle, Printer, Style, MAX_DEPTH, STYLES, TOO_DEEP, VECTOR,
    };
    use crate::conversion::analysis::cv_type::Cv;
    use crate::conversion::cpp_name::{ClangSpelling, CppName, NamePosition, ScopeKind};
    use crate::conversion::cpp_type::{
        Builtin, ExceptionSpec, Extension, NamedType, TemplateArg, Unestablished, Unnameable,
        UnnameableReason, Unwritable,
    };

    /// Each text is read and written back in `style`.
    fn round_trips(style: impl Into<Printer>, texts: &[&str]) {
        let printer = style.into();
        for text in texts {
            let ty = CppType::parse_clang(text)
                .unwrap_or_else(|err| panic!("`{text}` is not read: {err}"));
            assert_eq!(printer.write(&ty).as_deref(), Some(*text), "{ty:?}");
        }
    }

    #[test]
    fn clang_s_spellings_round_trip() {
        round_trips(
            Style::CLANG,
            &[
                "int",
                "unsigned long long",
                "const ns::A &",
                "ns::A *",
                "int *const",
                "const int *const *",
                "volatile int &&",
                "int **",
                "int (*)(int) noexcept",
                "int (int) noexcept",
                "void (*)()",
                "void (*)() noexcept(false)",
                "void (*)(X *)",
                "int (&)(const ns::A &, long)",
                "int (ns::C::*)(int) const &&",
                "int ns::C::*",
                "int[3]",
                "int (*)[3]",
                "int *[2]",
                "int[][3]",
                "void (*(*)(int))()",
                "void (int, ...)",
                "void (...)",
                "Point<2>",
                "ns::Box<ns::Unit, 3>::Inner *",
                "std::__1::basic_string<char, std::__1::char_traits<char>>",
                "n::(anonymous namespace)::S",
                "Box<n::(anonymous namespace)::S, 1>",
                "(anonymous namespace)::X *",
                "Box<-1>",
                "std::array<int, 3UL>",
                "T<true, 'a', (short)2, nullptr, &ns::v>",
                "A<B<1>>",
                "std::tuple<>",
                "(lambda at /tmp/a.h:3:5) *",
                "(unnamed struct at a.h:1:1)",
                "type-parameter-0-0 *",
                "int (*)() __attribute__((stdcall))",
                "void () throw()",
                "struct ns::A",
                "R C::*",
                "T<(signed char)'a', (unsigned char)'a', 'a', L'a', u8'a', u'a', U'a'>",
                "T<'\\n', '\\'', '\\\\', (signed char)'\\xff', U'\\U0001f600'>",
                "T<-9223372036854775808LL, -2147483648, 18446744073709551615ULL>",
                "const decltype(x) *",
                "const (lambda at a.h:3:5) *",
                "const volatile type-parameter-0-0 &",
                "T<2147483648, -1U, 4294967296U, (short)70000>",
                "T<n, ns::A, const ns::A>",
                "T<&C::operator<>",
                "T<&C::operator>>",
                "T<&C::operator<<>",
                "T<&C::operator>>, int>",
                "T<&C::operator>>>",
                "T<&C::operator()>",
                "T<&C::operator[]>",
                "T<&C::operator->>",
                "T<&C::operator,>",
                "T<&C::operator<=>>",
                "T<&C::operator new[]>",
                "T<&operator<<int>>",
                "T<decltype(&C::operator<)>",
            ],
        );
    }

    fn read(text: &str) -> CppType {
        CppType::parse_clang(text).unwrap_or_else(|err| panic!("`{text}` is not read: {err}"))
    }

    /// The template arguments of the specialization `text`.
    fn arguments(text: &str) -> Vec<TemplateArg> {
        let CppType::Named { name, .. } = read(text) else {
            panic!("`{text}` names no specialization");
        };
        name.args
            .unwrap_or_else(|| panic!("`{text}` has no arguments"))
    }

    fn opaque(text: &str) -> TemplateArg {
        TemplateArg::Opaque(ClangSpelling::part_of_checked(text.into()))
    }

    fn plain(name: CppName) -> NamedType {
        NamedType {
            member_of: None,
            name,
            args: None,
            class_key: None,
        }
    }

    #[test]
    fn integers_claim_only_the_type_their_text_gives() {
        assert_eq!(
            arguments("T<2147483648, -1U, 4294967296U, 3U, -2147483648, (short)70000, (short)-1>"),
            vec![
                TemplateArg::Unestablished(Unestablished::Value(2_147_483_648)),
                opaque("-1U"),
                opaque("4294967296U"),
                TemplateArg::Integral {
                    value: 3,
                    ty: CppType::builtin(Builtin::UnsignedInt),
                },
                TemplateArg::Unestablished(Unestablished::Value(-2_147_483_648)),
                opaque("(short)70000"),
                TemplateArg::Integral {
                    value: -1,
                    ty: CppType::builtin(Builtin::Short),
                },
            ]
        );
        assert_eq!(
            arguments("T<-9223372036854775808LL>"),
            vec![TemplateArg::Integral {
                value: i128::from(i64::MIN),
                ty: CppType::builtin(Builtin::LongLong),
            }]
        );
        assert_eq!(
            arguments("T<'a', (signed char)'\\xff', L'a'>"),
            vec![
                TemplateArg::Unestablished(Unestablished::Character(97)),
                TemplateArg::Integral {
                    value: -1,
                    ty: CppType::builtin(Builtin::SignedChar),
                },
                TemplateArg::Integral {
                    value: 97,
                    ty: CppType::builtin(Builtin::WChar),
                },
            ]
        );
    }

    #[test]
    fn names_claim_no_kind_their_text_does_not_give() {
        let unestablished = |scopes: &[&str], item: &str| {
            plain(CppName::in_scopes(ScopeKind::Unestablished, scopes, item))
        };
        assert_eq!(
            arguments("T<n, ns::A, const ns::A, ns::A *, int, struct ns::A>"),
            vec![
                TemplateArg::Unestablished(Unestablished::Name(unestablished(&[], "n"))),
                TemplateArg::Unestablished(Unestablished::Name(unestablished(&["ns"], "A"))),
                TemplateArg::Type(CppType::named(unestablished(&["ns"], "A")).qualified(Cv {
                    is_const: true,
                    ..Cv::default()
                })),
                TemplateArg::Type(CppType::named(unestablished(&["ns"], "A")).pointer()),
                TemplateArg::Type(CppType::builtin(Builtin::Int)),
                TemplateArg::Type(CppType::named(NamedType {
                    class_key: Some("struct"),
                    ..unestablished(&["ns"], "A")
                })),
            ]
        );
        assert_eq!(
            arguments("T<&C::operator<, &C::operator>>"),
            vec![
                TemplateArg::Declaration {
                    name: CppName::in_scopes(ScopeKind::Unestablished, ["C"], "operator<"),
                    address: true,
                },
                TemplateArg::Declaration {
                    name: CppName::in_scopes(ScopeKind::Unestablished, ["C"], "operator>"),
                    address: true,
                },
            ]
        );
    }

    /// clang's canonical text of `Q<(E)-2>`, for an enum `E` with no
    /// enumerator -2, is `Q<-2>`: the integer is written, which no C++
    /// converts to `E`.
    #[test]
    fn an_enum_value_without_an_enumerator_is_written_as_its_integer() {
        let ty = read("Q<-2>");
        assert_eq!(
            arguments("Q<-2>"),
            vec![TemplateArg::Unestablished(Unestablished::Value(-2))]
        );
        assert_eq!(
            ty.try_render(GeneratedStyle::generated(NamePosition::Type))
                .as_deref(),
            Ok("::Q<-2>")
        );
    }

    /// An enum value with an enumerator is named by it in clang's canonical
    /// text, which generated C++ writes from the global namespace.
    #[test]
    fn an_enum_value_with_an_enumerator_is_written_by_its_name() {
        for (text, generated_cpp, global) in [
            ("Q<e>", "::Q<::e>", "::Q< ::e>"),
            ("QS<S::s>", "::QS<::S::s>", "::QS< ::S::s>"),
            ("QN<ns::n>", "::QN<::ns::n>", "::QN< ::ns::n>"),
            ("QI<ns::K::i>", "::QI<::ns::K::i>", "::QI< ::ns::K::i>"),
        ] {
            assert!(matches!(
                arguments(text).as_slice(),
                [TemplateArg::Unestablished(Unestablished::Name(_))]
            ));
            let ty = read(text);
            assert_eq!(
                ty.try_render(GeneratedStyle::generated(NamePosition::Type))
                    .as_deref(),
                Ok(generated_cpp)
            );
            assert_eq!(
                ty.try_render(GeneratedStyle::GLOBAL_CLANG).as_deref(),
                Ok(global)
            );
        }
    }

    #[test]
    fn anonymous_namespaces_are_their_own_scope() {
        let ty = read("n::(anonymous namespace)::S *");
        let expected = CppName::in_scopes_of(
            [
                (ScopeKind::Unestablished, "n"),
                (ScopeKind::AnonymousNamespace, "(anonymous namespace)"),
            ],
            "S",
        );
        assert_eq!(ty, CppType::named(plain(expected)).pointer());
        assert_eq!(
            ty.try_render(GeneratedStyle::generated(NamePosition::Type)),
            Err(Unwritable::AnonymousNamespace(
                "n::(anonymous namespace)::S".into()
            ))
        );
        assert_eq!(
            verdict("::(anonymous namespace)::X"),
            "differs (anonymous namespace)::X"
        );
    }

    #[test]
    fn unnameable_types_keep_their_qualifiers() {
        let CppType::Pointer { pointee, .. } = read("const decltype(x) *") else {
            panic!("a pointer");
        };
        assert_eq!(
            *pointee,
            CppType::Unnameable(Unnameable {
                cv: Cv {
                    is_const: true,
                    ..Cv::default()
                },
                reason: UnnameableReason::Decltype,
                spelling: ClangSpelling::part_of_checked("decltype(x)".into()),
            })
        );
    }

    #[test]
    fn nesting_is_bounded() {
        let depth = MAX_DEPTH - 1;
        let deep = format!("{}int{}", "A<".repeat(depth), ">".repeat(depth));
        assert_eq!(read(&deep).render(Style::CLANG), deep);
        for text in [
            "T<".repeat(100_000),
            format!("{}int{}", "A<".repeat(MAX_DEPTH), ">".repeat(MAX_DEPTH)),
            format!("int {}{}", "(*".repeat(100_000), ")".repeat(100_000)),
            format!("{}int{}", "A<&B<".repeat(100_000), ">".repeat(100_000)),
        ] {
            assert_eq!(
                CppType::parse_clang(&text).map_err(|err| err.reason),
                Err(TOO_DEEP)
            );
        }
    }

    #[test]
    fn other_printers_round_trip() {
        round_trips(
            Style::MARKER,
            &[
                "const ns::A*",
                "ns::A* const",
                "struct ns::A",
                "std::map<ns::K, const ns::V*>",
            ],
        );
        round_trips(
            GeneratedStyle::GLOBAL_CLANG,
            &[
                "const ::ns::Unit &",
                "::ns::Point<2>",
                "::ns::Box< ::ns::Unit, 3>::Inner *",
                "::std::__1::basic_string<char, ::std::__1::char_traits<char>>",
            ],
        );
        round_trips(
            GeneratedStyle::generated(NamePosition::Type),
            &["const ::Foo* const*", "::Foo* volatile const*"],
        );
    }

    #[test]
    fn structure_is_read() {
        let Ok(CppType::Named { name, .. }) = CppType::parse_clang("std::array<int, 3UL>") else {
            panic!("a specialization");
        };
        assert_eq!(name.name.written(), "std::array");
        assert_eq!(
            name.args,
            Some(vec![
                TemplateArg::Type(CppType::builtin(Builtin::Int)),
                TemplateArg::Integral {
                    value: 3,
                    ty: CppType::builtin(Builtin::UnsignedLong),
                },
            ])
        );
        let Ok(CppType::Named { name, .. }) =
            CppType::parse_clang("std::pair<a::B, c::D>::first_type")
        else {
            panic!("a member of a specialization");
        };
        assert_eq!(name.name.written(), "first_type");
        assert_eq!(
            name.member_of.map(|outer| outer.name.written()),
            Some("std::pair".to_string())
        );
    }

    /// Where `__restrict` stands tells types apart, inside template
    /// arguments too.
    #[test]
    fn restrict_stays_where_it_stands() {
        let inner = read("std::function<void (int *__restrict **)>");
        let outer = read("std::function<void (int **__restrict *)>");
        assert_ne!(inner, outer);
        assert_eq!(
            inner
                .try_render(GeneratedStyle::generated(NamePosition::Type))
                .as_deref(),
            Ok("::std::function<void (int* __restrict**)>")
        );
        assert_eq!(
            outer
                .try_render(GeneratedStyle::generated(NamePosition::Type))
                .as_deref(),
            Ok("::std::function<void (int** __restrict*)>")
        );
        assert_eq!(
            read("int *__restrict"),
            CppType::builtin(Builtin::Int).pointer().qualified(Cv {
                is_restrict: true,
                ..Cv::default()
            })
        );
    }

    #[test]
    fn complex_types_are_of_fundamental_types() {
        let CppType::Pointer { pointee, .. } = read("const _Complex double *") else {
            panic!("a pointer");
        };
        assert_eq!(
            *pointee,
            CppType::Extension {
                cv: Cv {
                    is_const: true,
                    ..Cv::default()
                },
                kind: Extension::Complex,
                of: Box::new(CppType::builtin(Builtin::Double)),
            }
        );
        assert_eq!(
            CppType::parse_clang("_Complex ns::A").map_err(|err| err.reason),
            Err("a complex type of no fundamental type")
        );
    }

    #[test]
    fn atomic_types_hold_their_value_type() {
        let ty = read("const _Atomic(int *) *");
        let CppType::Pointer { pointee, .. } = &ty else {
            panic!("a pointer");
        };
        assert_eq!(
            **pointee,
            CppType::Extension {
                cv: Cv {
                    is_const: true,
                    ..Cv::default()
                },
                kind: Extension::Atomic,
                of: Box::new(CppType::builtin(Builtin::Int).pointer()),
            }
        );
        assert_eq!(
            ty.try_render(GeneratedStyle::generated(NamePosition::Type))
                .as_deref(),
            Ok("const _Atomic(int*)*")
        );
    }

    /// An address space qualifies a level as `const` does; nullability names
    /// the same type as none.
    #[test]
    fn address_spaces_are_qualifiers_and_nullability_is_passed_over() {
        let ty = read("__attribute__((address_space(1))) int *const __restrict __attribute__((address_space(3))) *");
        let space = |space| Cv {
            address_space: Some(space),
            ..Cv::default()
        };
        assert_eq!(
            ty,
            CppType::builtin(Builtin::Int)
                .qualified(space(1))
                .pointer()
                .qualified(Cv {
                    is_const: true,
                    is_restrict: true,
                    ..space(3)
                })
                .pointer()
        );
        assert_eq!(
            ty.try_render(GeneratedStyle::generated(NamePosition::Type))
                .as_deref(),
            Ok("__attribute__((address_space(1))) int* const __restrict __attribute__((address_space(3)))*")
        );
        for (nullable, plain) in [
            ("int *const  _Nullable *", "int *const *"),
            ("IP  _Nullable const *", "const IP *"),
            ("void (S::* _Nullable *)()", "void (S::**)()"),
            ("int * _Nullable_result *", "int **"),
        ] {
            assert_eq!(read(nullable), read(plain), "{nullable}");
        }
    }

    /// clang writes a function type's calling convention right after its
    /// parameters, before a member function's qualifiers:
    /// `TypePrinter::printFunctionProtoAfter`.
    #[test]
    fn calling_conventions_come_before_qualifiers() {
        for attribute in [
            "stdcall",
            "fastcall",
            "thiscall",
            "vectorcall",
            "ms_abi",
            "sysv_abi",
            "pcs(\"aapcs\")",
            "pcs(\"aapcs-vfp\")",
            "aarch64_vector_pcs",
            "regcall",
            "pascal",
            "intel_ocl_bicc",
            "swiftcall",
            "swiftasynccall",
            "preserve_most",
            "preserve_all",
            "preserve_none",
            "m68k_rtd",
        ] {
            let attribute = format!("__attribute__(({attribute}))");
            let free = format!("unsigned int (*)(unsigned int) {attribute}");
            let member = format!("unsigned int (fx_C::*)(unsigned int) {attribute} const");
            let all =
                format!("unsigned int (fx_C::*)(unsigned int) {attribute} volatile && noexcept");
            round_trips(Style::CLANG, &[&free, &member, &all]);
            let after = format!("unsigned int (fx_C::*)(unsigned int) const {attribute}");
            assert_eq!(read(&after), read(&member), "{after}");
            let CppType::MemberPointer { pointee, .. } = read(&member) else {
                panic!("a member pointer");
            };
            let CppType::Function(function) = *pointee else {
                panic!("a member function");
            };
            assert!(!function.calling_convention.is_default(), "{attribute}");
        }
    }

    /// clang casts a value of an enum with no name and no enumerator for it
    /// to the enum's spelling, which generated C++ cannot write.
    #[test]
    fn values_of_types_with_no_name_are_integral() {
        for (text, spelling) in [
            (
                "V_<((unnamed enum at f.cc:1:1))1>",
                "(unnamed enum at f.cc:1:1)",
            ),
            (
                "ns::T<(ns::(unnamed enum at f.cc:4:47))2>",
                "ns::(unnamed enum at f.cc:4:47)",
            ),
            (
                "ns::T<(unnamed enum at a.h:1:2)1>",
                "(unnamed enum at a.h:1:2)",
            ),
        ] {
            let args = arguments(text);
            let [TemplateArg::Integral { ty, .. }] = args.as_slice() else {
                panic!("`{text}` holds no integral argument");
            };
            assert_eq!(
                *ty,
                CppType::Unnameable(Unnameable {
                    cv: Cv::default(),
                    reason: UnnameableReason::Unnamed,
                    spelling: ClangSpelling::part_of_checked(spelling.into()),
                })
            );
            assert_eq!(
                read(text).try_render(GeneratedStyle::generated(NamePosition::Type)),
                Err(Unwritable::Unnameable(UnnameableReason::Unnamed))
            );
        }
        assert_eq!(
            verdict("ns::T<(unnamed enum at a.h:1:2)1>"),
            "differs ns::T<((unnamed enum at a.h:1:2))1>"
        );
    }

    /// Generated C++ writes no template argument only clang's text gives.
    #[test]
    fn opaque_arguments_are_not_written() {
        let lambda = read("ns::T<(lambda at f.cc:10:15){}>");
        assert_eq!(
            arguments("ns::T<(lambda at f.cc:10:15){}>"),
            vec![TemplateArg::Opaque(ClangSpelling::part_of_checked(
                "(lambda at f.cc:10:15){}".into()
            ))]
        );
        for style in [
            GeneratedStyle::generated(NamePosition::Type),
            GeneratedStyle::GLOBAL_CLANG,
        ] {
            assert_eq!(
                lambda.try_render(style),
                Err(Unwritable::Opaque("(lambda at f.cc:10:15){}".into()))
            );
        }
        assert_eq!(
            lambda.render(Style::CLANG),
            "ns::T<(lambda at f.cc:10:15){}>"
        );
    }

    #[test]
    fn what_is_not_read_says_why() {
        for (text, reason) in [
            ("void (*)() noexcept(x)", "a computed noexcept"),
            ("long int", "a fundamental type clang spells otherwise"),
            (
                "int (*)() __attribute__((noreturn))",
                "an attribute which is no calling convention",
            ),
            ("int x", "text after the type"),
            (
                "void (*)(__attribute__((__vector_size__(4 * sizeof(float)))) float)",
                VECTOR,
            ),
            (
                "__attribute__((neon_vector_type(16))) signed char *",
                VECTOR,
            ),
            (
                "void (*)(float *const * __attribute__((ext_vector_type(4))))",
                VECTOR,
            ),
            ("void (*)(__vector float)", VECTOR),
            ("int int", "a fundamental type clang spells otherwise"),
            ("ns::A<int", ","),
        ] {
            assert_eq!(
                CppType::parse_clang(text).map_err(|err| err.reason),
                Err(reason),
                "{text}"
            );
        }
    }

    #[test]
    fn verdicts() {
        assert_eq!(verdict("const ns::A &"), "ok clang");
        assert_eq!(verdict("const ns::A&"), "ok marker");
        assert_eq!(verdict("Point<1 + 1>"), "ok clang opaque");
        assert_eq!(verdict("A<B<1> >"), "differs A<B<1>>");
        assert_eq!(verdict("int const"), "differs const int");
        assert_eq!(verdict("int *__restrict *"), "ok clang");
        assert_eq!(
            verdict("void (*)() noexcept(x)"),
            "unparsed a computed noexcept at byte 20"
        );
    }

    #[test]
    fn each_text_is_one_line_of_the_record() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = dir.path().join("texts.tsv");
        append(&path, "a.rs:1:2", "const ns::A &");
        append(&path, "b.rs:3:4", "int\nx");
        assert_eq!(
            std::fs::read_to_string(&path).expect("the record"),
            "a.rs:1:2\tok clang\tconst ns::A &\n\
             b.rs:3:4\tunparsed text after the type at byte 4\tint\\nx\n"
        );
    }

    /// Every text the integration tests of templates, containers, function
    /// pointers and closures, conversion functions, base classes and
    /// anonymous namespaces bring to the engine which a style writes back,
    /// with that style's name, and what clang prints for the qualifiers,
    /// extension types, calling conventions and values of types with no
    /// name it reads.
    const CORPUS: &str = include_str!("clang_type_corpus.txt");

    #[test]
    fn the_corpus_round_trips() {
        let mut count = 0;
        for line in CORPUS.lines() {
            let (name, text) = line.split_once('\t').expect("a style and a text");
            let (_, style) = STYLES
                .iter()
                .find(|(style, _)| *style == name)
                .expect("a style by its name");
            round_trips(*style, &[text]);
            count += 1;
        }
        assert!(count > 800, "{count} texts");
    }

    /// The texts of those tests which no style writes back, each as the
    /// tests bring it.
    #[test]
    fn what_the_corpus_does_not_round_trip() {
        for (text, expected) in [
            // clang writes no space between a return type ending in `*`
            // and `(*)`.
            ("const int * (*)(void *)", "differs const int *(*)(void *)"),
            ("void * (*)(void *)", "differs void *(*)(void *)"),
            ("fp::Node * (*)(int)", "differs fp::Node *(*)(int)"),
            // `globally_qualified` spaces every token of a conversion
            // function's target.
            ("unsigned int * const", "differs unsigned int *const"),
            // Nullability, which names the same type and is not kept.
            ("int (*)(void * _Nullable)", "differs int (*)(void *)"),
            (
                "void * _Nullable (*)(void * _Nullable)",
                "differs void *(*)(void *)",
            ),
            // A computed exception specification.
            (
                "int32_t (*)() noexcept(sizeof(int) < 2)",
                "unparsed a computed noexcept at byte 23",
            ),
        ] {
            assert_eq!(verdict(text), expected, "{text}");
        }
        // A computed exception specification is clang's answer where the
        // function pointer marker reads the type as written.
        let reading = AsWritten {
            computed_noexcept: Some(ExceptionSpec::NoexceptFalse),
        };
        assert_eq!(
            verdict_as_written("int32_t (*)() noexcept(sizeof(int) < 2)", reading),
            "ruled int32_t (*)() noexcept(false)"
        );
    }

    #[test]
    fn computed_noexcept_is_read_by_the_ruling() {
        let read = |text: &str, computed_noexcept| {
            CppType::parse_as_written(text, AsWritten { computed_noexcept })
                .map(|ty| ty.render(Style::CLANG))
                .map_err(|err| err.reason)
        };
        for (text, clang) in [
            ("void (*)() noexcept(false)", "void (*)() noexcept(false)"),
            ("void (*)() noexcept(true)", "void (*)() noexcept(true)"),
        ] {
            assert_eq!(read(text, None), Ok(clang.to_string()), "{text}");
        }
        for answer in [ExceptionSpec::Noexcept, ExceptionSpec::NoexceptFalse] {
            let ty = CppType::parse_as_written(
                "int (*)(int) noexcept(sizeof(int) > (1 + 2))",
                AsWritten {
                    computed_noexcept: Some(answer),
                },
            );
            let Ok(CppType::Pointer { pointee, .. }) = ty else {
                panic!("{ty:?}");
            };
            let CppType::Function(function) = *pointee else {
                panic!("{pointee:?}");
            };
            assert_eq!(function.exception, answer);
        }
        assert_eq!(
            read("void (*)() noexcept(sizeof(int) < 2)", None),
            Err("a computed noexcept")
        );
        let answer = Some(ExceptionSpec::NoexceptFalse);
        assert_eq!(
            read(
                "void (*)(void (*)() noexcept(sizeof(int) > 0)) noexcept(sizeof(int) < 0)",
                answer
            ),
            Err("a computed noexcept"),
            "the answer is the outermost function's"
        );
        assert_eq!(
            read(
                "void (*)(void (*)() noexcept(true)) noexcept(sizeof(int) < 0)",
                answer
            ),
            Ok("void (*)(void (*)() noexcept(true)) noexcept(false)".to_string())
        );
        assert_eq!(
            read("void (*(*)(int))() noexcept(sizeof(int) < 0)", answer),
            Err("a computed noexcept"),
            "that of the function returned"
        );
        assert_eq!(
            read("void (*)() noexcept(true && sizeof(int) > 0)", answer),
            Ok("void (*)() noexcept(false)".to_string())
        );
        assert_eq!(
            read("void (*)() noexcept(true && sizeof(int) > 0)", None),
            Err("a computed noexcept")
        );
    }

    #[test]
    fn literal_noexcept_of_the_outermost_function() {
        use ExceptionSpec::{NoexceptFalse, NoexceptTrue};
        for (text, literal) in [
            ("void (*)() noexcept(false)", Some(NoexceptFalse)),
            ("void (&)(int) noexcept( true )", Some(NoexceptTrue)),
            (
                "void (*const _Nonnull)() noexcept(false)",
                Some(NoexceptFalse),
            ),
            (
                "void (C::*)(int) const & noexcept(false)",
                Some(NoexceptFalse),
            ),
            ("void (ns::T<int>::*)() noexcept(true)", Some(NoexceptTrue)),
            (
                "void (*)(int *__restrict) noexcept(false)",
                Some(NoexceptFalse),
            ),
            (
                "void (*)(void (*)() throw(int)) noexcept(true)",
                Some(NoexceptTrue),
            ),
            ("void (*(*)(int) noexcept(false))()", Some(NoexceptFalse)),
            ("void (*(*)(int))() noexcept(false)", None),
            ("void (*)(void (*)() noexcept(false))", None),
            ("void (*)(std::function<void (*)() noexcept(true)>)", None),
            ("ns::T<void (*)() noexcept(true)> (*)()", None),
            ("void (*)() noexcept", None),
            ("void (*)() noexcept(true && sizeof(int) > 0)", None),
            ("void (*)() noexcept(sizeof(int) > 0)", None),
            ("void (*)()", None),
        ] {
            assert_eq!(written_noexcept_literal(text), literal, "{text}");
        }
        assert!(
            CppType::parse_as_written(
                "void (*)(void (*)() throw(int)) noexcept(true)",
                AsWritten {
                    computed_noexcept: None
                }
            )
            .is_err(),
            "the rest of the type need not be read"
        );
    }

    #[test]
    fn a_structure_is_checked_against_the_marker_s_text() {
        let ty = CppType::builtin(Builtin::Int).pointer();
        assert_eq!(structure_verdict("int*", Ok(ty.clone())), "structure ok");
        assert_eq!(structure_verdict("int *", Ok(ty)), "structure differs int*");
        assert_eq!(
            structure_verdict("struct A", Err("why")),
            "structure undescribed why"
        );
    }

    /// The structure is built only for the record.
    #[test]
    fn a_structure_is_built_only_where_it_is_recorded() {
        if std::env::var_os(super::AUTOCXX_CLANG_TYPE_TEXTS).is_some() {
            return;
        }
        let mut asked = 0;
        super::observe_marker_argument("int", &mut || {
            asked += 1;
            None
        });
        assert_eq!(asked, 0);
    }
}
