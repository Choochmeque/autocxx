// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! A C++ type as a structure: what each level of it is, the names in it and
//! their template arguments.
//!
//! A [`CppType`] is spelled by [`CppType::render`] in a [`Style`] of text
//! clang or bindgen printed, and into generated C++ by
//! [`CppType::try_render`] in a [`GeneratedStyle`], which refuses what C++
//! cannot name there. Every name in it is a [`CppName`],
//! written by that type's renderers, and the qualifiers of each level are a
//! [`Cv`].
//!
//! Text does not always say what it names. A scope read from text, `a::` in
//! `a::B`, may be a namespace or a class: [`ScopeKind::Unestablished`]. A
//! template argument read from text may be a type or an entity, and an
//! integer may be of any integral type the template's parameter gives it:
//! [`TemplateArg::Unestablished`]. Neither is guessed.

use super::analysis::cv_type::Cv;
use super::calling_convention::CallingConvention;
#[cfg(doc)]
use super::cpp_name::ScopeKind;
use super::cpp_name::{ClangSpelling, CppName, NamePosition, Render};
use super::parse::CppRefQualifier;

/// A C++ type.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CppType {
    Builtin {
        cv: Cv,
        builtin: Builtin,
    },
    Named {
        cv: Cv,
        name: Box<NamedType>,
    },
    Pointer {
        cv: Cv,
        pointee: Box<Self>,
    },
    LvalueReference(Box<Self>),
    RvalueReference(Box<Self>),
    /// An array of `element`: `size` elements, or of unknown bound for
    /// `None`. A qualifier of the array is its element's.
    Array {
        element: Box<Self>,
        size: Option<u64>,
    },
    Function(Box<FunctionType>),
    /// A pointer to a member of `class` of type `pointee`: `int C::*`, or
    /// `int (C::*)(int) const` for a member function.
    MemberPointer {
        cv: Cv,
        class: Box<NamedType>,
        pointee: Box<Self>,
    },
    Unnameable(Unnameable),
    /// A type one of clang's extensions to C++ builds from `of`.
    Extension {
        cv: Cv,
        kind: Extension,
        of: Box<Self>,
    },
}

/// What a [`CppType::Extension`] makes of the type it is built from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Extension {
    /// `_Complex float`, of a fundamental type.
    Complex,
    /// `_Atomic(int)`.
    Atomic,
}

impl Extension {
    /// The keyword clang writes the extension with.
    #[must_use]
    pub const fn keyword(self) -> &'static str {
        match self {
            Self::Complex => "_Complex",
            Self::Atomic => "_Atomic",
        }
    }
}

/// A fundamental type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Builtin {
    Void,
    Bool,
    Char,
    SignedChar,
    UnsignedChar,
    WChar,
    Char8,
    Char16,
    Char32,
    Short,
    UnsignedShort,
    Int,
    UnsignedInt,
    Long,
    UnsignedLong,
    LongLong,
    UnsignedLongLong,
    Int128,
    UnsignedInt128,
    Float,
    Double,
    LongDouble,
    Float16,
    Float128,
    Half,
    BFloat16,
}

impl Builtin {
    /// Every fundamental type.
    pub const ALL: [Self; 26] = [
        Self::Void,
        Self::Bool,
        Self::Char,
        Self::SignedChar,
        Self::UnsignedChar,
        Self::WChar,
        Self::Char8,
        Self::Char16,
        Self::Char32,
        Self::Short,
        Self::UnsignedShort,
        Self::Int,
        Self::UnsignedInt,
        Self::Long,
        Self::UnsignedLong,
        Self::LongLong,
        Self::UnsignedLongLong,
        Self::Int128,
        Self::UnsignedInt128,
        Self::Float,
        Self::Double,
        Self::LongDouble,
        Self::Float16,
        Self::Float128,
        Self::Half,
        Self::BFloat16,
    ];

    /// The type as clang spells it.
    #[must_use]
    pub const fn spelling(self) -> &'static str {
        match self {
            Self::Void => "void",
            Self::Bool => "bool",
            Self::Char => "char",
            Self::SignedChar => "signed char",
            Self::UnsignedChar => "unsigned char",
            Self::WChar => "wchar_t",
            Self::Char8 => "char8_t",
            Self::Char16 => "char16_t",
            Self::Char32 => "char32_t",
            Self::Short => "short",
            Self::UnsignedShort => "unsigned short",
            Self::Int => "int",
            Self::UnsignedInt => "unsigned int",
            Self::Long => "long",
            Self::UnsignedLong => "unsigned long",
            Self::LongLong => "long long",
            Self::UnsignedLongLong => "unsigned long long",
            Self::Int128 => "__int128",
            Self::UnsignedInt128 => "unsigned __int128",
            Self::Float => "float",
            Self::Double => "double",
            Self::LongDouble => "long double",
            Self::Float16 => "_Float16",
            Self::Float128 => "__float128",
            Self::Half => "__fp16",
            Self::BFloat16 => "__bf16",
        }
    }

    /// The type clang spells `spelling`.
    #[must_use]
    pub fn from_spelling(spelling: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|builtin| builtin.spelling() == spelling)
    }

    /// The type `text` spells in any of C++'s spellings of it: `signed`,
    /// `long int` and `int long` are `int` and `long`.
    #[must_use]
    pub fn named(text: &str) -> Option<Self> {
        let wanted = specifiers(text);
        Self::ALL
            .into_iter()
            .find(|builtin| specifiers(builtin.spelling()) == wanted)
    }

    /// The type of an integer literal with the suffix `suffix`.
    #[must_use]
    pub fn of_literal_suffix(suffix: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|builtin| builtin.literal_suffix() == Some(suffix))
    }

    /// The type whose character literals clang writes with `prefix`: `L`,
    /// `u8`, `u` or `U`.
    #[must_use]
    pub fn of_character_prefix(prefix: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|builtin| {
            builtin
                .character()
                .is_some_and(|(own, byte)| !byte && own == prefix)
        })
    }

    /// Whether `value` is one of this type's on some target autocxx
    /// supports: `long` at its widest, `char` of either signedness.
    #[must_use]
    pub fn holds(self, value: i128) -> bool {
        let (min, max) = match self {
            Self::Bool => (0, 1),
            Self::Char => (i128::from(i8::MIN), i128::from(u8::MAX)),
            Self::SignedChar => (i128::from(i8::MIN), i128::from(i8::MAX)),
            Self::UnsignedChar | Self::Char8 => (0, i128::from(u8::MAX)),
            Self::WChar => (i128::from(i32::MIN), i128::from(u32::MAX)),
            Self::Char16 | Self::UnsignedShort => (0, i128::from(u16::MAX)),
            Self::Char32 | Self::UnsignedInt => (0, i128::from(u32::MAX)),
            Self::Short => (i128::from(i16::MIN), i128::from(i16::MAX)),
            Self::Int => (i128::from(i32::MIN), i128::from(i32::MAX)),
            Self::Long | Self::LongLong => (i128::from(i64::MIN), i128::from(i64::MAX)),
            Self::UnsignedLong | Self::UnsignedLongLong => (0, i128::from(u64::MAX)),
            Self::Int128 => (i128::MIN, i128::MAX),
            Self::UnsignedInt128 => (0, i128::MAX),
            Self::Void
            | Self::Float
            | Self::Double
            | Self::LongDouble
            | Self::Float16
            | Self::Float128
            | Self::Half
            | Self::BFloat16 => return false,
        };
        (min..=max).contains(&value)
    }

    /// The suffix of an integer literal of this type, where C++ has one.
    const fn literal_suffix(self) -> Option<&'static str> {
        match self {
            Self::Int => Some(""),
            Self::UnsignedInt => Some("U"),
            Self::Long => Some("L"),
            Self::UnsignedLong => Some("UL"),
            Self::LongLong => Some("LL"),
            Self::UnsignedLongLong => Some("ULL"),
            _ => None,
        }
    }

    /// How clang writes a value of this type as a character literal: the
    /// prefix or cast before it, and whether it is one byte.
    const fn character(self) -> Option<(&'static str, bool)> {
        match self {
            Self::Char => Some(("", true)),
            Self::SignedChar => Some(("(signed char)", true)),
            Self::UnsignedChar => Some(("(unsigned char)", true)),
            Self::WChar => Some(("L", false)),
            Self::Char8 => Some(("u8", false)),
            Self::Char16 => Some(("u", false)),
            Self::Char32 => Some(("U", false)),
            _ => None,
        }
    }
}

/// The escapes clang writes in a character literal, by the character.
const ESCAPES: [(u32, char); 9] = [
    (0x5c, '\\'),
    (0x27, '\''),
    (0x07, 'a'),
    (0x08, 'b'),
    (0x0c, 'f'),
    (0x0a, 'n'),
    (0x0d, 'r'),
    (0x09, 't'),
    (0x0b, 'v'),
];

/// The character literal clang writes for `code`, without its prefix.
fn character_literal(code: u32) -> String {
    if let Some((_, escape)) = ESCAPES.iter().find(|(own, _)| *own == code) {
        return format!("'\\{escape}'");
    }
    match char::from_u32(code) {
        Some(c) if (0x20..0x7f).contains(&code) => format!("'{c}'"),
        _ if code < 0x100 => format!("'\\x{code:02x}'"),
        _ if code <= 0xffff => format!("'\\u{code:04x}'"),
        _ => format!("'\\U{code:08x}'"),
    }
}

