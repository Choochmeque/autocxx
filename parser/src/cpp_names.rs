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
    let word_char = is_word_char;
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

/// C++'s punctuators, digraphs included, longest first, so that the first a
/// spelling starts with is the one maximal munch takes.
const CPP_PUNCTUATORS: &[&str] = &[
    "%:%:", "<=>", "->*", "<<=", ">>=", "...", "::", "->", ".*", "++", "--", "<<", ">>", "<=",
    ">=", "==", "!=", "&&", "||", "+=", "-=", "*=", "/=", "%=", "^=", "&=", "|=", "##", "<:", ":>",
    "<%", "%>", "%:", "{", "}", "[", "]", "#", "(", ")", ";", ":", "?", ".", "~", "!", "+", "-",
    "*", "/", "%", "^", "&", "|", "=", "<", ">", ",",
];

/// The encoding prefixes a string literal may have, raw ones included.
const STRING_PREFIXES: &[&str] = &["u8R", "uR", "UR", "LR", "R", "u8", "u", "U", "L"];

/// The encoding prefixes a character literal may have.
const CHARACTER_PREFIXES: &[&str] = &["u8", "u", "U", "L"];

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The preprocessing tokens of a C++ spelling as C++ reads them, each with
/// the byte offset it starts at: the longest punctuator at each point, with
/// `<::` read as `<` and `::` unless a `:` or `>` follows; a pp-number such
/// as `1e+5` or `0x1p-3` as one [`CppToken::Word`]; a string or character
/// literal with its encoding prefix and its user-defined suffix as one
/// [`CppToken::Literal`]. Whitespace and comments separate tokens and are
/// none. Every `>` and `>>` is the punctuator: which close template
/// arguments is [`canonical_spacing`]'s to say.
pub fn cpp_preprocessing_tokens(spelling: &str) -> impl Iterator<Item = (usize, CppToken<'_>)> {
    let mut at = 0;
    std::iter::from_fn(move || loop {
        let rest = &spelling[at..];
        let c = rest.chars().next()?;
        let start = at;
        if c.is_whitespace() {
            at += c.len_utf8();
            continue;
        }
        if let Some(len) = comment_len(rest) {
            at += len;
            continue;
        }
        let (len, token) = preprocessing_token(rest, c);
        at += len;
        return Some((start, token));
    })
}

/// The length of the comment `rest` starts with, if it starts with one.
fn comment_len(rest: &str) -> Option<usize> {
    if rest.starts_with("//") {
        Some(rest.find('\n').unwrap_or(rest.len()))
    } else {
        let body = rest.strip_prefix("/*")?;
        Some(body.find("*/").map_or(rest.len(), |end| end + 4))
    }
}

/// The token `rest` starts with, which is `c`, and its length.
fn preprocessing_token(rest: &str, c: char) -> (usize, CppToken<'_>) {
    let number =
        c.is_ascii_digit() || c == '.' && rest[1..].starts_with(|next: char| next.is_ascii_digit());
    if number {
        let len = pp_number_len(rest);
        return (len, CppToken::Word(&rest[..len]));
    }
    if is_word_char(c) {
        let word = rest.find(|c: char| !is_word_char(c)).unwrap_or(rest.len());
        let (prefix, after) = rest.split_at(word);
        let literal = if after.starts_with('"') && STRING_PREFIXES.contains(&prefix) {
            Some(literal_len(after, prefix.ends_with('R')))
        } else if after.starts_with('\'') && CHARACTER_PREFIXES.contains(&prefix) {
            Some(literal_len(after, false))
        } else {
            None
        };
        return match literal {
            Some(len) => (word + len, CppToken::Literal(&rest[..word + len])),
            None => (word, CppToken::Word(prefix)),
        };
    }
    if c == '"' || c == '\'' {
        let len = literal_len(rest, false);
        return (len, CppToken::Literal(&rest[..len]));
    }
    if rest.starts_with("<::") && !rest[3..].starts_with([':', '>']) {
        return (1, CppToken::Punct("<"));
    }
    CPP_PUNCTUATORS
        .iter()
        .find(|punct| rest.starts_with(**punct))
        .map_or((c.len_utf8(), CppToken::Other(c)), |punct| {
            (punct.len(), CppToken::Punct(punct))
        })
}

