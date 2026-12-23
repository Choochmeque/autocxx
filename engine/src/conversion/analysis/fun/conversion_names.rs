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

use crate::conversion::analysis::cv_type::Cv;
use crate::conversion::cpp_type::{
    clang_qualifiers, CppType, ExceptionSpec, FunctionType, GeneratedStyle, NamedType, Style,
    TemplateArg, Unestablished, Unwritable,
};
use crate::conversion::parse::{
    buried_restrict_part, uncarried_part, CppRefQualifier, UNCARRIED_REASON,
};
use crate::conversion::{generated_names, ConversionTarget};

use autocxx_parser::{cpp_tokens, CppToken as Token, Literals};

/// The words and punctuation of a C++ type's spelling, and whether anything
/// else was passed over: whitespace never counts, anything else does.
fn tokenize(spelling: &str) -> (Vec<Token<'_>>, bool) {
    let mut skipped = false;
    let tokens = cpp_tokens(spelling, Literals::Tokenized)
        .filter_map(|(_, token)| match token {
            Token::Other(_) | Token::Literal(_) => {
                skipped = true;
                None
            }
            Token::Word(_) | Token::Punct(_) => Some(token),
        })
        .collect();
    (tokens, skipped)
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
/// anything with a parenthesis or a bracket.
pub fn globally_qualified(spelling: &str) -> Option<String> {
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
            Token::Other(_) | Token::Literal(_) => return None,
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

/// What a name is made of in one type, in the order C++ writes it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Piece {
    Word(String),
    /// `::`.
    Scope,
    /// `<`.
    Open,
    /// `>`.
    Close,
    Pointer,
    Reference,
    RvalueReference,
}

/// The pieces of text the model keeps as text: an argument which is no
/// type, a type clang has no name for, a segment of a name.
fn text_pieces(text: &str, out: &mut Vec<Piece>) {
    out.extend(
        tokenize(text)
            .0
            .into_iter()
            .filter_map(|token| match token {
                Token::Word(word) => Some(Piece::Word(word.to_string())),
                Token::Punct("::") => Some(Piece::Scope),
                Token::Punct("<") => Some(Piece::Open),
                Token::Punct(">") => Some(Piece::Close),
                Token::Punct("*") => Some(Piece::Pointer),
                Token::Punct("&") => Some(Piece::Reference),
                Token::Punct("&&") => Some(Piece::RvalueReference),
                Token::Punct(_) | Token::Other(_) | Token::Literal(_) => None,
            }),
    );
}

fn cv_pieces(cv: Cv, out: &mut Vec<Piece>) {
    text_pieces(&clang_qualifiers(cv), out);
}

fn named_pieces(name: &NamedType, out: &mut Vec<Piece>) {
    if let Some(key) = name.class_key {
        out.push(Piece::Word(key.to_string()));
    }
    if let Some(outer) = &name.member_of {
        named_pieces(outer, out);
        out.push(Piece::Scope);
    }
    for (index, segment) in name.name.segments().enumerate() {
        if index > 0 {
            out.push(Piece::Scope);
        }
        text_pieces(segment, out);
    }
    if let Some(args) = &name.args {
        out.push(Piece::Open);
        for arg in args {
            match arg {
                TemplateArg::Type(ty) => type_pieces(ty, Vec::new(), out),
                TemplateArg::Unestablished(Unestablished::Name(name)) => named_pieces(name, out),
                other => text_pieces(&other.render(Style::CLANG), out),
            }
        }
        out.push(Piece::Close);
    }
}

/// What follows a function type's parameters.
fn function_suffix_pieces(function: &FunctionType, out: &mut Vec<Piece>) {
    for param in &function.params {
        type_pieces(param, Vec::new(), out);
    }
    if let Some(attribute) = function.calling_convention.clang_attribute() {
        text_pieces(&attribute, out);
    }
    cv_pieces(function.object_cv, out);
    match function.ref_qualifier {
        CppRefQualifier::None => {}
        CppRefQualifier::LValue => out.push(Piece::Reference),
        CppRefQualifier::RValue => out.push(Piece::RvalueReference),
    }
    let words: &[&str] = match function.exception {
        ExceptionSpec::None => &[],
        ExceptionSpec::Noexcept => &["noexcept"],
        ExceptionSpec::NoexceptTrue => &["noexcept", "true"],
        ExceptionSpec::NoexceptFalse => &["noexcept", "false"],
        ExceptionSpec::ThrowNothing => &["throw"],
    };
    out.extend(words.iter().map(|word| Piece::Word((*word).to_string())));
}

/// The pieces of `ty` around `declarator`, the pieces of the levels above
/// it: C++ writes a type inside out.
fn type_pieces(ty: &CppType, declarator: Vec<Piece>, out: &mut Vec<Piece>) {
    let around = |mut inner: Vec<Piece>, declarator: Vec<Piece>| {
        inner.extend(declarator);
        inner
    };
    match ty {
        CppType::Builtin { cv, builtin } => {
            cv_pieces(*cv, out);
            out.extend(
                builtin
                    .spelling()
                    .split(' ')
                    .map(|word| Piece::Word(word.to_string())),
            );
            out.extend(declarator);
        }
        CppType::Named { cv, name } => {
            cv_pieces(*cv, out);
            named_pieces(name, out);
            out.extend(declarator);
        }
        CppType::Pointer { cv, pointee } => {
            let mut inner = vec![Piece::Pointer];
            cv_pieces(*cv, &mut inner);
            type_pieces(pointee, around(inner, declarator), out);
        }
        CppType::LvalueReference(referent) => {
            type_pieces(referent, around(vec![Piece::Reference], declarator), out);
        }
        CppType::RvalueReference(referent) => {
            type_pieces(
                referent,
                around(vec![Piece::RvalueReference], declarator),
                out,
            );
        }
        CppType::MemberPointer { cv, class, pointee } => {
            let mut inner = Vec::new();
            named_pieces(class, &mut inner);
            inner.extend([Piece::Scope, Piece::Pointer]);
            cv_pieces(*cv, &mut inner);
            type_pieces(pointee, around(inner, declarator), out);
        }
        CppType::Array { element, size } => {
            let mut declarator = declarator;
            if let Some(size) = size {
                declarator.push(Piece::Word(size.to_string()));
            }
            type_pieces(element, declarator, out);
        }
        CppType::Function(function) => {
            let mut declarator = declarator;
            function_suffix_pieces(function, &mut declarator);
            type_pieces(&function.ret, declarator, out);
        }
        CppType::Unnameable(unnameable) => {
            cv_pieces(unnameable.cv, out);
            text_pieces(unnameable.spelling.as_str(), out);
            out.extend(declarator);
        }
        CppType::Extension { cv, kind, of } => {
            cv_pieces(*cv, out);
            out.push(Piece::Word(kind.keyword().to_string()));
            type_pieces(of, Vec::new(), out);
            out.extend(declarator);
        }
    }
}

/// A conversion function's target type as clang spelled it, where the
/// model reads it back as it was printed.
pub fn read_target(spelling: &str) -> Option<CppType> {
    CppType::parse_clang(spelling)
        .ok()
        .filter(|ty| ty.render(Style::CLANG) == spelling)
}

/// Why generated C++ cannot write a conversion function's target type
/// after `operator`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotAfterOperator {
    /// clang spelled it in a form the model does not read back.
    Unread,
    Unwritable(Unwritable),
    /// It has this part, which the conversion function's Rust return type
    /// cannot carry: see [`uncarried_part`] and [`buried_restrict_part`].
    Uncarried(String),
}