/// The code of the character literal `text`, quotes included and prefix
/// excluded, in the forms [`character_literal`] writes.
#[must_use]
pub fn read_character_literal(text: &str) -> Option<u32> {
    let body = text.strip_prefix('\'')?.strip_suffix('\'')?;
    let Some(escaped) = body.strip_prefix('\\') else {
        let mut chars = body.chars();
        return match (chars.next(), chars.next()) {
            (Some(c), None) if (' '..='~').contains(&c) && !matches!(c, '\'' | '\\') => {
                Some(u32::from(c))
            }
            _ => None,
        };
    };
    let mut chars = escaped.chars();
    let letter = chars.next()?;
    let digits = chars.as_str();
    let width = match letter {
        'x' => 2,
        'u' => 4,
        'U' => 8,
        _ => {
            return ESCAPES
                .iter()
                .find(|(_, escape)| *escape == letter && digits.is_empty())
                .map(|(code, _)| *code);
        }
    };
    if digits.len() != width || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok()
}

/// The code clang writes for `value` of a character type: its low byte for
/// a one-byte type, its low 32 bits otherwise.
fn character_code(value: i128, byte: bool) -> u32 {
    let mask = if byte { 0xff } else { 0xffff_ffff };
    u32::try_from(value & mask).unwrap_or_default()
}

/// `value` as an integer literal C++ reads back as that value of the type
/// with literal suffix `suffix`. The minimum of a 32 or 64-bit signed type
/// is `(-max - 1)`, its magnitude being no literal of that type. `None` for
/// a value no literal of the type holds.
fn integer_literal(value: i128, suffix: &str) -> Option<String> {
    if suffix.starts_with('U') {
        return u64::try_from(value)
            .is_ok()
            .then(|| format!("{value}{suffix}"));
    }
    if value >= 0 {
        return i64::try_from(value)
            .is_ok()
            .then(|| format!("{value}{suffix}"));
    }
    let magnitude = value.checked_neg()?;
    if magnitude == 1 << 31 || magnitude == 1 << 63 {
        Some(format!("(-{}{suffix} - 1)", magnitude - 1))
    } else {
        (magnitude < 1 << 63).then(|| format!("{value}{suffix}"))
    }
}

/// A class, enum or typedef by name, with its template arguments.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct NamedType {
    /// The specialization this is a member of, `std::pair<A, B>` for
    /// `std::pair<A, B>::first_type`: `name` then holds the scopes after it.
    pub member_of: Option<Box<Self>>,
    pub name: CppName,
    /// `None` for a name which is no specialization; `Some` of none for
    /// `T<>`.
    pub args: Option<Vec<TemplateArg>>,
    /// The class-key written before the name: `struct ns::A`. A hidden
    /// [`CppName`] brings its own where generated C++ needs one.
    pub class_key: Option<&'static str>,
}

impl NamedType {
    fn write(&self, out: &mut String, style: Writing) {
        if let Some(key) = self.class_key {
            out.push_str(key);
            out.push(' ');
        }
        match &self.member_of {
            Some(outer) => {
                outer.write(out, style.scope());
                out.push_str("::");
                out.push_str(&self.name.written());
            }
            None => out.push_str(&self.name.render(style.names)),
        }
        if let Some(args) = &self.args {
            write_arguments(out, args, style.nested());
        }
    }
}

/// One argument of a template specialization.
///
/// Its equality and hash are those of the entity it names, so a
/// specialization's arguments identify it. A parameter pack's arguments are
/// its elements, each in its place, which is how C++ writes the
/// specialization: `std::tuple<int, long>` is one key however its arguments
/// were grouped. An [`Unestablished`] argument is equal only to the same
/// reading of text.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TemplateArg {
    Type(CppType),
    /// A value of an integral or enumeration type `ty`: `3`, `3UL`, `true`,
    /// `'a'`, `(ns::E)1`.
    Integral {
        value: i128,
        ty: CppType,
    },
    NullPtr,
    /// An entity, for a parameter of reference type, or its address for one
    /// of pointer type: `&ns::v`.
    Declaration {
        name: CppName,
        address: bool,
    },
    /// An argument which is none of the above, such as a value-dependent
    /// expression, as clang printed it.
    Opaque(ClangSpelling),
    /// An argument read from text which does not say which of the above it
    /// is.
    Unestablished(Unestablished),
}

/// A template argument read from text which does not establish its kind or
/// type: clang prints an argument without its type where the template's
/// parameter gives it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Unestablished {
    /// An integer of an integral type the text does not give: `3`.
    Value(i128),
    /// A character literal, of `char`, `signed char` or `unsigned char`:
    /// `'a'`, by its code.
    Character(u32),
    /// A name, of a type or of an entity: `n` in `T<n>`.
    Name(NamedType),
}

impl Unestablished {
    /// The argument as clang printed it.
    fn clang(&self) -> String {
        match self {
            Self::Value(value) => value.to_string(),
            Self::Character(code) => character_literal(*code),
            Self::Name(name) => {
                let mut out = String::new();
                name.write(&mut out, Style::CLANG.into());
                out
            }
        }
    }

    /// The value or character in generated C++: a 64-bit integer as an
    /// integer literal C++ reads back as that value, a character below 0x80
    /// as clang's literal. Both are right for every integral parameter.
    /// `None` otherwise: a character from 0x80 is a negative `char` on some
    /// targets.
    ///
    /// An integer is wrong for an enum parameter, where clang's canonical
    /// text drops the cast of a value with no enumerator, `Q<-2>` for
    /// `Q<(E)-2>`; it is still written, as every text path writes it.
    fn cpp(&self) -> Option<String> {
        match self {
            Self::Value(value) => {
                integer_literal(*value, "").or_else(|| integer_literal(*value, "ULL"))
            }
            Self::Character(code) => (*code < 0x80).then(|| character_literal(*code)),
            Self::Name(_) => None,
        }
    }
}

impl TemplateArg {
    /// The argument written in `style`.
    #[must_use]
    pub fn render(&self, style: Style) -> String {
        let mut out = String::new();
        self.write(&mut out, style.into());
        out
    }

    fn write(&self, out: &mut String, style: Writing) {
        match self {
            Self::Type(ty) => out.push_str(&ty.declare("", style)),
            Self::Integral { value, ty } => out.push_str(&integral(*value, ty, style)),
            Self::NullPtr => out.push_str("nullptr"),
            Self::Declaration { name, address } => {
                if *address {
                    out.push('&');
                }
                out.push_str(&name.render(style.names));
            }
            Self::Opaque(spelling) => out.push_str(spelling.as_str()),
            Self::Unestablished(arg @ (Unestablished::Value(_) | Unestablished::Character(_))) => {
                let generated = match style.names {
                    Render::Cpp(_) => arg.cpp(),
                    Render::Written => None,
                };
                out.push_str(&generated.unwrap_or_else(|| arg.clang()));
            }
            Self::Unestablished(Unestablished::Name(name)) => name.write(out, style),
        }
    }
}

/// An integral template argument: in clang's text as clang prints one, by a
/// literal of its type where C++ has one, otherwise cast to its type; in
/// generated C++ by text C++ reads back as that value of that type.
fn integral(value: i128, ty: &CppType, style: Writing) -> String {
    match style.names {
        Render::Cpp(_) => {
            cpp_integral(value, ty, style).unwrap_or_else(|| clang_integral(value, ty, style))
        }
        Render::Written => clang_integral(value, ty, style),
    }
}

fn clang_integral(value: i128, ty: &CppType, style: Writing) -> String {
    if let CppType::Builtin { builtin, .. } = ty {
        if *builtin == Builtin::Bool {
            return bool_literal(value).to_string();
        }
        if let Some((prefix, byte)) = builtin.character() {
            return format!("{prefix}{}", character_literal(character_code(value, byte)));
        }
        if let Some(suffix) = builtin.literal_suffix() {
            return format!("{value}{suffix}");
        }
    }
    format!("({}){value}", ty.declare("", style))
}

/// `None` for a value no 64-bit literal holds.
fn cpp_integral(value: i128, ty: &CppType, style: Writing) -> Option<String> {
    if let CppType::Builtin { builtin, .. } = ty {
        if *builtin == Builtin::Bool {
            return Some(bool_literal(value).to_string());
        }
        if let Some((prefix, byte)) = builtin.character() {
            if byte || (0..0x80).contains(&value) {
                let code = character_code(value, byte);
                return Some(format!("{prefix}{}", character_literal(code)));
            }
        } else if let Some(suffix) = builtin.literal_suffix() {
            return integer_literal(value, suffix);
        }
    }
    let literal = integer_literal(value, "").or_else(|| integer_literal(value, "ULL"))?;
    Some(format!("({}){literal}", ty.declare("", style)))
}

const fn bool_literal(value: i128) -> &'static str {
    if value == 0 {
        "false"
    } else {
        "true"
    }
}

/// A function type.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FunctionType {
    pub ret: CppType,
    pub params: Vec<CppType>,
    /// Whether it ends in `...`.
    pub variadic: bool,
    /// The qualifiers of the object a member function is called on:
    /// `int () const`.
    pub object_cv: Cv,
    pub ref_qualifier: CppRefQualifier,
    pub exception: ExceptionSpec,
    pub calling_convention: CallingConvention,
}

impl FunctionType {
    /// What follows the declarator: the parameters and what is said after
    /// them.
    fn suffix(&self, style: Writing) -> String {
        let mut out = String::from("(");
        let params = self
            .params
            .iter()
            .map(|param| param.declare("", style.nested()));
        out.push_str(&params.collect::<Vec<_>>().join(", "));
        if self.variadic {
            out.push_str(if self.params.is_empty() {
                "..."
            } else {
                ", ..."
            });
        }
        out.push(')');
        if let Some(attribute) = self.calling_convention.clang_attribute() {
            out.push(' ');
            out.push_str(&attribute);
        }
        let cv = cv_words(self.object_cv, Layout::Clang);
        if !cv.is_empty() {
            out.push(' ');
            out.push_str(&cv);
        }
        match self.ref_qualifier {
            CppRefQualifier::None => {}
            CppRefQualifier::LValue => out.push_str(" &"),
            CppRefQualifier::RValue => out.push_str(" &&"),
        }
        out.push_str(self.exception.spelling());
        out
    }
}