/// The length of the pp-number `rest` starts with: digits, letters, `_`,
/// `.`, a `'` before a digit or letter, and a sign after an exponent's `e`,
/// `E`, `p` or `P`.
fn pp_number_len(rest: &str) -> usize {
    let mut end = rest.chars().next().map_or(0, char::len_utf8);
    while let Some(c) = rest[end..].chars().next() {
        let exponent = rest[..end].ends_with(['e', 'E', 'p', 'P']);
        let separator = c == '\'' && rest[end + 1..].starts_with(is_word_char);
        if is_word_char(c) || c == '.' || separator || exponent && matches!(c, '+' | '-') {
            end += c.len_utf8();
        } else {
            break;
        }
    }
    end
}

/// The length of the literal `rest` starts with, from its quote, raw or
/// not, with the user-defined suffix after it.
fn literal_len(rest: &str, raw: bool) -> usize {
    let quote = if rest.starts_with('\'') { '\'' } else { '"' };
    let body = if raw {
        raw_literal_len(rest)
    } else {
        quoted_literal_len(rest, quote)
    };
    let suffix = &rest[body..];
    if suffix.starts_with(|c: char| c.is_alphabetic() || c == '_') {
        body + suffix
            .find(|c: char| !is_word_char(c))
            .unwrap_or(suffix.len())
    } else {
        body
    }
}

/// The text of `token`, which starts at `at` in `spelling`.
fn token_text<'a>(spelling: &'a str, at: usize, token: CppToken<'_>) -> &'a str {
    let len = match token {
        CppToken::Word(text) | CppToken::Literal(text) | CppToken::Punct(text) => text.len(),
        CppToken::Other(c) => c.len_utf8(),
    };
    &spelling[at..at + len]
}

/// Words after which a `<` is the less-than operator: those which end an
/// expression or begin one, and the operator names spelled as words.
const EXPRESSION_WORDS: &[&str] = &[
    "alignof",
    "and",
    "and_eq",
    "bitand",
    "bitor",
    "co_await",
    "co_return",
    "co_yield",
    "compl",
    "delete",
    "false",
    "new",
    "not",
    "not_eq",
    "nullptr",
    "operator",
    "or",
    "or_eq",
    "return",
    "sizeof",
    "this",
    "throw",
    "true",
    "xor",
    "xor_eq",
];

/// An open bracket while reading a spelling: `(`, `[` or `{` in any
/// spelling, or a `<` opening template arguments, `sure` where nothing but
/// template arguments encloses it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Open {
    Bracket,
    Arguments { sure: bool },
}

/// What a token is to [`canonical_spacing`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Plain,
    /// A `>` closing template arguments.
    Closer,
    /// A token of the name after `operator`, such as its `>>` or `,`.
    OperatorName,
}