impl std::fmt::Display for NotAfterOperator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unread => f.write_str("clang spells it in a form autocxx does not read"),
            Self::Unwritable(unwritable) => write!(f, "{unwritable}"),
            Self::Uncarried(part) => write!(f, "it has `{part}`, {UNCARRIED_REASON}"),
        }
    }
}

/// The canonical target type `ty` as generated C++ writes it after
/// `operator`, every name in it from the global namespace
/// ([`GeneratedStyle::GLOBAL_CLANG`]): C++ looks the names in it up in the
/// receiver's class first, so a member of that class could otherwise stand
/// in for one.
///
/// # Errors
///
/// [`NotAfterOperator`] where `ty` is `None`, a target the model did not
/// read, where generated C++ cannot write it there, or where the Rust
/// return type cannot carry a part of it.
pub fn operator_spelling(ty: Option<&CppType>) -> Result<String, NotAfterOperator> {
    let ty = ty.ok_or(NotAfterOperator::Unread)?;
    let spelled = ty
        .try_render(GeneratedStyle::GLOBAL_CLANG)
        .map_err(NotAfterOperator::Unwritable)?;
    if let Some(part) = uncarried_part(ty).or_else(|| buried_restrict_part(ty)) {
        return Err(NotAfterOperator::Uncarried(part.render(Style::CLANG)));
    }
    Ok(spelled)
}