/// A function type's exception specification as it is written. `noexcept`
/// and `noexcept(true)` are one type, written two ways.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExceptionSpec {
    None,
    Noexcept,
    NoexceptTrue,
    NoexceptFalse,
    /// `throw()`.
    ThrowNothing,
}

impl ExceptionSpec {
    /// The text after the parameters, with its leading space.
    const fn spelling(self) -> &'static str {
        match self {
            Self::None => "",
            Self::Noexcept => " noexcept",
            Self::NoexceptTrue => " noexcept(true)",
            Self::NoexceptFalse => " noexcept(false)",
            Self::ThrowNothing => " throw()",
        }
    }
}

/// A type no C++ outside the declaration can name, with clang's spelling.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Unnameable {
    pub cv: Cv,
    pub reason: UnnameableReason,
    pub spelling: ClangSpelling,
}

/// Why a type has no name C++ can write elsewhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnnameableReason {
    /// A lambda's closure type: `(lambda at a.h:3:5)`.
    Lambda,
    /// A class or enum declared without a name: `(unnamed struct at a.h:1:1)`.
    Unnamed,
    /// A template parameter of a template not instantiated:
    /// `type-parameter-0-0`.
    TemplateParameter,
    /// `decltype(...)`, whose operand is an expression.
    Decltype,
}

/// Why a type has no spelling in generated C++.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unwritable {
    /// A name reached through an anonymous namespace with no typedef naming
    /// it, as written.
    AnonymousNamespace(String),
    /// A type only clang's text names.
    Unnameable(UnnameableReason),
    /// An integer no 64-bit literal holds.
    Value(i128),
    /// A type whose declarator needs parentheses, after `operator` in a
    /// conversion function's name, which takes none.
    NeedsParentheses,
    /// A template argument whose type its text does not establish, as read,
    /// which no literal writes as the same value for every parameter type
    /// it may be of.
    UnestablishedType(String),
    /// A member pointer qualified `__restrict`, which g++ takes on no
    /// member pointer.
    RestrictedMemberPointer,
    /// A template argument only clang's text gives, which may name what it
    /// names only where clang read it.
    Opaque(String),
}

impl std::fmt::Display for Unwritable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AnonymousNamespace(name) => {
                write!(f, "`{name}` is reached through an anonymous namespace")
            }
            Self::Unnameable(reason) => write!(f, "a type no C++ can name ({reason:?})"),
            Self::Value(value) => write!(f, "{value} is no 64-bit integer"),
            Self::NeedsParentheses => {
                write!(
                    f,
                    "a declarator in parentheses, which no conversion function's name holds"
                )
            }
            Self::UnestablishedType(arg) => {
                write!(
                    f,
                    "the type of the template argument `{arg}` is not established"
                )
            }
            Self::RestrictedMemberPointer => {
                write!(f, "a member pointer qualified `__restrict`")
            }
            Self::Opaque(arg) => write!(f, "the template argument `{arg}` is only clang's text"),
        }
    }
}

/// A part of a type, as [`CppType::any_part`] visits it.
enum Part<'a> {
    /// A name, with how the style renders it there.
    Name(&'a CppName, Render),
    Argument(&'a TemplateArg),
    Unnameable(UnnameableReason),
    /// A member pointer's own qualifiers.
    MemberPointer(Cv),
}

/// Where the punctuation of a type goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// As clang prints: `const A *`, `A *const *`, `A &`, `A (*)(B)`.
    Clang,
    /// As autocxx writes generated C++ and bindgen's specialization marker
    /// spells an argument: `const A*`, `A* const*`, `A&`.
    Compact,
}

/// A way of writing a type as text clang or bindgen printed it, never as
/// generated C++: [`CppType::render`] writes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Style {
    pub layout: Layout,
}

impl Style {
    /// clang's own spelling: `const ns::A *`.
    pub const CLANG: Self = Self {
        layout: Layout::Clang,
    };

    /// The spelling bindgen's specialization marker gives an argument:
    /// `const ns::A*`.
    pub const MARKER: Self = Self {
        layout: Layout::Compact,
    };
}

/// A way of writing a type into generated C++, every name from the global
/// namespace: only [`CppType::try_render`] writes it, refusing what C++
/// cannot name there. In clang's layout it writes a conversion-type-id, the
/// type after `operator`, which holds no declarator in parentheses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GeneratedStyle {
    pub layout: Layout,
    /// Where the outermost name stands.
    pub position: NamePosition,
}

impl GeneratedStyle {
    /// clang's spelling with every name written from the global namespace,
    /// as the type after `operator` in a conversion function's name:
    /// `const ::ns::A &`, `int ::C::*`, `::R *::C::*`, `::R const ::C::*`.
    /// A type whose declarator needs parentheses is refused. A space keeps a
    /// `<` off the `::` after it, which would otherwise begin the digraph
    /// `<:` before C++11.
    pub const GLOBAL_CLANG: Self = Self {
        layout: Layout::Clang,
        position: NamePosition::Type,
    };

    /// Generated C++: `const ::ns::A*`.
    #[must_use]
    pub const fn generated(position: NamePosition) -> Self {
        Self {
            layout: Layout::Compact,
            position,
        }
    }
}

/// How the writers write a type: either kind of style.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Writing {
    layout: Layout,
    names: Render,
    /// Whether this is the declarator of a conversion-type-id, which takes
    /// no parentheses.
    conversion_type_id: bool,
}

impl From<Style> for Writing {
    fn from(style: Style) -> Self {
        Self {
            layout: style.layout,
            names: Render::Written,
            conversion_type_id: false,
        }
    }
}

impl From<GeneratedStyle> for Writing {
    fn from(style: GeneratedStyle) -> Self {
        Self {
            layout: style.layout,
            names: Render::Cpp(style.position),
            conversion_type_id: style.layout == Layout::Clang,
        }
    }
}

impl Writing {
    /// The writing of a type inside this one: a template argument, a
    /// parameter, a return type, which C++ takes as a type.
    const fn nested(self) -> Self {
        self.at(NamePosition::Type)
    }

    /// The writing of a class named before `::`.
    const fn scope(self) -> Self {
        self.at(NamePosition::ClassName)
    }

    const fn at(self, position: NamePosition) -> Self {
        match self.names {
            Render::Cpp(_) => Self {
                layout: self.layout,
                names: Render::Cpp(position),
                conversion_type_id: false,
            },
            Render::Written => self,
        }
    }
}

impl CppType {
    /// `builtin`, unqualified.
    #[must_use]
    pub fn builtin(builtin: Builtin) -> Self {
        Self::Builtin {
            cv: Cv::default(),
            builtin,
        }
    }

    /// The type `name` names, unqualified.
    #[must_use]
    pub fn named(name: NamedType) -> Self {
        Self::Named {
            cv: Cv::default(),
            name: Box::new(name),
        }
    }

    /// An unqualified pointer to this.
    #[must_use]
    pub fn pointer(self) -> Self {
        Self::Pointer {
            cv: Cv::default(),
            pointee: Box::new(self),
        }
    }

    /// An lvalue reference to this.
    #[must_use]
    pub fn lvalue_reference(self) -> Self {
        Self::LvalueReference(Box::new(self))
    }

    /// An rvalue reference to this.
    #[must_use]
    pub fn rvalue_reference(self) -> Self {
        Self::RvalueReference(Box::new(self))
    }

    /// This with `cv` added to its own qualifiers; for an array, to its
    /// element's. A reference and a function take none, and stay as they
    /// are.
    #[must_use]
    pub fn qualified(self, cv: Cv) -> Self {
        let add = |own: Cv| Cv {
            is_const: own.is_const || cv.is_const,
            is_volatile: own.is_volatile || cv.is_volatile,
            is_restrict: own.is_restrict || cv.is_restrict,
            address_space: cv.address_space.or(own.address_space),
        };
        match self {
            Self::Builtin { cv: own, builtin } => Self::Builtin {
                cv: add(own),
                builtin,
            },
            Self::Named { cv: own, name } => Self::Named { cv: add(own), name },
            Self::Pointer { cv: own, pointee } => Self::Pointer {
                cv: add(own),
                pointee,
            },
            Self::MemberPointer {
                cv: own,
                class,
                pointee,
            } => Self::MemberPointer {
                cv: add(own),
                class,
                pointee,
            },
            Self::Array { element, size } => Self::Array {
                element: Box::new(element.qualified(cv)),
                size,
            },
            Self::Unnameable(unnameable) => Self::Unnameable(Unnameable {
                cv: add(unnameable.cv),
                ..unnameable
            }),
            Self::Extension { cv: own, kind, of } => Self::Extension {
                cv: add(own),
                kind,
                of,
            },
            other @ (Self::LvalueReference(_) | Self::RvalueReference(_) | Self::Function(_)) => {
                other
            }
        }
    }

    /// The type written in `style`, as clang or bindgen would print it.
    #[must_use]
    pub fn render(&self, style: Style) -> String {
        self.declare("", style.into())
    }