/// How many tokens from `tokens[at]` name the operator an `operator`
/// before them names: one punctuator, `()`, `[]`, `new[]` or `delete[]`, a
/// literal as in `operator""_x`, or none where a conversion operator's type
/// follows.
fn operator_name_len(tokens: &[(usize, CppToken<'_>)], at: usize) -> usize {
    let token = |offset: usize| tokens.get(at + offset).map(|(_, token)| *token);
    let brackets = |offset: usize| {
        matches!(
            (token(offset), token(offset + 1)),
            (Some(CppToken::Punct("(")), Some(CppToken::Punct(")")))
                | (Some(CppToken::Punct("[")), Some(CppToken::Punct("]")))
        )
    };
    match token(0) {
        Some(CppToken::Word("new" | "delete"))
            if matches!(token(1), Some(CppToken::Punct("["))) =>
        {
            if brackets(1) {
                3
            } else {
                1
            }
        }
        Some(CppToken::Word("new" | "delete")) | Some(CppToken::Literal(_)) => 1,
        Some(CppToken::Punct(_)) if brackets(0) => 2,
        Some(CppToken::Punct(_)) => 1,
        _ => 0,
    }
}

/// The preprocessing tokens of `spelling` by their text, with each `>>`
/// which closes two template argument lists read as the two `>` it is, and
/// what each token is.
///
/// The tokens naming an operator after `operator`, such as `>>` in
/// `&C::operator>>`, open and close nothing. A `<` opens a template
/// argument list where only lists enclose it, and within parentheses,
/// brackets or braces only where it follows a name: an operator's or a
/// word which is no number and not in [`EXPRESSION_WORDS`]. After anything
/// else there, such as a number or a `)`, it is the less-than operator. A
/// `>>` closes two lists where the two innermost open brackets are both
/// `<`, or closes one where only lists enclose it; otherwise it is the
/// shift operator, which is how C++ reads `(a < b >> c)` when `a` is no
/// template. `>=` and `>>=` close nothing, as in C++.
fn tokens_and_closers(spelling: &str) -> Vec<(&str, Role)> {
    let read: Vec<(usize, CppToken<'_>)> = cpp_preprocessing_tokens(spelling).collect();
    let mut open: Vec<Open> = Vec::new();
    let mut tokens: Vec<(&str, Role)> = Vec::new();
    let mut after_name = false;
    let mut operator_name = 0;
    for (index, &(at, token)) in read.iter().enumerate() {
        let text = token_text(spelling, at, token);
        if operator_name > 0 {
            operator_name -= 1;
            after_name = operator_name == 0;
            tokens.push((text, Role::OperatorName));
            continue;
        }
        if token == CppToken::Word("operator") {
            operator_name = operator_name_len(&read, index + 1);
        }
        let follows_name = after_name;
        after_name = matches!(token, CppToken::Word(word)
            if !word.starts_with(|c: char| c.is_ascii_digit() || c == '.')
                && !EXPRESSION_WORDS.contains(&word));
        let only_lists = open.iter().all(|entry| *entry != Open::Bracket);
        let innermost = open.last().copied();
        let below = open.len().checked_sub(2).and_then(|i| open.get(i)).copied();
        match token {
            CppToken::Punct("(" | "[" | "{" | "<:" | "<%") => open.push(Open::Bracket),
            CppToken::Punct(")" | "]" | "}" | ":>" | "%>") => {
                while matches!(open.last(), Some(Open::Arguments { .. })) {
                    open.pop();
                }
                open.pop();
            }
            CppToken::Punct("<") if follows_name || only_lists => {
                open.push(Open::Arguments { sure: only_lists });
            }
            CppToken::Punct(">") if matches!(innermost, Some(Open::Arguments { .. })) => {
                open.pop();
                tokens.push((text, Role::Closer));
                continue;
            }
            CppToken::Punct(">>") => {
                let closes = match (innermost, below) {
                    (Some(Open::Arguments { .. }), Some(Open::Arguments { .. })) => 2,
                    (Some(Open::Arguments { sure: true }), _) => 1,
                    _ => 0,
                };
                if closes > 0 {
                    for index in 0..2 {
                        let role = if index < closes {
                            open.pop();
                            Role::Closer
                        } else {
                            Role::Plain
                        };
                        tokens.push((&text[index..=index], role));
                    }
                    continue;
                }
            }
            _ => {}
        }
        tokens.push((text, Role::Plain));
    }
    tokens
}

/// `spelling` with the spacing every spelling of the same tokens has: none
/// at either end, one space after each `,` and between two tokens which C++
/// would otherwise read as other tokens, as in `unsigned long`,
/// `operator< <int>` or `1e +5`, and none anywhere else. Comments go;
/// string and character literals are kept whole.
///
/// Two spellings give the same text exactly when C++ reads them as the
/// same tokens, with one exception: two `>` which close template argument
/// lists are the same written `>>` or `> >`, as C++ reads them, within
/// parentheses too, as in `F<void(V<V<int>>)>`; where a `>>` closes no two
/// lists, as in `A<(a >> b)>`, it is the shift operator and stays apart
/// from `> >`. A name is compared, and looked up, by what this gives:
/// `Box<A,W>`, `Box<A, W>` and `Box< A , W >` are one name.
#[must_use]
pub fn canonical_spacing(spelling: &str) -> Cow<'_, str> {
    let tokens = tokens_and_closers(spelling);
    let mut out = String::with_capacity(spelling.len());
    let mut starts: Vec<usize> = Vec::with_capacity(tokens.len());
    // No re-reading reaches back past a `>>` written for two closers, which
    // reads as one token.
    let mut floor = 0;
    for (index, &(text, role)) in tokens.iter().enumerate() {
        if let Some(&(previous, previous_role)) = index.checked_sub(1).and_then(|i| tokens.get(i)) {
            if previous_role == Role::Closer && role == Role::Closer {
                floor = index;
            } else if previous == "," && previous_role != Role::OperatorName
                || !reads_back(
                    &out,
                    &starts,
                    &tokens,
                    index.saturating_sub(3).max(floor),
                    index,
                )
            {
                out.push(' ');
            }
        }
        starts.push(out.len());
        out.push_str(text);
    }
    if out == spelling {
        Cow::Borrowed(spelling)
    } else {
        Cow::Owned(out)
    }
}

/// Whether `out`, from the token at `from`, with the token at `index`
/// written straight after it, reads back as those tokens.
fn reads_back(
    out: &str,
    starts: &[usize],
    tokens: &[(&str, Role)],
    from: usize,
    index: usize,
) -> bool {
    let (Some(&start), Some(&(next, _))) = (starts.get(from), tokens.get(index)) else {
        return true;
    };
    let candidate = format!("{}{next}", &out[start..]);
    let read =
        cpp_preprocessing_tokens(&candidate).map(|(at, token)| token_text(&candidate, at, token));
    read.eq(tokens[from..=index].iter().map(|(text, _)| *text))
}

/// Whether `a` and `b` spell the same C++ name, whatever their spacing: see
/// [`canonical_spacing`].
#[must_use]
pub fn same_cpp_name(a: &str, b: &str) -> bool {
    canonical_spacing(a) == canonical_spacing(b)
}

/// The characters which make a directive's pattern a regular expression
/// rather than a C++ name.
const PATTERN_CHARACTERS: &[char] = &[
    '.', '^', '$', '|', '?', '+', '*', '(', ')', '[', ']', '{', '}', '\\',
];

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
/// qualify from the global namespace and with [`canonical_spacing`], for
/// matching what C++ declares. See [`without_global_qualifiers`]. A pattern
/// holding a character of a regular expression keeps its spacing, for
/// bindgen, which reads it as a regular expression, and as the request it
/// is; autocxx looks a name up in it by [`Self::canonical`] all the same.
///
/// Hashed as written, which is the block as the user wrote it: see
/// `ConfigHash`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectiveSpelling {
    written: String,
    cpp: String,
    canonical: String,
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
            Ok(cpp) if kind == SpellingKind::Pattern && cpp.contains(PATTERN_CHARACTERS) => {
                cpp.into_owned()
            }
            Ok(cpp) => canonical_spacing(&cpp).into_owned(),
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
        let canonical = canonical_spacing(&cpp).into_owned();
        Ok(Self {
            written,
            cpp,
            canonical,
        })
    }

    /// A name autocxx found itself, which holds no `::` from the global
    /// namespace, so is matched as written.
    #[must_use]
    pub fn discovered(cpp: String) -> Self {
        Self {
            written: cpp.clone(),
            canonical: canonical_spacing(&cpp).into_owned(),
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

    /// As autocxx hands it to bindgen and writes it into C++, and which
    /// request it is: two requests are one where this is the same. A name
    /// is spaced by [`canonical_spacing`]; a pattern holding a character of
    /// a regular expression is as written.
    #[must_use]
    pub fn cpp(&self) -> &str {
        &self.cpp
    }

    /// As autocxx looks up a name it is asked about: [`Self::cpp`] spaced by
    /// [`canonical_spacing`], which a name already is.
    #[must_use]
    pub fn canonical(&self) -> &str {
        &self.canonical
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
    fn test_spacing_variants_are_one_name() {
        for (variants, canonical) in [
            (
                &["Box<A,W>", "Box<A, W>", "Box< A , W >", " Box <A ,W> "][..],
                "Box<A, W>",
            ),
            (&["ns::A", "ns :: A", "ns\t::\nA"], "ns::A"),
            (&["A<B<C>>", "A<B<C> >", "A< B< C > >"], "A<B<C>>"),
            (&["const A &", "const A&", "const  A  &"], "const A&"),
            (&["unsigned  long", " unsigned\tlong "], "unsigned long"),
            (
                &["A::operator()", "A::operator ()", "A :: operator ( )"],
                "A::operator()",
            ),
            (
                &["A::operator const ns::U &", "A::operator const ns::U&"],
                "A::operator const ns::U&",
            ),
            (&["f(int,char)", "f( int , char )"], "f(int, char)"),
            (&["A<-1>", "A< - 1 >"], "A<-1>"),
            (&["A<1.5>", "A< 1.5 >"], "A<1.5>"),
            (&["A<1'000>", "A< 1'000 >"], "A<1'000>"),
        ] {
            for variant in variants {
                assert_eq!(canonical_spacing(variant), canonical, "{variant:?}");
                assert!(same_cpp_name(variant, canonical), "{variant:?}");
            }
        }
        assert!(matches!(canonical_spacing("ns::A"), Cow::Borrowed("ns::A")));
        assert_eq!(canonical_spacing(""), "");
        assert_eq!(canonical_spacing("  "), "");
    }

    #[test]
    fn test_spacing_kept_where_cpp_needs_it() {
        for (a, b) in [
            ("unsigned long", "unsignedlong"),
            ("long long", "longlong"),
            ("A::operator< <int>", "A::operator<<int>"),
            ("A::operator> >", "A::operator>>"),
            ("A<- -1>", "A<--1>"),
            ("A<& &B>", "A<&&B>"),
            ("A<a: :b>", "A<a::b>"),
            ("A<1 .5>", "A<1.5>"),
            ("A<1e +5>", "A<1e+5>"),
            ("A<u8 \"x\">", "A<u8\"x\">"),
            ("A<\"x\" _s>", "A<\"x\"_s>"),
            ("f(int, int)", "f(int)"),
            ("Box<A, W>", "Box<A, V>"),
        ] {
            assert_ne!(canonical_spacing(a), canonical_spacing(b), "{a:?} {b:?}");
            assert!(!same_cpp_name(a, b), "{a:?} {b:?}");
        }
        assert_eq!(
            canonical_spacing("A::operator< <int>"),
            "A::operator< <int>"
        );
        assert_eq!(canonical_spacing("unsigned   long"), "unsigned long");
    }

    #[test]
    fn test_review_same_tokens_give_the_same_text() {
        for (a, b) in [
            (r#"Box<sizeof "x">"#, r#"Box<sizeof"x">"#),
            (r#"operator ""_x"#, r#"operator""_x"#),
            ("Box<1/* * / */>", "Box<1>"),
            ("Box<1 // c\n>", "Box<1>"),
        ] {
            assert_eq!(canonical_spacing(a), canonical_spacing(b), "{a:?} {b:?}");
        }
    }

    #[test]
    fn test_review_other_tokens_give_other_text() {
        for (a, b) in [
            ("A<1e+ 5>", "A<1e+5>"),
            ("A<0x1p- 3>", "A<0x1p-3>"),
            ("A<(a > > b)>", "A<(a >> b)>"),
            ("A<a < : b>", "A<a <: b>"),
            ("A<a -> * b>", "A<a ->* b>"),
        ] {
            assert_ne!(canonical_spacing(a), canonical_spacing(b), "{a:?} {b:?}");
        }
    }

    /// Every way of spacing a table of token sequences gives one text, and
    /// leaving out a space C++ needs gives another.
    #[test]
    fn test_template_closers_within_parentheses() {
        let same = [
            (
                "std::function<void(std::vector<std::vector<int>>)>",
                "std::function<void(std::vector<std::vector<int> >)>",
            ),
            ("F<void(A<B<C<int>>>)>", "F<void(A<B<C<int> > >)>"),
            ("F<void(A<B<C<int>>>)>", "F<void(A<B<C<int>> >)>"),
            ("F<int(*)(V<V<int>>, int)>", "F<int(*)(V<V<int> >, int)>"),
            ("F<void(A<B<C<int>>>&)>", "F<void(A<B<C<int> > >&)>"),
            ("F<void(V<V<int>>::type)>", "F<void(V<V<int> >::type)>"),
            // A list opened after `template` closes like any other.
            (
                "F<void(T::template X<V<int>>)>",
                "F<void(T::template X<V<int> >)>",
            ),
            // Only lists enclose it: a `>>` closing one list reads as `> >`.
            ("A<b> >c", "A<b>>c"),
        ];
        for (left, right) in same {
            assert!(same_cpp_name(left, right), "{left:?} {right:?}");
            assert_eq!(canonical_spacing(right), left, "{right:?}");
        }
        let other = [
            // The innermost open bracket is `(`: a shift.
            ("A<(a >> b)>", "A<(a > > b)>"),
            // Only one list opened within the parentheses: a shift, as C++
            // reads it when `a` is no template.
            ("A<(a < b >> c)>", "A<(a < b > > c)>"),
            // After a literal or `)`, `<` is less-than.
            ("A<(1 < 2 >> 3)>", "A<(1 < 2 > > 3)>"),
            ("A<((a) < b >> c)>", "A<((a) < b > > c)>"),
            ("A<(sizeof < b >> c)>", "A<(sizeof < b > > c)>"),
            // `>=` and `>>=` close nothing.
            ("F<void(V<V<int>>=)>", "F<void(V<V<int> >=)>"),
            ("F<void(V<int>=)>", "F<void(V<int> =)>"),
        ];
        for (left, right) in other {
            assert!(!same_cpp_name(left, right), "{left:?} {right:?}");
        }
        // Where `<` opens a list after a name, a closing `>` is one either
        // way, so the spacing of `a < b > c` stays free.
        assert!(same_cpp_name("A<(a < b > c)>", "A<(a<b>c)>"));
        // Two lists opened within the parentheses: closers, so the
        // template reading.
        assert!(same_cpp_name("A<(a < b < c >> d)>", "A<(a<b<c> > d)>"));
    }

    #[test]
    fn test_operator_names_are_no_brackets() {
        let names = [
            ">", ">>", ">>=", ">=", "<", "<<", "<<=", "<=", "<=>", "->", "->*", "()", "[]", ",",
        ];
        for name in names {
            // Only where the name's last token and the closing `>` would read
            // as one token does the space stay.
            let closed = if matches!(name, ">" | "<=") {
                format!("A<&C::operator{name} >")
            } else {
                format!("A<&C::operator{name}>")
            };
            for spelling in [
                format!("A<&C::operator{name} >"),
                format!("A< & C :: operator {name}  >"),
            ] {
                assert_eq!(canonical_spacing(&spelling), closed, "{spelling:?}");
            }
            assert_eq!(canonical_spacing(&closed), closed, "{closed:?}");
            let within = format!("F<void(decltype(&C::operator{name}))>");
            assert_eq!(canonical_spacing(&within), within, "{within:?}");
            let free = format!("C::operator{name}");
            assert_eq!(canonical_spacing(&free), free, "{free:?}");
        }
        for (left, right) in [
            ("A<&C::operator>> >", "A<&C::operator> > >"),
            ("A<&C::operator>> >", "A<&C::operator> >>"),
            ("A<&C::operator> >", "A<&C::operator>>"),
            ("A<&C::operator<= >", "A<&C::operator<=>"),
            ("A<&C::operator>= >", "A<&C::operator> = >"),
        ] {
            assert!(!same_cpp_name(left, right), "{left:?} {right:?}");
        }
        // C++ reads `>>>` there as the name `>>` and a closer, as written.
        assert_eq!(canonical_spacing("A<&C::operator>> >"), "A<&C::operator>>>");
        for (left, right) in [
            ("A<&C::operator new[]>", "A<&C::operator new [ ] >"),
            ("A<&C::operator delete[]>", "A<&C::operator delete[ ]>"),
            ("A<&C::operator\"\"_x>", "A< &C::operator\"\"_x >"),
            ("C::operator< <int>", "C :: operator< < int >"),
            ("f(&C::operator< <int>)", "f( &C::operator< < int > )"),
            (
                "C::operator std::vector<std::vector<int>>",
                "C::operator std::vector<std::vector<int> >",
            ),
            (
                "f(&C::operator std::vector<std::vector<int>>)",
                "f(&C::operator std::vector<std::vector<int> >)",
            ),
        ] {
            assert!(same_cpp_name(left, right), "{left:?} {right:?}");
        }
    }

    #[test]
    fn test_less_than_after_a_number_within_parentheses() {
        for (left, right) in [
            ("A<(N < 2 < 8 >> 1)>", "A<(N < 2 < 8 > > 1)>"),
            ("A<(N < 2 < 8 >> 1)>", "A<(N<2<8> >1)>"),
            ("A<(V<V<int>> < 2 >> 1)>", "A<(V<V<int>> < 2 > > 1)>"),
            (
                "F<void(V<int> (*)(N < 2 >> 1))>",
                "F<void(V<int> (*)(N < 2 > > 1))>",
            ),
        ] {
            assert!(!same_cpp_name(left, right), "{left:?} {right:?}");
        }
        assert!(same_cpp_name(
            "A<(V<V<int>> < 2 >> 1)>",
            "A<(V<V<int> > < 2 >> 1)>"
        ));
    }

    #[test]
    fn test_spacing_property() {
        // Each sequence, with whether C++ needs whitespace after each token.
        let table: &[&[(&str, bool)]] = &[
            &[("unsigned", true), ("long", false)],
            &[
                ("Box", false),
                ("<", false),
                ("A", false),
                (",", false),
                ("W", false),
                (">", false),
            ],
            &[
                ("A", false),
                ("<", false),
                ("B", false),
                ("<", false),
                ("C", false),
                (">", false),
                (">", false),
            ],
            &[
                ("operator", false),
                ("<", true),
                ("<", false),
                ("int", false),
                (">", false),
            ],
            &[
                ("A", false),
                ("<", false),
                ("1e", true),
                ("+", false),
                ("5", false),
                (">", false),
            ],
            &[
                ("A", false),
                ("<", false),
                ("1e+", true),
                ("5", false),
                (">", false),
            ],
            &[
                ("f", false),
                ("(", false),
                ("a", false),
                ("-", true),
                (">", false),
                ("*", false),
                ("b", false),
                (")", false),
            ],
            &[
                ("f", false),
                ("(", false),
                ("a", false),
                ("->", true),
                ("*", false),
                ("b", false),
                (")", false),
            ],
            &[
                ("A", false),
                ("<", false),
                ("(", false),
                ("a", false),
                (">", true),
                (">", false),
                ("b", false),
                (")", false),
                (">", false),
            ],
            &[
                ("A", false),
                ("<", false),
                ("a", false),
                ("<", true),
                (":", false),
                ("b", false),
                (">", false),
            ],
            &[
                ("A", false),
                ("<", false),
                ("sizeof", false),
                ("\"x\"", false),
                (">", false),
            ],
            &[
                ("A", false),
                ("<", false),
                ("u8", true),
                ("\"x\"", false),
                (">", false),
            ],
            &[("operator", false), ("\"\"_x", false)],
            &[("a", false), (":", true), (":", false), ("b", false)],
            &[("a", false), ("&", true), ("&", false), ("b", false)],
            &[("const", true), ("char", false), ("*", false)],
            &[
                ("A", false),
                ("::", false),
                ("operator", false),
                ("(", false),
                (")", false),
            ],
            &[
                ("A", false),
                ("<", false),
                ("1", true),
                (".5", false),
                (">", false),
            ],
            &[
                ("F", false),
                ("<", false),
                ("void", false),
                ("(", false),
                ("V", false),
                ("<", false),
                ("V", false),
                ("<", false),
                ("int", false),
                (">", false),
                (">", false),
                (")", false),
                (">", false),
            ],
            &[
                ("F", false),
                ("<", false),
                ("void", false),
                ("(", false),
                ("A", false),
                ("<", false),
                ("B", false),
                ("<", false),
                ("C", false),
                ("<", false),
                ("int", false),
                (">", false),
                (">", false),
                (">", false),
                (")", false),
                (">", false),
            ],
            &[
                ("A", false),
                ("<", false),
                ("(", false),
                ("a", false),
                ("<", false),
                ("b", false),
                (">", true),
                (">", false),
                ("c", false),
                (")", false),
                (">", false),
            ],
            &[
                ("A", false),
                ("<", false),
                ("(", false),
                ("1", false),
                ("<", false),
                ("2", false),
                (">", true),
                (">", false),
                ("3", false),
                (")", false),
                (">", false),
            ],
            &[
                ("F", false),
                ("<", false),
                ("void", false),
                ("(", false),
                ("V", false),
                ("<", false),
                ("V", false),
                ("<", false),
                ("int", false),
                (">", false),
                (">", true),
                ("=", false),
                (")", false),
                (">", false),
            ],
            &[
                ("A", false),
                ("<", false),
                ("(", false),
                ("N", false),
                ("<", false),
                ("2", false),
                ("<", false),
                ("8", false),
                (">>", false),
                ("1", false),
                (")", false),
                (">", false),
            ],
            &[
                ("A", false),
                ("<", false),
                ("(", false),
                ("N", false),
                ("<", false),
                ("2", false),
                ("<", false),
                ("8", false),
                (">", true),
                (">", false),
                ("1", false),
                (")", false),
                (">", false),
            ],
            &[
                ("A", false),
                ("<", false),
                ("&", false),
                ("C", false),
                ("::", false),
                ("operator", false),
                (">>", false),
                (">", false),
            ],
            &[
                ("A", false),
                ("<", false),
                ("&", false),
                ("C", false),
                ("::", false),
                ("operator", false),
                (">", true),
                (">", false),
            ],
            &[
                ("A", false),
                ("<", false),
                ("&", false),
                ("C", false),
                ("::", false),
                ("operator", false),
                ("<=", true),
                (">", false),
            ],
            &[
                ("A", false),
                ("<", false),
                ("&", false),
                ("C", false),
                ("::", false),
                ("operator", false),
                (",", false),
                (">", false),
            ],
            &[
                ("C", false),
                ("::", false),
                ("operator", true),
                ("std", false),
                ("::", false),
                ("vector", false),
                ("<", false),
                ("std", false),
                ("::", false),
                ("vector", false),
                ("<", false),
                ("int", false),
                (">", false),
                (">", false),
            ],
        ];
        for sequence in table {
            let join = |gaps: &[&str]| {
                let mut out = String::new();
                for (index, (text, _)) in sequence.iter().enumerate() {
                    out.push_str(text);
                    out.push_str(gaps.get(index).copied().unwrap_or(""));
                }
                out
            };
            let boundaries = sequence.len() - 1;
            let reference_gaps: Vec<&str> = sequence[..boundaries]
                .iter()
                .map(|(_, needed)| if *needed { " " } else { "" })
                .collect();
            let reference = canonical_spacing(&join(&reference_gaps)).into_owned();
            // Every gap is none, a space or a run of whitespace; in long
            // sequences, none or a run.
            let radix: usize = if boundaries <= 8 { 3 } else { 2 };
            let count = radix.pow(u32::try_from(boundaries).expect("a short sequence"));
            for mut choice in 0..count {
                let gaps: Vec<&str> = sequence[..boundaries]
                    .iter()
                    .map(|(_, needed)| {
                        let digit = choice % radix;
                        let pick = if radix == 2 { digit * 2 } else { digit };
                        choice /= radix;
                        match (pick, needed) {
                            (0, false) => "",
                            (0 | 1, _) => " ",
                            _ => " \t\n ",
                        }
                    })
                    .collect();
                let spelling = join(&gaps);
                let canonical = canonical_spacing(&spelling);
                assert_eq!(canonical, reference, "{spelling:?}");
                assert_eq!(canonical_spacing(&canonical), canonical, "{spelling:?}");
            }
            for (needed_at, _) in sequence[..boundaries]
                .iter()
                .enumerate()
                .filter(|(_, (_, needed))| *needed)
            {
                let gaps: Vec<&str> = (0..boundaries)
                    .map(|index| if index == needed_at { "" } else { " " })
                    .collect();
                let fused = join(&gaps);
                assert_ne!(canonical_spacing(&fused), reference, "{fused:?}");
            }
        }
    }

    #[test]
    fn test_spacing_inside_literals_is_kept() {
        assert_eq!(
            canonical_spacing(r#"Box< sizeof( "a  b" ) >"#),
            r#"Box<sizeof("a  b")>"#
        );
        assert!(!same_cpp_name(
            r#"Box<sizeof("a b")>"#,
            r#"Box<sizeof("ab")>"#
        ));
        assert!(!same_cpp_name("Box<' '>", "Box<''>"));
        assert!(same_cpp_name(r#"Box<R"x( a )x">"#, r#"Box< R"x( a )x" >"#));
        assert!(!same_cpp_name(r#"Box<R"x( a )x">"#, r#"Box<R"x(a)x">"#));
    }

    #[test]
    fn test_directive_spelling_spacing() {
        let spelling =
            DirectiveSpelling::new(" :: ns :: Box< A ,W > ".to_string()).expect("a name");
        assert_eq!(spelling.cpp(), "ns::Box<A, W>");
        assert_eq!(spelling.written(), " :: ns :: Box< A ,W > ");
        assert_eq!(spelling.to_string(), " :: ns :: Box< A ,W > ");
        let pattern = DirectiveSpelling::pattern("ns :: Widget".to_string()).expect("a name");
        assert_eq!(pattern.cpp(), "ns::Widget");
        for regex in ["ns::.* ", "a b|c", "ns :: W(x)"] {
            let pattern = DirectiveSpelling::pattern(regex.to_string()).expect("a pattern");
            assert_eq!(pattern.cpp(), regex);
        }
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