/// A canonical target type clang spelled `spelling` as generated C++ writes
/// it after `operator`, where it can: see [`operator_spelling`].
#[must_use]
pub fn operator_spelling_of(spelling: &str) -> Option<String> {
    operator_spelling(read_target(spelling).as_ref()).ok()
}

/// The pieces of a conversion function's target type as clang spelled it.
/// A text the model does not read back as it was printed is read by its
/// tokens, as a part of a type the model keeps as text is.
fn target_pieces(spelling: &str) -> Vec<Piece> {
    let mut out = Vec::new();
    match read_target(spelling) {
        Some(ty) => type_pieces(&ty, Vec::new(), &mut out),
        None => text_pieces(spelling, &mut out),
    }
    out
}

/// The name from the type's last name: outside any template argument list,
/// the words after the last `::`, cv-qualifiers left out.
#[cfg(test)]
fn short_name(spelling: &str) -> String {
    short_name_of(&target_pieces(spelling))
}

fn short_name_of(pieces: &[Piece]) -> String {
    let mut depth = 0usize;
    let mut words: Vec<&str> = Vec::new();
    for piece in pieces {
        match piece {
            Piece::Open => depth += 1,
            Piece::Close => depth = depth.saturating_sub(1),
            Piece::Scope if depth == 0 => words.clear(),
            Piece::Word(word) if depth == 0 && !is_cv(word) => words.push(word),
            _ => {}
        }
    }
    to_name(words)
}

/// The name from every word of the type, the levels which change the type
/// read as words too.
#[cfg(test)]
fn full_name(spelling: &str) -> String {
    full_name_of(&target_pieces(spelling))
}

fn full_name_of(pieces: &[Piece]) -> String {
    to_name(pieces.iter().filter_map(|piece| match piece {
        Piece::Word(word) => Some(word.as_str()),
        Piece::Pointer => Some("ptr"),
        Piece::Reference => Some("ref"),
        Piece::RvalueReference => Some("rvalue_ref"),
        Piece::Scope | Piece::Open | Piece::Close => None,
    }))
}

/// The name each of one class's conversion operators asks for, by the target
/// type's spelling. Declarations sharing a spelling share an entry.
pub(super) fn conversion_names<'a>(
    targets: impl IntoIterator<Item = &'a str>,
) -> HashMap<&'a str, String> {
    let mut spellings_by_short: HashMap<String, Vec<(&'a str, Vec<Piece>)>> = HashMap::new();
    for target in targets {
        let pieces = target_pieces(target);
        let spellings = spellings_by_short
            .entry(short_name_of(&pieces))
            .or_default();
        if !spellings.iter().any(|(spelling, _)| *spelling == target) {
            spellings.push((target, pieces));
        }
    }
    let mut names = HashMap::new();
    for (short, spellings) in spellings_by_short {
        let alone = spellings.len() == 1;
        for (spelling, pieces) in spellings {
            let name = if alone {
                short.clone()
            } else {
                full_name_of(&pieces)
            };
            names.insert(spelling, name);
        }
    }
    names
}