    /// The type written into generated C++ in `style`, naming it as the same
    /// type wherever it lands.
    ///
    /// # Errors
    ///
    /// [`Unwritable`] for the first part of it C++ cannot write there.
    pub fn try_render(&self, style: GeneratedStyle) -> Result<String, Unwritable> {
        let style = Writing::from(style);
        if style.conversion_type_id && self.needs_parentheses() {
            return Err(Unwritable::NeedsParentheses);
        }
        let mut unwritable = None;
        self.any_part(style, &mut |part| {
            unwritable = match part {
                Part::Name(name, Render::Cpp(position))
                    if name.through_anonymous_namespace(position) =>
                {
                    Some(Unwritable::AnonymousNamespace(name.written()))
                }
                Part::Argument(TemplateArg::Integral { value, ty })
                    if cpp_integral(*value, ty, style).is_none() =>
                {
                    Some(Unwritable::Value(*value))
                }
                Part::Argument(TemplateArg::Unestablished(
                    arg @ (Unestablished::Value(_) | Unestablished::Character(_)),
                )) if arg.cpp().is_none() => Some(Unwritable::UnestablishedType(arg.clang())),
                Part::Argument(TemplateArg::Opaque(text)) => {
                    Some(Unwritable::Opaque(text.as_str().to_string()))
                }
                Part::Unnameable(reason) => Some(Unwritable::Unnameable(reason)),
                Part::MemberPointer(cv) if cv.is_restrict => {
                    Some(Unwritable::RestrictedMemberPointer)
                }
                Part::Name(..) | Part::Argument(_) | Part::MemberPointer(_) => None,
            };
            unwritable.is_some()
        });
        unwritable.map_or_else(|| Ok(self.declare("", style)), Err)
    }

    /// Whether anything in it is written as clang printed it rather than
    /// from its structure.
    #[must_use]
    pub fn holds_opaque_text(&self) -> bool {
        self.any_part(Style::CLANG.into(), &mut |part| {
            matches!(
                part,
                Part::Unnameable(_) | Part::Argument(TemplateArg::Opaque(_))
            )
        })
    }

    /// Whether its declarator needs parentheses: it is a function or an
    /// array, or points to one, or is a member pointer to an unqualified
    /// name, which would run into the class's `::`.
    fn needs_parentheses(&self) -> bool {
        match self {
            Self::Builtin { .. }
            | Self::Named { .. }
            | Self::Unnameable(_)
            | Self::Extension { .. } => false,
            Self::Pointer { pointee, .. }
            | Self::LvalueReference(pointee)
            | Self::RvalueReference(pointee) => pointee.needs_parentheses(),
            Self::Array { .. } | Self::Function(_) => true,
            Self::MemberPointer { pointee, .. } => match pointee.as_ref() {
                Self::Named { cv, .. } => *cv == Cv::default(),
                pointee => pointee.needs_parentheses(),
            },
        }
    }

    /// Whether `found` holds for a part of it, each visited as `style`
    /// writes it.
    fn any_part(&self, style: Writing, found: &mut dyn FnMut(Part<'_>) -> bool) -> bool {
        match self {
            Self::Builtin { .. } => false,
            Self::Named { name, .. } => name.any_part(style, found),
            Self::Pointer { pointee, .. }
            | Self::LvalueReference(pointee)
            | Self::RvalueReference(pointee) => pointee.any_part(style, found),
            Self::Array { element, .. } => element.any_part(style.nested(), found),
            Self::Function(function) => {
                function.ret.any_part(style.nested(), found)
                    || function
                        .params
                        .iter()
                        .any(|param| param.any_part(style.nested(), found))
            }
            Self::MemberPointer { cv, class, pointee } => {
                found(Part::MemberPointer(*cv))
                    || class.any_part(style.scope(), found)
                    || pointee.any_part(style, found)
            }
            Self::Unnameable(unnameable) => found(Part::Unnameable(unnameable.reason)),
            Self::Extension { of, .. } => of.any_part(style.nested(), found),
        }
    }

    /// This type around `declarator`, the part of an abstract declarator
    /// the levels above it wrote: C++ writes a type inside out.
    fn declare(&self, declarator: &str, style: Writing) -> String {
        match self {
            Self::Builtin { cv, builtin } => {
                with_base(&prefixed(*cv, builtin.spelling()), declarator, style)
            }
            Self::Named { cv, name } => {
                let mut base = String::new();
                name.write(&mut base, style);
                with_base(&prefixed(*cv, &base), declarator, style)
            }
            Self::Pointer { cv, pointee } => {
                let declarator = indirection("*", *cv, declarator, pointee, false, style);
                pointee.declare(&declarator, style)
            }
            Self::LvalueReference(referent) => {
                let declarator =
                    indirection("&", Cv::default(), declarator, referent, false, style);
                referent.declare(&declarator, style)
            }
            Self::RvalueReference(referent) => {
                let declarator =
                    indirection("&&", Cv::default(), declarator, referent, false, style);
                referent.declare(&declarator, style)
            }
            Self::MemberPointer { cv, class, pointee } => {
                let mut operator = String::new();
                class.write(&mut operator, style.scope());
                operator.push_str("::*");
                // A name from the global namespace would extend the one
                // before it: `::R ::C::*` is `::R::C::*`.
                let grouped = matches!(style.names, Render::Cpp(_)) && !style.conversion_type_id;
                let declarator = indirection(&operator, *cv, declarator, pointee, grouped, style);
                match pointee.as_ref() {
                    // Its qualifiers keep a name off the class's `::`.
                    Self::Named { cv, name } if style.conversion_type_id => {
                        let mut base = String::new();
                        name.write(&mut base, style);
                        let words = cv_words(*cv, Layout::Clang);
                        [base, words, declarator]
                            .into_iter()
                            .filter(|part| !part.is_empty())
                            .collect::<Vec<_>>()
                            .join(" ")
                    }
                    pointee => pointee.declare(&declarator, style),
                }
            }
            Self::Array { element, size } => {
                let size = size.map_or_else(String::new, |size| size.to_string());
                element.declare(&format!("{declarator}[{size}]"), style.nested())
            }
            Self::Function(function) => {
                let declarator = format!("{declarator}{}", function.suffix(style));
                function.ret.declare(&declarator, style.nested())
            }
            Self::Unnameable(unnameable) => with_base(
                &prefixed(unnameable.cv, unnameable.spelling.as_str()),
                declarator,
                style,
            ),
            Self::Extension { cv, kind, of } => {
                let of = of.declare("", style.nested());
                let base = match kind {
                    Extension::Complex => format!("{} {of}", kind.keyword()),
                    Extension::Atomic => format!("{}({of})", kind.keyword()),
                };
                with_base(&prefixed(*cv, &base), declarator, style)
            }
        }
    }

    const fn is_function_or_array(&self) -> bool {
        matches!(self, Self::Function(_) | Self::Array { .. })
    }
}

impl NamedType {
    fn any_part(&self, style: Writing, found: &mut dyn FnMut(Part<'_>) -> bool) -> bool {
        let name = match &self.member_of {
            Some(outer) => {
                outer.any_part(style.scope(), found)
                    || found(Part::Name(&self.name, Render::Written))
            }
            None => found(Part::Name(&self.name, style.names)),
        };
        name || self
            .args
            .iter()
            .flatten()
            .any(|arg| found(Part::Argument(arg)) || arg.any_part(style.nested(), found))
    }
}

impl TemplateArg {
    fn any_part(&self, style: Writing, found: &mut dyn FnMut(Part<'_>) -> bool) -> bool {
        match self {
            Self::Type(ty) | Self::Integral { ty, .. } => ty.any_part(style, found),
            Self::Declaration { name, .. } => found(Part::Name(name, style.names)),
            Self::Unestablished(Unestablished::Name(name)) => name.any_part(style, found),
            Self::NullPtr
            | Self::Opaque(_)
            | Self::Unestablished(Unestablished::Value(_) | Unestablished::Character(_)) => false,
        }
    }
}

/// `const volatile base`.
fn prefixed(cv: Cv, base: &str) -> String {
    let words = cv_words(cv, Layout::Clang);
    if words.is_empty() {
        base.to_string()
    } else {
        format!("{words} {base}")
    }
}

/// The qualifiers `cv` as clang writes them before a type:
/// `const volatile __restrict`.
#[must_use]
pub fn clang_qualifiers(cv: Cv) -> String {
    cv_words(cv, Layout::Clang)
}

/// The qualifiers' words. Before a type both layouts write `const`
/// first; after a pointer the compact layout writes `volatile` first, as
/// generated C++ has always placed the qualifiers bindgen's markers nest.
/// `__restrict` and an address space come last, as clang writes them.
fn cv_words(cv: Cv, layout: Layout) -> String {
    let words: &[&str] = match (cv.is_const, cv.is_volatile, layout) {
        (false, false, _) => &[],
        (true, false, _) => &["const"],
        (false, true, _) => &["volatile"],
        (true, true, Layout::Clang) => &["const", "volatile"],
        (true, true, Layout::Compact) => &["volatile", "const"],
    };
    let mut words: Vec<String> = words.iter().map(ToString::to_string).collect();
    if cv.is_restrict {
        words.push("__restrict".into());
    }
    if let Some(space) = cv.address_space {
        words.push(format!("__attribute__((address_space({space})))"));
    }
    words.join(" ")
}

/// A named or fundamental type, `base`, before `declarator`.
fn with_base(base: &str, declarator: &str, style: Writing) -> String {
    let joined = declarator.is_empty()
        || declarator.starts_with('[')
        || (style.layout == Layout::Compact && declarator.starts_with(['*', '&']));
    if joined {
        format!("{base}{declarator}")
    } else {
        format!("{base} {declarator}")
    }
}

/// A pointer, reference or member pointer, `operator` with its own `cv`,
/// to `target`, around `declarator`: in parentheses where `grouped` or where
/// `target` is a function or an array, whose own declarator binds tighter.
fn indirection(
    operator: &str,
    cv: Cv,
    declarator: &str,
    target: &CppType,
    grouped: bool,
    style: Writing,
) -> String {
    let mut out = operator.to_string();
    let words = cv_words(cv, style.layout);
    match style.layout {
        Layout::Clang => {
            out.push_str(&words);
            if !words.is_empty() && !declarator.is_empty() && !declarator.starts_with(['[', ')']) {
                out.push(' ');
            }
        }
        Layout::Compact if !words.is_empty() => {
            out.push(' ');
            out.push_str(&words);
        }
        Layout::Compact => {}
    }
    out.push_str(declarator);
    if grouped || target.is_function_or_array() {
        format!("({out})")
    } else {
        out
    }
}

/// `args`, a specialization's arguments, as C++ writes them in `style`:
/// `<A, B>`.
#[must_use]
pub fn arguments_text(args: &[TemplateArg], style: Style) -> String {
    let mut out = String::new();
    write_arguments(&mut out, args, Writing::from(style));
    out
}

/// `<args>`. In generated C++ a space follows an operator's name ending in
/// `>`, which the `>` after it would otherwise extend: `&C::operator> >`.
fn write_arguments(out: &mut String, args: &[TemplateArg], style: Writing) {
    let mut list = String::new();
    for (index, arg) in args.iter().enumerate() {
        if index > 0 {
            list.push_str(", ");
        }
        let start = list.len();
        arg.write(&mut list, style);
        if matches!(style.names, Render::Cpp(_)) && names_operator_ending_in_angle(&list[start..]) {
            list.push(' ');
        }
    }
    out.push('<');
    if style.layout == Layout::Clang && list.starts_with("::") {
        out.push(' ');
    }
    out.push_str(&list);
    out.push('>');
}

/// The operators an operator function's name may name, longer before
/// shorter where one begins another.
pub const OPERATORS: [&str; 44] = [
    "delete[]", "co_await", "delete", "new[]", "new", "->*", "<=>", "<<=", ">>=", "()", "[]", "->",
    "<<", ">>", "<=", ">=", "==", "!=", "&&", "||", "++", "--", "+=", "-=", "*=", "/=", "%=", "^=",
    "&=", "|=", "+", "-", "*", "/", "%", "^", "&", "|", "~", "!", "=", "<", ">", ",",
];

/// The specifiers of a fundamental type's spelling, in an order of their
/// own, without the `int` every integer type implies and the `signed` every
/// one but `signed char` does.
fn specifiers(text: &str) -> Vec<&str> {
    let mut words: Vec<&str> = text.split_whitespace().collect();
    if !words.contains(&"char") {
        words.retain(|word| !matches!(*word, "int" | "signed"));
    }
    words.sort_unstable();
    words
}

/// Whether `name` is the name of an operator function, `operator<<`: one
/// of [`OPERATORS`] after `operator`, and nothing more.
#[must_use]
pub fn is_operator_name(name: &str) -> bool {
    name.strip_prefix("operator")
        .is_some_and(|operator| OPERATORS.contains(&operator))
}

/// Whether `text` ends in the name of an operator function whose operator
/// ends in `>`.
fn names_operator_ending_in_angle(text: &str) -> bool {
    text.ends_with('>')
        && text
            .rfind("operator")
            .is_some_and(|at| text.get(at..).is_some_and(is_operator_name))
}

#[cfg(test)]
mod tests {
    use super::{
        Builtin, CppType, ExceptionSpec, Extension, FunctionType, GeneratedStyle, NamedType, Style,
        TemplateArg, Unestablished, Unnameable, UnnameableReason, Unwritable,
    };
    use crate::conversion::analysis::cv_type::Cv;
    use crate::conversion::calling_convention::CallingConvention;
    use crate::conversion::cpp_name::{ClangSpelling, CppName, NamePosition, ScopeKind};
    use crate::conversion::parse::CppRefQualifier;
    use std::collections::HashSet;

    const CONST: Cv = Cv {
        is_const: true,
        is_volatile: false,
        is_restrict: false,
        address_space: None,
    };
    const VOLATILE: Cv = Cv {
        is_const: false,
        is_volatile: true,
        is_restrict: false,
        address_space: None,
    };
    const CONST_VOLATILE: Cv = Cv {
        is_const: true,
        is_volatile: true,
        is_restrict: false,
        address_space: None,
    };
    const RESTRICT: Cv = Cv {
        is_const: false,
        is_volatile: false,
        is_restrict: true,
        address_space: None,
    };

    fn name(text: &str) -> CppName {
        CppName::from_text(text, ScopeKind::Namespace)
    }

    /// `name`, no specialization.
    const fn plain(name: CppName) -> NamedType {
        NamedType {
            member_of: None,
            name,
            args: None,
            class_key: None,
        }
    }

    /// `ret (params)`, of the default convention and with nothing else said.
    fn new_function(ret: CppType, params: Vec<CppType>) -> FunctionType {
        FunctionType {
            ret,
            params,
            variadic: false,
            object_cv: Cv::default(),
            ref_qualifier: CppRefQualifier::None,
            exception: ExceptionSpec::None,
            calling_convention: CallingConvention::Default,
        }
    }

    fn named(text: &str) -> CppType {
        CppType::named(plain(name(text)))
    }

    fn specialization(text: &str, args: Vec<TemplateArg>) -> CppType {
        CppType::named(NamedType {
            args: Some(args),
            ..plain(name(text))
        })
    }

    fn int() -> CppType {
        CppType::builtin(Builtin::Int)
    }

    const fn generated() -> GeneratedStyle {
        GeneratedStyle::generated(NamePosition::Type)
    }

    fn function(ret: CppType, params: Vec<CppType>) -> CppType {
        CppType::Function(Box::new(new_function(ret, params)))
    }

    /// The type in clang's, the marker's and generated C++'s styles.
    fn assert_styles(ty: &CppType, clang: &str, marker: &str, generated_cpp: &str) {
        assert_eq!(ty.render(Style::CLANG), clang);
        assert_eq!(ty.render(Style::MARKER), marker);
        assert_eq!(ty.try_render(generated()).as_deref(), Ok(generated_cpp));
    }

    /// `__restrict` is a qualifier like `const` and `volatile`, written
    /// after them at any level.
    #[test]
    fn restrict_qualifies_any_level() {
        let all = Cv {
            is_restrict: true,
            ..CONST_VOLATILE
        };
        assert_styles(
            &int().pointer().qualified(RESTRICT).pointer(),
            "int *__restrict *",
            "int* __restrict*",
            "int* __restrict*",
        );
        assert_styles(
            &int().pointer().qualified(all).pointer(),
            "int *const volatile __restrict *",
            "int* volatile const __restrict*",
            "int* volatile const __restrict*",
        );
        assert_styles(
            &int().pointer().qualified(RESTRICT).lvalue_reference(),
            "int *__restrict &",
            "int* __restrict&",
            "int* __restrict&",
        );
        assert_styles(
            &named("IP").qualified(Cv {
                is_restrict: true,
                ..CONST
            }),
            "const __restrict IP",
            "const __restrict IP",
            "const __restrict ::IP",
        );
        let deeper = int().pointer().pointer().qualified(RESTRICT).pointer();
        assert_ne!(
            deeper,
            int().pointer().qualified(RESTRICT).pointer().pointer()
        );
        assert_eq!(deeper.render(Style::CLANG), "int **__restrict *");
        let member = CppType::MemberPointer {
            cv: RESTRICT,
            class: Box::new(plain(name("C"))),
            pointee: Box::new(int()),
        };
        assert_eq!(member.render(Style::CLANG), "int C::*__restrict");
        assert_eq!(
            member.pointer().try_render(generated()),
            Err(Unwritable::RestrictedMemberPointer)
        );
    }

    #[test]
    fn complex_types_are_written_as_clang_writes_them() {
        let complex = |builtin| CppType::Extension {
            cv: Cv::default(),
            kind: Extension::Complex,
            of: Box::new(CppType::builtin(builtin)),
        };
        assert_styles(
            &complex(Builtin::Double).qualified(CONST).pointer(),
            "const _Complex double *",
            "const _Complex double*",
            "const _Complex double*",
        );
        assert_styles(
            &complex(Builtin::LongDouble),
            "_Complex long double",
            "_Complex long double",
            "_Complex long double",
        );
    }

    #[test]
    fn builtins_are_spelled_and_found_by_spelling() {
        for builtin in Builtin::ALL {
            assert_eq!(Builtin::from_spelling(builtin.spelling()), Some(builtin));
            assert_eq!(
                CppType::builtin(builtin)
                    .try_render(generated())
                    .expect("generated C++"),
                builtin.spelling()
            );
        }
        assert_eq!(Builtin::from_spelling("long int"), None);
        assert_eq!(
            Builtin::ALL.iter().collect::<HashSet<_>>().len(),
            Builtin::ALL.len()
        );
    }

    #[test]
    fn each_builtin_is_named_by_its_spelling_and_no_other_s() {
        for builtin in Builtin::ALL {
            assert_eq!(Builtin::named(builtin.spelling()), Some(builtin));
        }
        assert_eq!(
            Builtin::named("int long unsigned"),
            Some(Builtin::UnsignedLong)
        );
        assert_eq!(Builtin::named("signed char"), Some(Builtin::SignedChar));
        assert_eq!(Builtin::named("long long long"), None);
    }

    #[test]
    fn names_take_the_style_of_their_text() {
        assert_styles(&named("ns::A"), "ns::A", "ns::A", "::ns::A");
        assert_eq!(
            named("ns::A")
                .try_render(GeneratedStyle::GLOBAL_CLANG)
                .expect("generated C++"),
            "::ns::A"
        );
        let hidden = CppType::named(plain(
            name("ns::A").hidden(Some("struct"), "ns::A_autocxx_unshadowed".into()),
        ));
        assert_eq!(
            hidden.try_render(generated()).expect("generated C++"),
            "struct ::ns::A"
        );
        assert_eq!(
            hidden
                .try_render(GeneratedStyle::generated(NamePosition::ClassName))
                .expect("generated C++"),
            "::ns::A_autocxx_unshadowed"
        );
        assert_eq!(hidden.render(Style::CLANG), "ns::A");
        let keyed = CppType::named(NamedType {
            class_key: Some("struct"),
            ..plain(name("ns::A"))
        });
        assert_styles(&keyed, "struct ns::A", "struct ns::A", "struct ::ns::A");
    }