/// A spelling with no space beside punctuation, so that `const Unit &` and
/// `const Unit&` compare equal.
pub fn compact(spelling: &str) -> String {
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
pub fn conversion_function_names(target: &ConversionTarget) -> Vec<String> {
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
    use super::{
        compact, conversion_names, full_name, globally_qualified, operator_spelling_of, short_name,
        text_pieces, to_name, tokenize, type_pieces, Token,
    };
    use super::{operator_spelling, read_target, NotAfterOperator};
    use crate::conversion::cpp_type::Unwritable;
    use crate::conversion::cpp_type::{CppType, GeneratedStyle, Style};
    use crate::conversion::ConversionTarget;

    /// The name from the type's last name as the text spelling it reads.
    fn short_name_of_text(spelling: &str) -> String {
        let mut depth = 0usize;
        let mut words: Vec<&str> = Vec::new();
        for token in tokenize(spelling).0 {
            match token {
                Token::Punct("<") => depth += 1,
                Token::Punct(">") => depth = depth.saturating_sub(1),
                Token::Punct("::") if depth == 0 => words.clear(),
                Token::Word(word) if depth == 0 && !matches!(word, "const" | "volatile") => {
                    words.push(word);
                }
                _ => {}
            }
        }
        to_name(words)
    }

    /// The name from every word of the text spelling the type.
    fn full_name_of_text(spelling: &str) -> String {
        to_name(
            tokenize(spelling)
                .0
                .into_iter()
                .filter_map(|token| match token {
                    Token::Word(word) => Some(word),
                    Token::Punct("*") => Some("ptr"),
                    Token::Punct("&") => Some("ref"),
                    Token::Punct("&&") => Some("rvalue_ref"),
                    Token::Punct(_) | Token::Other(_) | Token::Literal(_) => None,
                }),
        )
    }

    /// Hard cases beside the corpus: cv pointers, references, nested
    /// templates, long builtins, hidden classes, anonymous namespaces, member
    /// pointers, function types and texts the model keeps or does not read.
    const HARD_CASES: &[&str] = &[
        "double",
        "unsigned long long",
        "const volatile unsigned long long",
        "unsigned __int128",
        "long double",
        "const char *const",
        "const char *const *",
        "volatile int *volatile *const",
        "int **",
        "int *&",
        "int *&&",
        "const ns::Unit &",
        "ns::Unit &&",
        "ns::Outer::Inner",
        "struct ns::Hidden",
        "struct Hidden *",
        "class Hidden &",
        "(anonymous namespace)::Unit",
        "a::(anonymous namespace)::Unit &",
        "std::map<std::string, std::vector<std::pair<int, ns::Unit *>>>",
        "ns::Box<ns::Unit, 3>::Inner *",
        "std::pair<a::B, c::D>::first_type",
        "ns::Box<-1>",
        "ns::Box<'a'>",
        "ns::Box<(ns::E)1>",
        "ns::Box<3UL, true>",
        "ns::Box<nullptr>",
        "ns::Box<&ns::v>",
        "ns::Box<sizeof(int) + 1>",
        "std::function<void (int)>",
        "std::array<int, 3>",
        "int ns::C::*",
        "const ns::A ns::C::*&",
        "int (*)(int)",
        "void (*)(ns::A)",
        "void (ns::C::*)(int) const &&",
        "int (&)[3]",
        "int (*)() noexcept",
        "type-parameter-0-0",
        "type-parameter-0-0 &",
        "const type-parameter-0-1 *",
        "decltype(x)",
        "int *__restrict",
        "ns::Box<ns::A>",
        "ns::Box<n>",
        "ns::Box<3>",
        "ns::Box<ns::A, 3, 'b'>",
        "ns::Box<L'a'>",
        "ns::Box<(signed char)'a'>",
        "a::B::C<a::D>::E",
        "Weird__name_",
        "__int128",
        "",
    ];

    fn corpus() -> impl Iterator<Item = &'static str> {
        include_str!("../../clang_type_corpus.txt")
            .lines()
            .filter_map(|line| line.split_once('\t').map(|(_, text)| text))
    }

    /// A name made from a target's structure is the name its text gave.
    #[test]
    fn names_from_structure_are_the_names_from_text() {
        let mut count = 0;
        for text in corpus().chain(HARD_CASES.iter().copied()) {
            assert_eq!(short_name(text), short_name_of_text(text), "{text}");
            assert_eq!(full_name(text), full_name_of_text(text), "{text}");
            count += 1;
        }
        assert!(count > 800, "{count} texts");
    }

    /// The structure of every text read back as clang printed it gives its
    /// words in the order the text has them: the names above come from the
    /// structure, not from the text read as text.
    #[test]
    fn structure_gives_the_words_in_clang_s_order() {
        let mut structured = 0;
        for text in corpus().chain(HARD_CASES.iter().copied()) {
            let Ok(ty) = CppType::parse_clang(text) else {
                continue;
            };
            if ty.render(Style::CLANG) != text {
                continue;
            }
            let mut from_structure = Vec::new();
            type_pieces(&ty, Vec::new(), &mut from_structure);
            let mut from_text = Vec::new();
            text_pieces(text, &mut from_text);
            assert_eq!(from_structure, from_text, "{text}");
            structured += 1;
        }
        assert!(structured > 600, "{structured} texts read as structure");
    }

    /// The hard cases which are read as structure, so the test above
    /// covers their walk.
    #[test]
    fn hard_cases_read_as_structure() {
        let unread: Vec<&str> = HARD_CASES
            .iter()
            .copied()
            .filter(|text| {
                CppType::parse_clang(text).map_or(true, |ty| ty.render(Style::CLANG) != *text)
            })
            .collect();
        assert_eq!(unread, [""]);
    }

    /// Where the spelling after `operator` made from the structure differs
    /// from the one the text gave, each with the old and the new spelling.
    #[test]
    fn operator_spellings_which_changed() {
        let clang_texts = include_str!("../../clang_type_corpus.txt")
            .lines()
            .filter_map(|line| line.strip_prefix("clang\t"));
        let changed: Vec<(&str, Option<String>, Option<String>)> = clang_texts
            .chain(HARD_CASES.iter().copied())
            .filter_map(|text| {
                let old = globally_qualified(text);
                let new = operator_spelling_of(text);
                (old != new).then_some((text, old, new))
            })
            .collect();
        let expected: Vec<(&str, Option<&str>, Option<&str>)> = vec![
            ("char **", Some("char * *"), Some("char **")),
            (
                "const char **",
                Some("const char * *"),
                Some("const char **"),
            ),
            (
                "std::allocator<std::pair<const int, struct A>>",
                Some("::std::allocator< ::std::pair<const int, ::struct ::A>>"),
                Some("::std::allocator< ::std::pair<const int, struct ::A>>"),
            ),
            (
                "std::allocator<std::pair<const int, struct Kept>>",
                Some("::std::allocator< ::std::pair<const int, ::struct ::Kept>>"),
                Some("::std::allocator< ::std::pair<const int, struct ::Kept>>"),
            ),
            (
                "std::allocator<std::pair<const int, struct o4::V>>",
                Some("::std::allocator< ::std::pair<const int, ::struct ::o4::V>>"),
                Some("::std::allocator< ::std::pair<const int, struct ::o4::V>>"),
            ),
            (
                "std::allocator<std::pair<const int, struct outer::B>>",
                Some("::std::allocator< ::std::pair<const int, ::struct ::outer::B>>"),
                Some("::std::allocator< ::std::pair<const int, struct ::outer::B>>"),
            ),
            (
                "std::function<void ()>",
                None,
                Some("::std::function<void ()>"),
            ),
            (
                "std::integral_constant<bool, -1>",
                None,
                Some("::std::integral_constant<bool, -1>"),
            ),
            (
                "std::pair<const int, struct A>",
                Some("::std::pair<const int, ::struct ::A>"),
                Some("::std::pair<const int, struct ::A>"),
            ),
            (
                "std::pair<const int, struct Kept>",
                Some("::std::pair<const int, ::struct ::Kept>"),
                Some("::std::pair<const int, struct ::Kept>"),
            ),
            (
                "std::pair<const int, struct o4::V>",
                Some("::std::pair<const int, ::struct ::o4::V>"),
                Some("::std::pair<const int, struct ::o4::V>"),
            ),
            (
                "std::pair<const int, struct outer::B>",
                Some("::std::pair<const int, ::struct ::outer::B>"),
                Some("::std::pair<const int, struct ::outer::B>"),
            ),
            ("struct A", Some("::struct ::A"), Some("struct ::A")),
            (
                "struct Kept",
                Some("::struct ::Kept"),
                Some("struct ::Kept"),
            ),
            (
                "struct o4::V",
                Some("::struct ::o4::V"),
                Some("struct ::o4::V"),
            ),
            (
                "struct outer::B",
                Some("::struct ::outer::B"),
                Some("struct ::outer::B"),
            ),
            (
                "unsigned int *const",
                Some("unsigned int * const"),
                Some("unsigned int *const"),
            ),
            ("int *__restrict *", Some("int * __restrict *"), None),
            ("int **__restrict *", Some("int * * __restrict *"), None),
            ("int *__restrict &", Some("int * __restrict &"), None),
            ("int *__restrict &&", Some("int * __restrict &&"), None),
            (
                "int *const volatile __restrict *",
                Some("int * const volatile __restrict *"),
                None,
            ),
            (
                "int *const __restrict",
                Some("int * const __restrict"),
                Some("int *const __restrict"),
            ),
            (
                "int *volatile __restrict",
                Some("int * volatile __restrict"),
                Some("int *volatile __restrict"),
            ),
            ("int S::*__restrict", Some("int ::S:: * __restrict"), None),
            (
                "const __restrict IP *",
                Some("const __restrict ::IP *"),
                None,
            ),
            (
                "W<int *__restrict *>",
                Some("::W<int * __restrict *>"),
                Some("::W<int *__restrict *>"),
            ),
            (
                "std::function<void (int *__restrict **)>",
                None,
                Some("::std::function<void (int *__restrict **)>"),
            ),
            (
                "std::function<void (int **__restrict *)>",
                None,
                Some("::std::function<void (int **__restrict *)>"),
            ),
            ("_Complex float", Some("::_Complex float"), None),
            ("_Complex double", Some("::_Complex double"), None),
            ("_Complex long double", Some("::_Complex long double"), None),
            ("_Complex int", Some("::_Complex int"), None),
            (
                "const _Complex double *",
                Some("const ::_Complex double *"),
                None,
            ),
            (
                "volatile _Complex float *const",
                Some("volatile ::_Complex float * const"),
                None,
            ),
            (
                "_Complex float *const",
                Some("::_Complex float * const"),
                None,
            ),
            ("W<_Complex double>", Some("::W< ::_Complex double>"), None),
            (
                "const char *const",
                Some("const char * const"),
                Some("const char *const"),
            ),
            (
                "const char *const *",
                Some("const char * const *"),
                Some("const char *const *"),
            ),
            (
                "volatile int *volatile *const",
                Some("volatile int * volatile * const"),
                Some("volatile int *volatile *const"),
            ),
            ("int **", Some("int * *"), Some("int **")),
            ("int *&", Some("int * &"), Some("int *&")),
            ("int *&&", Some("int * &&"), Some("int *&&")),
            (
                "struct ns::Hidden",
                Some("::struct ::ns::Hidden"),
                Some("struct ::ns::Hidden"),
            ),
            (
                "struct Hidden *",
                Some("::struct ::Hidden *"),
                Some("struct ::Hidden *"),
            ),
            (
                "class Hidden &",
                Some("::class ::Hidden &"),
                Some("class ::Hidden &"),
            ),
            ("ns::Box<-1>", None, Some("::ns::Box<-1>")),
            ("ns::Box<'a'>", None, Some("::ns::Box<'a'>")),
            ("ns::Box<(ns::E)1>", None, Some("::ns::Box<(::ns::E)1>")),
            (
                "ns::Box<nullptr>",
                Some("::ns::Box< ::nullptr>"),
                Some("::ns::Box<nullptr>"),
            ),
            (
                "ns::Box<&ns::v>",
                Some("::ns::Box<& ::ns::v>"),
                Some("::ns::Box<&::ns::v>"),
            ),
            (
                "std::function<void (int)>",
                None,
                Some("::std::function<void (int)>"),
            ),
            (
                "int ns::C::*",
                Some("int ::ns::C:: *"),
                Some("int ::ns::C::*"),
            ),
            (
                "const ns::A ns::C::*&",
                Some("const ::ns::A ::ns::C:: * &"),
                Some("::ns::A const ::ns::C::*&"),
            ),
            (
                "int *__restrict",
                Some("int * __restrict"),
                Some("int *__restrict"),
            ),
            (
                "ns::Box<ns::A, 3, 'b'>",
                None,
                Some("::ns::Box< ::ns::A, 3, 'b'>"),
            ),
            ("ns::Box<L'a'>", None, Some("::ns::Box<L'a'>")),
            (
                "ns::Box<(signed char)'a'>",
                None,
                Some("::ns::Box<(signed char)'a'>"),
            ),
        ];
        let expected: Vec<(&str, Option<String>, Option<String>)> = expected
            .into_iter()
            .map(|(text, old, new)| (text, old.map(str::to_string), new.map(str::to_string)))
            .collect();
        assert_eq!(changed, expected);
    }

    #[test]
    fn a_target_is_read_where_it_is_made() {
        let target = ConversionTarget::new("Alias".to_string(), "const ns::Unit &".to_string());
        assert_eq!(
            target
                .canonical_type
                .and_then(|ty| ty.try_render(GeneratedStyle::GLOBAL_CLANG).ok()),
            Some("const ::ns::Unit &".to_string())
        );
        let unread = ConversionTarget::new("P".to_string(), "__vector float".to_string());
        assert!(unread.canonical_type.is_none());
        assert_eq!(unread.operator_spelling(), Err(NotAfterOperator::Unread));
    }

    /// Why a target cannot follow `operator`, for each reason.
    #[test]
    fn targets_which_cannot_follow_operator() {
        let reason = |text: &str| operator_spelling(read_target(text).as_ref()).err();
        assert_eq!(reason("__vector float"), Some(NotAfterOperator::Unread));
        assert_eq!(
            reason("const _Atomic(int *) *"),
            Some(NotAfterOperator::Uncarried(
                "const _Atomic(int *)".to_string()
            ))
        );
        assert_eq!(
            reason("__attribute__((address_space(1))) int *"),
            Some(NotAfterOperator::Uncarried(
                "__attribute__((address_space(1))) int".to_string()
            ))
        );
        assert_eq!(reason("int *__restrict"), None);
        assert_eq!(
            reason("int *__restrict *"),
            Some(NotAfterOperator::Uncarried("int *__restrict".to_string()))
        );
        assert_eq!(
            reason("int *__restrict &"),
            Some(NotAfterOperator::Uncarried("int *__restrict".to_string()))
        );
        for text in [
            "int (*)(int)",
            "int (&)[3]",
            "int (ns::C::*)() const",
            "ns::A ns::C::*",
            "ns::Box<1> ns::C::*",
        ] {
            assert_eq!(
                reason(text),
                Some(NotAfterOperator::Unwritable(Unwritable::NeedsParentheses)),
                "{text}"
            );
        }
        assert_eq!(
            reason("ns::Box<'\\xff'>"),
            Some(NotAfterOperator::Unwritable(Unwritable::UnestablishedType(
                "'\\xff'".to_string()
            )))
        );
        assert_eq!(
            reason("ns::Box<sizeof(int) + 1>"),
            Some(NotAfterOperator::Unwritable(Unwritable::Opaque(
                "sizeof(int) + 1".to_string()
            )))
        );
        assert!(matches!(
            reason("type-parameter-0-0 &"),
            Some(NotAfterOperator::Unwritable(Unwritable::Unnameable(_)))
        ));
        assert!(matches!(
            reason("(anonymous namespace)::Unit &"),
            Some(NotAfterOperator::Unwritable(
                Unwritable::AnonymousNamespace(_)
            ))
        ));
        assert_eq!(reason("const ns::Unit &"), None);
    }

    /// What generated C++ writes after `operator` where clang's text puts
    /// a declarator in parentheses or a value the target's text does not
    /// type.
    #[test]
    fn targets_written_after_operator() {
        for (text, written) in [
            ("int ns::C::*", "int ::ns::C::*"),
            ("const int ns::C::*", "const int ::ns::C::*"),
            ("ns::R *ns::C::*", "::ns::R *::ns::C::*"),
            ("const ns::R ns::C::*", "::ns::R const ::ns::C::*"),
            ("int ns::C::*const &", "int ::ns::C::*const &"),
            (
                "ns::Box<-9223372036854775808>",
                "::ns::Box<(-9223372036854775807 - 1)>",
            ),
        ] {
            assert_eq!(
                operator_spelling(read_target(text).as_ref()).as_deref(),
                Ok(written),
                "{text}"
            );
        }
    }

    #[test]
    fn hard_cases_names() {
        assert_eq!(
            short_name("const volatile unsigned long long"),
            "to_unsigned_long_long"
        );
        assert_eq!(
            full_name("volatile int *volatile *const"),
            "to_volatile_int_ptr_volatile_ptr_const"
        );
        assert_eq!(short_name("struct ns::Hidden"), "to_Hidden");
        assert_eq!(short_name("struct Hidden *"), "to_struct_Hidden");
        assert_eq!(short_name("(anonymous namespace)::Unit"), "to_Unit");
        assert_eq!(
            full_name("(anonymous namespace)::Unit"),
            "to_anonymous_namespace_Unit"
        );
        assert_eq!(
            short_name("std::pair<a::B, c::D>::first_type"),
            "to_first_type"
        );
        assert_eq!(full_name("ns::Box<&ns::v>"), "to_ns_Box_ref_ns_v");
        assert_eq!(short_name("int ns::C::*"), "to");
        assert_eq!(short_name("type-parameter-0-0 &"), "to_type_parameter_0_0");
        assert_eq!(full_name("int (&)[3]"), "to_int_ref_3");
    }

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