    /// The spellings the speller writes for bindgen's markers today.
    #[test]
    fn qualifiers_follow_the_speller() {
        let foo = named("Foo");
        assert_eq!(
            foo.clone()
                .qualified(CONST)
                .pointer()
                .try_render(generated())
                .expect("generated C++"),
            "const ::Foo*"
        );
        assert_eq!(
            foo.clone()
                .qualified(CONST)
                .lvalue_reference()
                .try_render(generated())
                .expect("generated C++"),
            "const ::Foo&"
        );
        assert_eq!(
            foo.clone()
                .qualified(CONST)
                .pointer()
                .pointer()
                .try_render(generated())
                .expect("generated C++"),
            "const ::Foo**"
        );
        assert_eq!(
            foo.clone()
                .pointer()
                .qualified(CONST)
                .pointer()
                .try_render(generated())
                .expect("generated C++"),
            "::Foo* const*"
        );
        assert_eq!(
            foo.clone()
                .qualified(CONST)
                .pointer()
                .qualified(CONST)
                .pointer()
                .try_render(generated())
                .expect("generated C++"),
            "const ::Foo* const*"
        );
        assert_eq!(
            foo.clone()
                .qualified(CONST)
                .pointer()
                .qualified(CONST)
                .lvalue_reference()
                .try_render(generated())
                .expect("generated C++"),
            "const ::Foo* const&"
        );
        assert_eq!(
            foo.clone()
                .pointer()
                .qualified(CONST)
                .pointer()
                .qualified(CONST)
                .pointer()
                .try_render(generated())
                .expect("generated C++"),
            "::Foo* const* const*"
        );
        assert_eq!(
            foo.clone()
                .pointer()
                .qualified(CONST_VOLATILE)
                .pointer()
                .try_render(generated())
                .expect("generated C++"),
            "::Foo* volatile const*"
        );
        assert_eq!(
            foo.clone()
                .pointer()
                .qualified(CONST_VOLATILE)
                .try_render(generated())
                .expect("generated C++"),
            "::Foo* volatile const"
        );
        assert_eq!(
            foo.qualified(CONST_VOLATILE)
                .try_render(generated())
                .expect("generated C++"),
            "const volatile ::Foo"
        );
    }

    #[test]
    fn qualifiers_follow_clang() {
        let a = named("ns::A");
        assert_styles(
            &a.clone().qualified(CONST).lvalue_reference(),
            "const ns::A &",
            "const ns::A&",
            "const ::ns::A&",
        );
        assert_styles(
            &int().pointer().qualified(CONST),
            "int *const",
            "int* const",
            "int* const",
        );
        assert_styles(
            &int().qualified(CONST).pointer().qualified(CONST).pointer(),
            "const int *const *",
            "const int* const*",
            "const int* const*",
        );
        assert_styles(&int().pointer().pointer(), "int **", "int**", "int**");
        assert_styles(
            &int().pointer().qualified(CONST_VOLATILE),
            "int *const volatile",
            "int* volatile const",
            "int* volatile const",
        );
        assert_styles(
            &int().qualified(VOLATILE).rvalue_reference(),
            "volatile int &&",
            "volatile int&&",
            "volatile int&&",
        );
        assert_styles(
            &int().pointer().lvalue_reference(),
            "int *&",
            "int*&",
            "int*&",
        );
        assert_eq!(
            a.qualified(CONST)
                .lvalue_reference()
                .try_render(GeneratedStyle::GLOBAL_CLANG)
                .expect("generated C++"),
            "const ::ns::A &"
        );
    }

    #[test]
    fn arrays_and_functions_are_written_inside_out() {
        let array = CppType::Array {
            element: Box::new(int()),
            size: Some(3),
        };
        assert_eq!(array.render(Style::CLANG), "int[3]");
        assert_eq!(array.clone().pointer().render(Style::CLANG), "int (*)[3]");
        assert_eq!(
            array.clone().lvalue_reference().render(Style::CLANG),
            "int (&)[3]"
        );
        assert_eq!(
            CppType::Array {
                element: Box::new(int().pointer().qualified(CONST)),
                size: Some(2),
            }
            .render(Style::CLANG),
            "int *const[2]"
        );
        assert_eq!(
            CppType::Array {
                element: Box::new(array.clone()),
                size: None,
            }
            .render(Style::CLANG),
            "int[][3]"
        );
        assert_eq!(
            array.qualified(CONST).render(Style::CLANG),
            "const int[3]",
            "an array's qualifier is its element's"
        );
        let f = function(
            int(),
            vec![named("ns::A").qualified(CONST).lvalue_reference()],
        );
        assert_eq!(f.render(Style::CLANG), "int (const ns::A &)");
        assert_eq!(
            f.clone().pointer().render(Style::CLANG),
            "int (*)(const ns::A &)"
        );
        assert_eq!(
            f.clone().pointer().qualified(CONST).render(Style::CLANG),
            "int (*const)(const ns::A &)"
        );
        assert_eq!(
            f.clone().lvalue_reference().render(Style::CLANG),
            "int (&)(const ns::A &)"
        );
        assert_eq!(
            f.pointer().try_render(generated()).expect("generated C++"),
            "int (*)(const ::ns::A&)"
        );
        let returns_pointer = function(
            function(CppType::builtin(Builtin::Void), vec![]).pointer(),
            vec![int()],
        );
        assert_eq!(
            returns_pointer.pointer().render(Style::CLANG),
            "void (*(*)(int))()"
        );
    }

    #[test]
    fn what_follows_a_function_s_parameters() {
        let mut f = new_function(CppType::builtin(Builtin::Void), vec![]);
        f.variadic = true;
        assert_eq!(
            CppType::Function(Box::new(f.clone())).render(Style::CLANG),
            "void (...)"
        );
        f.params.push(int());
        f.exception = ExceptionSpec::Noexcept;
        assert_eq!(
            CppType::Function(Box::new(f.clone()))
                .pointer()
                .render(Style::CLANG),
            "void (*)(int, ...) noexcept"
        );
        for (exception, text) in [
            (
                ExceptionSpec::NoexceptTrue,
                "void (int, ...) noexcept(true)",
            ),
            (
                ExceptionSpec::NoexceptFalse,
                "void (int, ...) noexcept(false)",
            ),
            (ExceptionSpec::ThrowNothing, "void (int, ...) throw()"),
        ] {
            f.exception = exception;
            assert_eq!(
                CppType::Function(Box::new(f.clone())).render(Style::CLANG),
                text
            );
        }
        let mut method = new_function(int(), vec![int()]);
        method.object_cv = CONST;
        method.ref_qualifier = CppRefQualifier::RValue;
        method.exception = ExceptionSpec::Noexcept;
        let member = CppType::MemberPointer {
            cv: Cv::default(),
            class: Box::new(plain(name("ns::C"))),
            pointee: Box::new(CppType::Function(Box::new(method))),
        };
        assert_eq!(
            member.render(Style::CLANG),
            "int (ns::C::*)(int) const && noexcept"
        );
        assert_eq!(
            member.try_render(generated()).expect("generated C++"),
            "int (::ns::C::*)(int) const && noexcept"
        );
        let data = CppType::MemberPointer {
            cv: CONST,
            class: Box::new(plain(name("C"))),
            pointee: Box::new(int()),
        };
        assert_eq!(data.render(Style::CLANG), "int C::*const");
        let mut stdcall = new_function(int(), vec![]);
        stdcall.calling_convention = CallingConvention::Other("stdcall".into());
        assert_eq!(
            CppType::Function(Box::new(stdcall))
                .pointer()
                .render(Style::CLANG),
            "int (*)() __attribute__((stdcall))"
        );
    }

    #[test]
    fn template_arguments_of_each_kind() {
        let e = named("ns::E");
        let args = vec![
            TemplateArg::Type(named("ns::A").qualified(CONST).pointer()),
            TemplateArg::Integral {
                value: 3,
                ty: CppType::builtin(Builtin::UnsignedLong),
            },
            TemplateArg::Integral {
                value: -1,
                ty: int(),
            },
            TemplateArg::Integral {
                value: 1,
                ty: CppType::builtin(Builtin::Bool),
            },
            TemplateArg::Integral {
                value: 97,
                ty: CppType::builtin(Builtin::Char),
            },
            TemplateArg::Integral {
                value: 2,
                ty: CppType::builtin(Builtin::Short),
            },
            TemplateArg::Integral { value: 1, ty: e },
            TemplateArg::NullPtr,
            TemplateArg::Declaration {
                name: name("ns::v"),
                address: true,
            },
        ];
        let ty = specialization("ns::T", args.clone());
        assert_eq!(
            ty.try_render(generated()).expect("generated C++"),
            "::ns::T<const ::ns::A*, 3UL, -1, true, 'a', (short)2, (::ns::E)1, nullptr, \
             &::ns::v>"
        );
        assert!(!ty.holds_opaque_text());
        let mut args = args;
        args.push(TemplateArg::Opaque(ClangSpelling::new("1 + 1".into())));
        let ty = specialization("ns::T", args);
        assert_eq!(
            ty.render(Style::CLANG),
            "ns::T<const ns::A *, 3UL, -1, true, 'a', (short)2, (ns::E)1, nullptr, &ns::v, 1 + 1>"
        );
        assert_eq!(
            ty.try_render(generated()),
            Err(Unwritable::Opaque("1 + 1".into()))
        );
        assert!(ty.holds_opaque_text());
    }

    #[test]
    fn nested_specializations_and_their_members() {
        let inner = specialization("ns::B", vec![TemplateArg::Type(int())]);
        let outer = specialization("ns::A", vec![TemplateArg::Type(inner)]);
        assert_styles(
            &outer,
            "ns::A<ns::B<int>>",
            "ns::A<ns::B<int>>",
            "::ns::A<::ns::B<int>>",
        );
        assert_eq!(
            outer
                .try_render(GeneratedStyle::GLOBAL_CLANG)
                .expect("generated C++"),
            "::ns::A< ::ns::B<int>>"
        );
        let pair = NamedType {
            args: Some(vec![
                TemplateArg::Type(named("a::B")),
                TemplateArg::Type(named("c::D")),
            ]),
            ..plain(name("std::pair"))
        };
        let member = CppType::named(NamedType {
            member_of: Some(Box::new(pair)),
            ..plain(name("first_type"))
        });
        assert_styles(
            &member,
            "std::pair<a::B, c::D>::first_type",
            "std::pair<a::B, c::D>::first_type",
            "::std::pair<::a::B, ::c::D>::first_type",
        );
        assert!(!member.holds_opaque_text());
        assert_eq!(
            specialization("std::tuple", vec![]).render(Style::CLANG),
            "std::tuple<>"
        );
    }

    #[test]
    fn unnameable_types_keep_clang_s_spelling() {
        let lambda = CppType::Unnameable(Unnameable {
            cv: Cv::default(),
            reason: UnnameableReason::Lambda,
            spelling: ClangSpelling::new("(lambda at a.h:3:5)".into()),
        });
        let pointer = lambda.clone().qualified(CONST).pointer();
        assert_eq!(pointer.render(Style::CLANG), "const (lambda at a.h:3:5) *");
        assert_eq!(pointer.render(Style::MARKER), "const (lambda at a.h:3:5)*");
        assert!(lambda.holds_opaque_text());
        assert_eq!(
            pointer.try_render(generated()),
            Err(Unwritable::Unnameable(UnnameableReason::Lambda))
        );
    }

    fn argument(arg: TemplateArg) -> CppType {
        specialization("T", vec![arg])
    }

    fn integral(value: i128, builtin: Builtin) -> CppType {
        argument(TemplateArg::Integral {
            value,
            ty: CppType::builtin(builtin),
        })
    }

    #[test]
    fn member_pointers_in_generated_cpp_keep_their_own_names() {
        let data = CppType::MemberPointer {
            cv: Cv::default(),
            class: Box::new(plain(name("C"))),
            pointee: Box::new(named("R")),
        };
        assert_styles(&data, "R C::*", "R C::*", "::R (::C::*)");
        assert_eq!(
            data.try_render(GeneratedStyle::GLOBAL_CLANG),
            Err(Unwritable::NeedsParentheses)
        );
        assert_eq!(
            data.clone()
                .qualified(CONST)
                .try_render(generated())
                .expect("generated C++"),
            "::R (::C::* const)"
        );
        assert_eq!(
            data.pointer()
                .try_render(generated())
                .expect("generated C++"),
            "::R (::C::**)"
        );
    }

    #[test]
    fn character_arguments_follow_clang() {
        for (value, builtin, clang, generated_cpp) in [
            (97, Builtin::Char, "T<'a'>", "::T<'a'>"),
            (
                97,
                Builtin::SignedChar,
                "T<(signed char)'a'>",
                "::T<(signed char)'a'>",
            ),
            (
                97,
                Builtin::UnsignedChar,
                "T<(unsigned char)'a'>",
                "::T<(unsigned char)'a'>",
            ),
            (97, Builtin::WChar, "T<L'a'>", "::T<L'a'>"),
            (97, Builtin::Char8, "T<u8'a'>", "::T<u8'a'>"),
            (97, Builtin::Char16, "T<u'a'>", "::T<u'a'>"),
            (97, Builtin::Char32, "T<U'a'>", "::T<U'a'>"),
            (10, Builtin::Char, "T<'\\n'>", "::T<'\\n'>"),
            (39, Builtin::Char, "T<'\\''>", "::T<'\\''>"),
            (
                -1,
                Builtin::SignedChar,
                "T<(signed char)'\\xff'>",
                "::T<(signed char)'\\xff'>",
            ),
            (0xe9, Builtin::WChar, "T<L'\\xe9'>", "::T<(wchar_t)233>"),
            (
                0x1_f600,
                Builtin::Char32,
                "T<U'\\U0001f600'>",
                "::T<(char32_t)128512>",
            ),
        ] {
            let ty = integral(value, builtin);
            assert_eq!(ty.render(Style::CLANG), clang);
            assert_eq!(
                ty.try_render(generated()).expect("generated C++"),
                generated_cpp
            );
        }
    }

    #[test]
    fn integers_are_literals_of_their_own_type() {
        for (value, builtin, clang, generated_cpp) in [
            (
                i128::from(i64::MIN),
                Builtin::LongLong,
                "T<-9223372036854775808LL>",
                "::T<(-9223372036854775807LL - 1)>",
            ),
            (
                i128::from(i64::MIN),
                Builtin::Long,
                "T<-9223372036854775808L>",
                "::T<(-9223372036854775807L - 1)>",
            ),
            (
                i128::from(i32::MIN),
                Builtin::Long,
                "T<-2147483648L>",
                "::T<(-2147483647L - 1)>",
            ),
            (
                i128::from(i32::MIN),
                Builtin::Int,
                "T<-2147483648>",
                "::T<(-2147483647 - 1)>",
            ),
            (-5, Builtin::Int, "T<-5>", "::T<-5>"),
            (
                i128::from(u64::MAX),
                Builtin::UnsignedLongLong,
                "T<18446744073709551615ULL>",
                "::T<18446744073709551615ULL>",
            ),
            (
                -32768,
                Builtin::Short,
                "T<(short)-32768>",
                "::T<(short)-32768>",
            ),
            (
                i128::from(i64::MIN),
                Builtin::Int128,
                "T<(__int128)-9223372036854775808>",
                "::T<(__int128)(-9223372036854775807 - 1)>",
            ),
            (
                i128::from(u64::MAX),
                Builtin::UnsignedInt128,
                "T<(unsigned __int128)18446744073709551615>",
                "::T<(unsigned __int128)18446744073709551615ULL>",
            ),
        ] {
            let ty = integral(value, builtin);
            assert_eq!(ty.render(Style::CLANG), clang);
            assert_eq!(ty.try_render(generated()).as_deref(), Ok(generated_cpp));
        }
        assert_eq!(
            integral(i128::MAX, Builtin::Int128).try_render(generated()),
            Err(Unwritable::Value(i128::MAX))
        );
    }

    #[test]
    fn what_text_does_not_establish_is_written_as_read() {
        let args = vec![
            TemplateArg::Unestablished(Unestablished::Value(2_147_483_648)),
            TemplateArg::Unestablished(Unestablished::Character(97)),
            TemplateArg::Unestablished(Unestablished::Name(plain(name("ns::n")))),
        ];
        let ty = specialization("T", args);
        assert_styles(
            &ty,
            "T<2147483648, 'a', ns::n>",
            "T<2147483648, 'a', ns::n>",
            "::T<2147483648, 'a', ::ns::n>",
        );
        assert!(!ty.holds_opaque_text());
    }

    /// An unestablished value is written into generated C++ only as a
    /// literal of that value for every integral parameter.
    #[test]
    fn unestablished_values_are_generated_as_integral_literals() {
        let unestablished = |arg| argument(TemplateArg::Unestablished(arg));
        for (arg, clang, generated_cpp) in [
            (
                Unestablished::Value(i128::from(i64::MIN)),
                "T<-9223372036854775808>",
                Some("::T<(-9223372036854775807 - 1)>"),
            ),
            (
                Unestablished::Value(i128::from(i64::MIN) + 1),
                "T<-9223372036854775807>",
                Some("::T<-9223372036854775807>"),
            ),
            (
                Unestablished::Value(i128::from(i64::MAX)),
                "T<9223372036854775807>",
                Some("::T<9223372036854775807>"),
            ),
            (
                Unestablished::Value(i128::from(u64::MAX)),
                "T<18446744073709551615>",
                Some("::T<18446744073709551615ULL>"),
            ),
            (
                Unestablished::Value(i128::from(u64::MAX) + 1),
                "T<18446744073709551616>",
                None,
            ),
            (
                Unestablished::Value(i128::from(i64::MIN) - 1),
                "T<-9223372036854775809>",
                None,
            ),
            (Unestablished::Character(0x61), "T<'a'>", Some("::T<'a'>")),
            (
                Unestablished::Character(0x7f),
                "T<'\\x7f'>",
                Some("::T<'\\x7f'>"),
            ),
            (
                Unestablished::Character(0x0a),
                "T<'\\n'>",
                Some("::T<'\\n'>"),
            ),
            (Unestablished::Character(0x80), "T<'\\x80'>", None),
            (Unestablished::Character(0xff), "T<'\\xff'>", None),
        ] {
            let ty = unestablished(arg);
            assert_eq!(ty.render(Style::CLANG), clang);
            let expected = generated_cpp.map_or_else(
                || {
                    Err(Unwritable::UnestablishedType(
                        clang[2..clang.len() - 1].to_string(),
                    ))
                },
                |text| Ok(text.to_string()),
            );
            for style in [generated(), GeneratedStyle::GLOBAL_CLANG] {
                assert_eq!(ty.try_render(style), expected, "{clang}");
            }
        }
    }

    /// A value whose type its text gives is generated whatever it is.
    #[test]
    fn established_characters_and_casts_are_generated() {
        for (value, builtin, clang, generated_cpp) in [
            (0xff, Builtin::WChar, "T<L'\\xff'>", "::T<(wchar_t)255>"),
            (0x61, Builtin::Char8, "T<u8'a'>", "::T<u8'a'>"),
            (0xff, Builtin::Char16, "T<u'\\xff'>", "::T<(char16_t)255>"),
            (0x61, Builtin::Char32, "T<U'a'>", "::T<U'a'>"),
            (
                0xff,
                Builtin::UnsignedChar,
                "T<(unsigned char)'\\xff'>",
                "::T<(unsigned char)'\\xff'>",
            ),
            (
                -1,
                Builtin::SignedChar,
                "T<(signed char)'\\xff'>",
                "::T<(signed char)'\\xff'>",
            ),
            (-1, Builtin::Short, "T<(short)-1>", "::T<(short)-1>"),
        ] {
            let ty = integral(value, builtin);
            assert_eq!(ty.render(Style::CLANG), clang);
            assert_eq!(ty.try_render(generated()).as_deref(), Ok(generated_cpp));
        }
    }

    fn member_pointer(class: &str, pointee: CppType) -> CppType {
        CppType::MemberPointer {
            cv: Cv::default(),
            class: Box::new(plain(name(class))),
            pointee: Box::new(pointee),
        }
    }

    /// `void (int)`.
    fn void_of_int() -> CppType {
        function(CppType::builtin(Builtin::Void), vec![int()])
    }

    /// `Box<1>`.
    fn box_1() -> CppType {
        specialization(
            "Box",
            vec![TemplateArg::Integral {
                value: 1,
                ty: int(),
            }],
        )
    }

    /// The type after `operator` holds no declarator in parentheses.
    #[test]
    fn conversion_type_ids_refuse_declarators_in_parentheses() {
        let array = || CppType::Array {
            element: Box::new(int()),
            size: Some(3),
        };
        let mut method = new_function(int(), vec![]);
        method.object_cv = CONST;
        for refused in [
            void_of_int(),
            void_of_int().pointer(),
            void_of_int().lvalue_reference(),
            void_of_int().pointer().pointer().qualified(CONST),
            array(),
            array().pointer(),
            array().rvalue_reference(),
            member_pointer("C", CppType::Function(Box::new(method))),
            member_pointer("C", named("R")),
            member_pointer("C", box_1()),
            member_pointer("C", named("R")).pointer(),
        ] {
            assert_eq!(
                refused.try_render(GeneratedStyle::GLOBAL_CLANG),
                Err(Unwritable::NeedsParentheses),
                "{}",
                refused.render(Style::CLANG)
            );
            assert!(refused.try_render(generated()).is_ok());
        }
    }

    /// A member pointer after `operator` keeps its pointee off the class.
    #[test]
    fn conversion_type_ids_write_member_pointers_bare() {
        let r = || named("R");
        for (ty, conversion, generated_cpp) in [
            (member_pointer("C", int()), "int ::C::*", "int (::C::*)"),
            (
                member_pointer("C", int().qualified(CONST)),
                "const int ::C::*",
                "const int (::C::*)",
            ),
            (
                member_pointer("C", r().pointer()),
                "::R *::C::*",
                "::R*(::C::*)",
            ),
            (
                member_pointer("C", r().pointer().qualified(CONST)),
                "::R *const ::C::*",
                "::R* const(::C::*)",
            ),
            (
                member_pointer("C", r().qualified(CONST)),
                "::R const ::C::*",
                "const ::R (::C::*)",
            ),
            (
                member_pointer("C", r().qualified(VOLATILE)),
                "::R volatile ::C::*",
                "volatile ::R (::C::*)",
            ),
            (
                member_pointer("C", r().qualified(CONST_VOLATILE)),
                "::R const volatile ::C::*",
                "const volatile ::R (::C::*)",
            ),
            (
                member_pointer("C", box_1().qualified(CONST)),
                "::Box<1> const ::C::*",
                "const ::Box<1> (::C::*)",
            ),
            (
                member_pointer("C", member_pointer("C", int())),
                "int ::C::*::C::*",
                "int (::C::*(::C::*))",
            ),
            (
                member_pointer("C", int()).qualified(CONST),
                "int ::C::*const",
                "int (::C::* const)",
            ),
            (
                r().qualified(CONST).lvalue_reference(),
                "const ::R &",
                "const ::R&",
            ),
            (
                specialization("F", vec![TemplateArg::Type(void_of_int().pointer())]),
                "::F<void (*)(int)>",
                "::F<void (*)(int)>",
            ),
        ] {
            assert_eq!(
                ty.try_render(GeneratedStyle::GLOBAL_CLANG).as_deref(),
                Ok(conversion)
            );
            assert_eq!(ty.try_render(generated()).as_deref(), Ok(generated_cpp));
        }
    }

    #[test]
    fn an_operator_s_name_keeps_off_the_closing_angle() {
        for (operator, clang, generated_cpp) in [
            (">", "T<&C::operator>>", "::T<&::C::operator> >"),
            (">>", "T<&C::operator>>>", "::T<&::C::operator>> >"),
            ("<", "T<&C::operator<>", "::T<&::C::operator<>"),
            ("()", "T<&C::operator()>", "::T<&::C::operator()>"),
        ] {
            let ty = argument(TemplateArg::Declaration {
                name: CppName::in_scopes(ScopeKind::Class, ["C"], &format!("operator{operator}")),
                address: true,
            });
            assert_eq!(ty.render(Style::CLANG), clang);
            assert_eq!(
                ty.try_render(generated()).expect("generated C++"),
                generated_cpp
            );
        }
    }

    /// Every style of generated C++ refuses each part C++ cannot name.
    #[test]
    fn generated_styles_refuse_what_cpp_cannot_name() {
        let through_anonymous = CppType::named(plain(CppName::in_scopes_of(
            [(ScopeKind::AnonymousNamespace, "(anonymous namespace)")],
            "X",
        )));
        let lambda = CppType::Unnameable(Unnameable {
            cv: Cv::default(),
            reason: UnnameableReason::Lambda,
            spelling: ClangSpelling::new("(lambda at a.h:3:5)".into()),
        });
        let too_wide = integral(i128::MAX, Builtin::Int128);
        for style in [
            GeneratedStyle::GLOBAL_CLANG,
            GeneratedStyle::generated(NamePosition::Type),
            GeneratedStyle::generated(NamePosition::ClassName),
        ] {
            for (ty, unwritable) in [
                (
                    &through_anonymous,
                    Unwritable::AnonymousNamespace("(anonymous namespace)::X".into()),
                ),
                (&lambda, Unwritable::Unnameable(UnnameableReason::Lambda)),
                (&too_wide, Unwritable::Value(i128::MAX)),
            ] {
                let nested = specialization("ns::Box", vec![TemplateArg::Type(ty.clone())]);
                assert_eq!(
                    nested.pointer().try_render(style),
                    Err(unwritable.clone()),
                    "{style:?}"
                );
                assert_eq!(ty.try_render(style), Err(unwritable), "{style:?}");
            }
        }
        assert_eq!(
            through_anonymous.render(Style::CLANG),
            "(anonymous namespace)::X"
        );
        assert_eq!(lambda.render(Style::MARKER), "(lambda at a.h:3:5)");
    }

    #[test]
    fn anonymous_namespaces_are_never_generated() {
        let anonymous = || {
            CppName::in_scopes_of(
                [
                    (ScopeKind::Namespace, "n"),
                    (ScopeKind::AnonymousNamespace, "(anonymous namespace)"),
                ],
                "S",
            )
        };
        let plain_s = CppType::named(plain(anonymous()));
        assert_eq!(plain_s.render(Style::CLANG), "n::(anonymous namespace)::S");
        assert_eq!(
            plain_s.try_render(generated()),
            Err(Unwritable::AnonymousNamespace(
                "n::(anonymous namespace)::S".into()
            ))
        );
        assert!(plain_s.try_render(GeneratedStyle::GLOBAL_CLANG).is_err());
        let in_argument = specialization("ns::Box", vec![TemplateArg::Type(plain_s)]);
        assert!(in_argument.try_render(generated()).is_err());
        let aliased = anonymous().hidden(None, "n::S_autocxx_unshadowed".into());
        assert_eq!(
            CppType::named(plain(aliased.clone())).try_render(generated()),
            Ok("::n::S_autocxx_unshadowed".into())
        );
        assert_eq!(
            CppType::named(plain(aliased.member("Inner"))).try_render(generated()),
            Ok("::n::S_autocxx_unshadowed::Inner".into())
        );
        let keyed = CppType::named(plain(
            anonymous().hidden(Some("struct"), "n::S_autocxx_unshadowed".into()),
        ));
        assert!(keyed.try_render(generated()).is_err());
        assert_eq!(
            keyed.try_render(GeneratedStyle::generated(NamePosition::ClassName)),
            Ok("::n::S_autocxx_unshadowed".into())
        );
    }

    /// Equal types are one key, whatever builds them.
    #[test]
    fn equal_types_are_one_key() {
        let a = specialization(
            "ns::T",
            vec![TemplateArg::Type(function(int(), vec![int()]).pointer())],
        );
        let b = specialization(
            "ns::T",
            vec![TemplateArg::Type(function(int(), vec![int()]).pointer())],
        );
        let mut seen = HashSet::new();
        assert!(seen.insert(a));
        assert!(!seen.insert(b));
        assert!(seen.insert(specialization(
            "ns::T",
            vec![TemplateArg::Type(function(int(), vec![]).pointer())],
        )));
    }
}
