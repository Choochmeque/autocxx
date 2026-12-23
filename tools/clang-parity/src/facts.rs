// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Each producer's facts translated into one form: entities by a key both
//! sides can write, each with named facts as text.
//!
//! The extractor keys a type by its declaration and names calling
//! conventions as Clang does; the engine keeps a name in each type and
//! bindgen's spellings. Both are brought to [`crate::ty::Ty`] here, and
//! nothing asks either producer to change.

use std::collections::{BTreeMap, HashMap, HashSet};

use autocxx_clang::model::{
    Access, Builtin, Decl, Entity as IrEntity, ExceptionSpecKind, Function, FunctionRole,
    InheritancePath, InheritedMember, InheritedState, MemberRef, NamedType, Record, RefQualifier,
    Shape as IrShape, SpecialMember, Tag, TemplateArg, TypeId,
};
use autocxx_clang::TranslationUnit;
use serde_json::Value;

use crate::ty::{engine_function_pointers, from_cpp_spelling, from_engine, Shape, Ty, Widths};

/// One side's facts: entity key to entity.
pub type Facts = BTreeMap<String, Entity>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entity {
    /// The key a second, looser match uses: name and parameter count.
    pub loose_key: Option<String>,
    /// From a system header and not selected: compared when the other side
    /// has it, not counted when only this side does.
    pub out_of_scope: bool,
    pub facts: BTreeMap<String, String>,
}

/// Facts one producer does not have by design, with the reason. Listed once
/// in the report; never failures.
pub const ABSENT_BY_DESIGN: &[(&str, Side, &str)] = &[
    (
        "record.field_offset",
        Side::Engine,
        "bindgen is run with layout tests off and the engine keeps no field offsets",
    ),
    (
        "exception.noexcept",
        Side::Engine,
        "the engine keeps the exception specification as written; the resolved answer exists only for function types inside signatures",
    ),
    (
        "identity.usr",
        Side::Engine,
        "the engine has a USR only for class template members",
    ),
    (
        "method.explicit",
        Side::Engine,
        "the engine's function facts do not carry `explicit`",
    ),
    (
        "special.assignment",
        Side::Engine,
        "the engine keeps `operator=` with its class, not as a function",
    ),
    (
        "special.trivial",
        Side::Engine,
        "the engine has triviality only for the destructor, from its own analysis",
    ),
    (
        "record.data_size",
        Side::Engine,
        "bindgen reports size and alignment only",
    ),
    (
        "record.bitfield",
        Side::Engine,
        "bindgen packs bitfields into storage units and the engine keeps the units",
    ),
    (
        "inherited.entity",
        Side::Engine,
        "for a class with a base bindgen could not name, a template specialization, the engine's lookup answers no name",
    ),
    (
        "special.volatile_copy_constructor",
        Side::Engine,
        "the engine keeps no slot for a copy constructor from a volatile source",
    ),
    (
        "special.volatile_move_constructor",
        Side::Engine,
        "the engine keeps no slot for a move constructor from a volatile source",
    ),
];

/// The engine's special member slots, each of which a class has or has not.
const SPECIAL_SLOTS: [&str; 6] = [
    "default_constructor",
    "destructor",
    "const_copy_constructor",
    "non_const_copy_constructor",
    "move_constructor",
    "const_move_constructor",
];

/// The fact of a class whose implicit members Clang did not declare, so that
/// the extractor has no answer for the slots no declaration fills.
pub const UNDECLARED: &str = "special.undeclared";

/// Values one producer writes where it has no answer for the fact, with the
/// reason: a fact with such a value is absent by design, as one of
/// [`ABSENT_BY_DESIGN`] is.
pub const ABSENT_VALUES: &[(&str, Side, &str, &str)] = &[
    (
        "exception.kind",
        Side::Engine,
        "implicit",
        "libclang reports a defaulted member's specification before Clang evaluated it",
    ),
    (
        UNDECLARED,
        Side::Clang,
        "true",
        "Clang declared no implicit member of the class, so the extractor has no answer for an empty slot",
    ),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Side {
    Engine,
    Clang,
}

/// Whether `fact` is absent by design on `side`.
#[must_use]
pub fn absent_by_design(fact: &str, side: Side) -> bool {
    ABSENT_BY_DESIGN
        .iter()
        .any(|(f, s, _)| *s == side && (fact == *f || fact.starts_with(&format!("{f}."))))
}

/// Whether `value` of `fact` on `side` is one of [`ABSENT_VALUES`].
#[must_use]
pub fn absent_value(fact: &str, side: Side, value: &str) -> bool {
    ABSENT_VALUES
        .iter()
        .any(|(f, s, v, _)| *f == fact && *s == side && *v == value)
}

/// What the translation of names and types needs from the extractor's
/// answer: the widths of the target, the inline namespaces and what each
/// alias stands for.
#[derive(Debug, Clone)]
pub struct Context {
    pub widths: Widths,
    pub inline_namespaces: HashSet<String>,
    pub aliases: HashMap<String, Ty>,
    /// Whether the standard parsed at makes an exception specification part
    /// of the function's type (C++17 on), which is when the engine resolves
    /// `noexcept(expr)` to the answer.
    pub exception_in_type: bool,
    /// Each specialization the extractor holds with trailing default
    /// arguments, as written in full, to how it is written shortest: a
    /// producer may spell either.
    pub shortest: HashMap<String, Ty>,
    /// Namespaces and classes of system headers nothing selected: what the
    /// engine reads of them is outside the selection, as it is for the
    /// extractor.
    pub system_scopes: HashSet<String>,
}

impl Context {
    #[must_use]
    pub fn of(tu: &TranslationUnit, args: &[String]) -> Self {
        let target = tu.target();
        let widths = Widths {
            pointer: target.pointer_bits,
            long: target.long_bits,
        };
        let inline_namespaces = tu
            .decls()
            .iter()
            .filter(|d| matches!(&d.entity, IrEntity::Namespace(n) if n.is_inline.is_yes()))
            .map(|d| d.name.clone())
            .collect();
        let mut cx = Self {
            widths,
            inline_namespaces,
            aliases: HashMap::new(),
            exception_in_type: exception_in_type(args),
            shortest: HashMap::new(),
            system_scopes: HashSet::new(),
        };
        let aliases = tu
            .decls()
            .iter()
            .filter_map(|d| {
                let alias = d.as_alias()?;
                Some((
                    cx.name(&d.qualified_name),
                    ir_type(tu, &cx, alias.canonical),
                ))
            })
            .collect();
        cx.aliases = aliases;
        let shortest = tu
            .types()
            .iter()
            .filter_map(|t| {
                let IrShape::Named(n) = &t.shape else {
                    return None;
                };
                if n.defaults == 0 {
                    return None;
                }
                let name = cx.name(&tu.decl(n.decl)?.qualified_name);
                let mut args = template_args(tu, &cx, n, 0);
                let full = Ty::new(Shape::Named {
                    name: name.clone(),
                    args: args.clone(),
                })
                .to_string();
                args.truncate(args.len().saturating_sub(n.defaults));
                Some((full, Ty::new(Shape::Named { name, args })))
            })
            .collect();
        cx.shortest = shortest;
        let selected: HashSet<String> = tu
            .decls()
            .iter()
            .filter(|d| d.included_for(autocxx_clang::model::Reason::Selected))
            .map(|d| cx.name(&d.qualified_name))
            .collect();
        let mut system_scopes: HashSet<String> = tu
            .decls()
            .iter()
            .filter(|d| {
                matches!(
                    d.entity,
                    IrEntity::Namespace(_)
                        | IrEntity::Record(_)
                        | IrEntity::ClassTemplate(_)
                        | IrEntity::Alias(_)
                ) && in_system_header(tu, d)
            })
            .map(|d| cx.name(&d.qualified_name))
            .filter(|n| !selected.contains(n))
            .collect();
        // The namespaces of declarations which are no system header's are
        // kept: a user header may open `std` to specialize something in it,
        // and what it declares there is matched by name all the same.
        system_scopes.retain(|n| !n.is_empty());
        cx.system_scopes = system_scopes;
        cx
    }

    /// Whether the engine's `name` lies in a system header's scope nothing
    /// selected.
    #[must_use]
    pub fn outside_selection(&self, name: &str) -> bool {
        let name = name.split('(').next().unwrap_or(name);
        // Namespaces C++ reserves for the implementation, where the extractor
        // has no row when nothing selected uses them.
        let top = name.split("::").next().unwrap_or(name);
        let reserved = top == "std"
            || top.starts_with("__")
            || (top.starts_with('_') && top.chars().nth(1).is_some_and(char::is_uppercase));
        if reserved {
            return true;
        }
        let mut prefix = String::new();
        for part in name.split("::") {
            if !prefix.is_empty() {
                prefix.push_str("::");
            }
            prefix.push_str(part);
            if self.system_scopes.contains(&prefix) {
                return true;
            }
        }
        false
    }

    /// A qualified name without its inline and anonymous namespaces, the
    /// template arguments of its scopes and its leading `::`. bindgen names a declaration of an anonymous namespace as
    /// one of the namespace around it.
    #[must_use]
    pub fn name(&self, qualified: &str) -> String {
        let qualified = qualified.trim_start_matches("::");
        let mut out = Vec::new();
        let mut depth = 0usize;
        let mut segment = String::new();
        let mut chars = qualified.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '<' | '(' => depth += 1,
                '>' | ')' => depth = depth.saturating_sub(1),
                ':' if depth == 0 && chars.peek() == Some(&':') => {
                    chars.next();
                    out.push(std::mem::take(&mut segment));
                    continue;
                }
                _ => {}
            }
            segment.push(c);
        }
        let last = segment;
        // bindgen names a member of a class template specialization as one
        // of the template: `ByEnum<int>::Node` is `ByEnum::Node`.
        let mut kept: Vec<String> = out
            .into_iter()
            .filter(|s| s != ANONYMOUS_NAMESPACE && !self.inline_namespaces.contains(s))
            .map(|s| s.split('<').next().map_or_else(String::new, str::to_string))
            .collect();
        kept.push(last);
        kept.join("::")
    }

    /// A type as Clang spells it in the engine's records, in the comparison
    /// form.
    #[must_use]
    pub fn spelled_type(&self, text: &str) -> Ty {
        self.normalized(from_cpp_spelling(text, self.widths))
    }

    fn normalized(&self, t: Ty) -> Ty {
        t.map_named(&mut |name, args| {
            let name = self.name(&name);
            match self.aliases.get(&name) {
                Some(target) if args.is_empty() => target.clone(),
                _ => {
                    let t = Ty::new(Shape::Named { name, args });
                    self.shortest.get(&t.to_string()).cloned().unwrap_or(t)
                }
            }
        })
    }

    /// An engine type in the comparison form: names without inline
    /// namespaces, each alias replaced by the type it stands for.
    #[must_use]
    pub fn engine_type(&self, v: &Value) -> Ty {
        let t = from_engine(v, self.widths).unwrap_or_else(|text| Ty::new(Shape::Opaque(text)));
        self.normalized(engine_function_pointers(t))
    }
}

const ANONYMOUS_NAMESPACE: &str = "(anonymous namespace)";

/// Whether the last `-std=` of `args` names C++17 or a later standard; the
/// extractor's default, C++17, where none does.
#[must_use]
pub fn exception_in_type(args: &[String]) -> bool {
    args.iter()
        .rev()
        .find_map(|a| a.strip_prefix("-std="))
        .is_none_or(|std| {
            let version = std.trim_start_matches("gnu++").trim_start_matches("c++");
            !matches!(version, "98" | "03" | "0x" | "11" | "1y" | "14")
        })
}

/// A named type as the engine names it: a `std::array` is the array it
/// holds.
fn as_engine_names(name: String, args: Vec<Ty>) -> Shape {
    if let [first, second] = args.as_slice() {
        if name == "std::array" {
            if let Shape::Opaque(n) = &second.shape {
                if let Ok(n) = n.parse() {
                    return Shape::Array(Box::new(first.clone()), Some(n));
                }
            }
        }
    }
    Shape::Named { name, args }
}

/// The template arguments of `n`, every one.
fn template_args(tu: &TranslationUnit, cx: &Context, n: &NamedType, depth: usize) -> Vec<Ty> {
    n.args
        .iter()
        .flatten()
        .map(|a| match a {
            TemplateArg::Type(id) => ir_type_at(tu, cx, *id, depth + 1),
            TemplateArg::Integral { value, .. } => Ty::new(Shape::Opaque(value.to_string())),
            other => Ty::new(Shape::Opaque(format!("{other:?}"))),
        })
        .collect()
}

fn builtin_name(b: Builtin, bits: Option<u64>) -> String {
    let int = |signed: bool| {
        bits.map_or_else(
            || format!("{b:?}"),
            |n| format!("{}{n}", if signed { 'i' } else { 'u' }),
        )
    };
    match b {
        Builtin::Void => "void".into(),
        Builtin::Bool => "bool".into(),
        Builtin::Char => "char".into(),
        Builtin::SignedChar
        | Builtin::Short
        | Builtin::Int
        | Builtin::Long
        | Builtin::LongLong
        | Builtin::Int128 => int(true),
        Builtin::UnsignedChar
        | Builtin::UnsignedShort
        | Builtin::UnsignedInt
        | Builtin::UnsignedLong
        | Builtin::UnsignedLongLong
        | Builtin::UnsignedInt128 => int(false),
        Builtin::WChar => "wchar".into(),
        Builtin::Char8 => "char8".into(),
        Builtin::Char16 => "char16".into(),
        Builtin::Char32 => "char32".into(),
        Builtin::Float => "f32".into(),
        Builtin::Double => "f64".into(),
        Builtin::LongDouble => "long_double".into(),
        Builtin::Float128 => "float128".into(),
        Builtin::NullPtr => "nullptr".into(),
        Builtin::Float16 | Builtin::Half | Builtin::BFloat16 => format!("{b:?}"),
    }
}

/// The canonical type of `id` in the comparison form.
#[must_use]
pub fn ir_type(tu: &TranslationUnit, cx: &Context, id: TypeId) -> Ty {
    ir_type_at(tu, cx, id, 0)
}

const MAX_DEPTH: usize = 64;

fn ir_type_at(tu: &TranslationUnit, cx: &Context, id: TypeId, depth: usize) -> Ty {
    let Some(t) = tu.canonical(id) else {
        return Ty::new(Shape::Opaque(format!("dangling {}", id.index())));
    };
    if depth > MAX_DEPTH {
        return Ty::new(Shape::Opaque(t.spelling.clone()));
    }
    let sub = |id: TypeId| Box::new(ir_type_at(tu, cx, id, depth + 1));
    let shape = match &t.shape {
        IrShape::Builtin { builtin, size_bits } => {
            Shape::Builtin(builtin_name(*builtin, *size_bits))
        }
        IrShape::Named(n) => {
            let name = tu
                .decl(n.decl)
                .map_or_else(|| t.spelling.clone(), |d| cx.name(&d.qualified_name));
            let mut args = template_args(tu, cx, n, depth);
            // The shortest spelling, which both producers can write.
            args.truncate(args.len().saturating_sub(n.defaults));
            as_engine_names(name, args)
        }
        IrShape::Pointer(p) => Shape::Pointer(sub(*p)),
        IrShape::LvalueReference(p) => Shape::LvalueReference(sub(*p)),
        IrShape::RvalueReference(p) => Shape::RvalueReference(sub(*p)),
        IrShape::Array { element, size } => Shape::Array(sub(*element), *size),
        IrShape::Function(f) => Shape::Function {
            params: f
                .params
                .iter()
                .map(|p| ir_type_at(tu, cx, *p, depth + 1).unqualified())
                .collect(),
            ret: Box::new(ir_type_at(tu, cx, f.ret, depth + 1).unqualified()),
            variadic: f.variadic,
        },
        _ => Shape::Opaque(t.spelling.clone()),
    };
    Ty {
        is_const: t.cv.is_const,
        is_volatile: t.cv.is_volatile,
        shape,
    }
}

/// The key of a function: qualified name, parameter types and the
/// qualifiers of the object it is called on.
#[must_use]
pub fn function_key(name: &str, params: &[Ty], quals: &str) -> String {
    let params: Vec<String> = params.iter().map(ToString::to_string).collect();
    format!("fn {name}({}){quals}", params.join(", "))
}

fn quals(is_const: bool, is_volatile: bool, ref_qualifier: &str) -> String {
    let mut q = String::new();
    if is_const {
        q.push_str(" const");
    }
    if is_volatile {
        q.push_str(" volatile");
    }
    match ref_qualifier {
        "lvalue" => q.push_str(" &"),
        "rvalue" => q.push_str(" &&"),
        _ => {}
    }
    q
}

const fn access(a: Access) -> &'static str {
    match a {
        Access::Public => "public",
        Access::Protected => "protected",
        Access::Private => "private",
        Access::None => "none",
    }
}

const fn exception_kind(k: ExceptionSpecKind) -> &'static str {
    match k {
        ExceptionSpecKind::None => "none",
        ExceptionSpecKind::Throw => "throw()",
        ExceptionSpecKind::Dynamic => "throw(T)",
        ExceptionSpecKind::MsAny => "throw(...)",
        ExceptionSpecKind::NothrowAttribute => "nothrow",
        ExceptionSpecKind::Noexcept => "noexcept",
        ExceptionSpecKind::NoexceptDependent
        | ExceptionSpecKind::NoexceptFalse
        | ExceptionSpecKind::NoexceptTrue => "noexcept(expr)",
        ExceptionSpecKind::Implicit => "implicit",
        ExceptionSpecKind::Uninstantiated => "uninstantiated",
        ExceptionSpecKind::Unparsed => "unparsed",
    }
}

/// An exception specification kind as the engine answers it: from C++17 the
/// engine reads a `noexcept(expr)` from the canonical function type, where
/// Clang made `noexcept(true)` plain `noexcept` and `noexcept(false)` none.
const fn resolved_exception_kind(k: ExceptionSpecKind, exception_in_type: bool) -> &'static str {
    match k {
        ExceptionSpecKind::NoexceptTrue if exception_in_type => "noexcept",
        ExceptionSpecKind::NoexceptFalse if exception_in_type => "none",
        other => exception_kind(other),
    }
}

/// The engine's (libclang's) name for an exception specification kind, in
/// the extractor's terms.
#[must_use]
pub fn engine_exception_kind(k: &str) -> &str {
    match k {
        "None" => "none",
        "DynamicNone" => "throw()",
        "Dynamic" => "throw(T)",
        "MsAny" => "throw(...)",
        "NoThrow" => "nothrow",
        "BasicNoexcept" => "noexcept",
        "ComputedNoexcept" => "noexcept(expr)",
        "Unevaluated" => "implicit",
        "Uninstantiated" => "uninstantiated",
        "Unparsed" => "unparsed",
        other => other,
    }
}

const fn special(s: SpecialMember) -> &'static str {
    match s {
        SpecialMember::DefaultConstructor => "default_constructor",
        SpecialMember::CopyConstructor => "copy_constructor",
        SpecialMember::MoveConstructor => "move_constructor",
        SpecialMember::CopyAssignment => "copy_assignment",
        SpecialMember::MoveAssignment => "move_assignment",
        SpecialMember::Destructor => "destructor",
    }
}

/// The engine's (bindgen's) name for a declared special member.
#[must_use]
pub fn engine_special(s: &str) -> &str {
    match s {
        "DefaultConstructor" => "default_constructor",
        "CopyConstructor" => "copy_constructor",
        "MoveConstructor" => "move_constructor",
        "Destructor" => "destructor",
        "AssignmentOperator" => "assignment",
        other => other,
    }
}

fn yes(a: autocxx_clang::model::Answer) -> String {
    a.known()
        .map_or_else(|| "unresolved".into(), |b| b.to_string())
}

/// A class template or one of its specializations, whose special members the
/// engine does not analyse.
const fn templated(d: &Decl) -> bool {
    match &d.entity {
        IrEntity::Record(r) => r.template.is_some(),
        IrEntity::ClassTemplate(_) => true,
        _ => false,
    }
}

/// A declaration's file is a system header.
fn in_system_header(tu: &TranslationUnit, d: &Decl) -> bool {
    d.location
        .and_then(|l| tu.file(l.file))
        .is_some_and(|f| f.system)
}

/// The extractor's facts, keyed as [`engine_facts`] keys the engine's.
#[must_use]
pub fn clang_facts(tu: &TranslationUnit, cx: &Context) -> Facts {
    let mut out = Facts::new();
    let mut specials: BTreeMap<String, Entity> = BTreeMap::new();
    for d in tu.decls() {
        if d.invalid {
            continue;
        }
        let out_of_scope =
            in_system_header(tu, d) && !d.included_for(autocxx_clang::model::Reason::Selected);
        let name = cx.name(&d.qualified_name);
        if scaffolding(&name) {
            continue;
        }
        let mut e = Entity {
            out_of_scope,
            ..Entity::default()
        };
        if let Some(usr) = &d.usr {
            e.facts.insert("identity.usr".into(), usr.clone());
        }
        let key = match &d.entity {
            IrEntity::Record(r) => {
                if r.template.is_some() || d.implicit.is_yes() {
                    continue;
                }
                // Where Clang declared every implicit member, a slot no
                // declaration fills is one the class does not have.
                let entry = specials.entry(format!("special {name}")).or_default();
                entry.out_of_scope = out_of_scope;
                if r.special_members.is_some() {
                    for slot in SPECIAL_SLOTS {
                        entry
                            .facts
                            .entry(format!("special.{slot}"))
                            .or_insert_with(|| "not_present".into());
                    }
                } else {
                    entry.facts.insert(UNDECLARED.into(), "true".into());
                }
                record_facts(tu, cx, r, &mut e);
                for (member, inherited) in inherited_facts(tu, cx, r) {
                    out.insert(
                        format!("inherited {name}::{member}"),
                        Entity {
                            out_of_scope,
                            facts: inherited,
                            ..Entity::default()
                        },
                    );
                }
                format!("record {name}")
            }
            IrEntity::Enum(en) => {
                enum_facts(tu, cx, en, &mut e);
                format!("enum {name}")
            }
            IrEntity::Function(f) => {
                if f.template_pattern.is_yes() || f.template_args.is_some() {
                    continue;
                }
                note_special_member(tu, cx, d, f, out_of_scope, &mut specials);
                if d.implicit.is_yes() {
                    continue;
                }
                let (key, loose) = function_facts(tu, cx, d, f, &name, &mut e);
                // The engine holds `operator=` only as the class's slot.
                if f.method.as_ref().is_some_and(|m| {
                    matches!(
                        m.special,
                        Some(SpecialMember::CopyAssignment | SpecialMember::MoveAssignment)
                    )
                }) {
                    continue;
                }
                e.loose_key = Some(loose);
                key
            }
            IrEntity::Alias(_) => {
                e.facts.insert("kind".into(), "typedef".into());
                format!("typedef {name}")
            }
            // bindgen reports a class template as a record of no layout.
            IrEntity::ClassTemplate(_) => {
                e.facts.insert("kind".into(), "record".into());
                format!("record {name}")
            }
            _ => continue,
        };
        out.insert(key, e);
    }
    for (class, mut s) in specials {
        // Implicit destructors are trivial when Clang says so.
        if let Some(d) = tu.find_record_destructor(&class, cx) {
            s.facts
                .entry("special.destructor_trivial".into())
                .or_insert(d);
        }
        out.insert(class, s);
    }
    out
}

/// Writes a special member into its class's slot, in the engine's terms: a
/// deleted one is not present, an implicit one implicit, another by access.
fn note_special_member(
    tu: &TranslationUnit,
    cx: &Context,
    d: &Decl,
    f: &Function,
    out_of_scope: bool,
    specials: &mut BTreeMap<String, Entity>,
) {
    let (Some(m), Some(parent)) = (
        &f.method,
        d.parent.and_then(|p| tu.decl(p)).filter(|p| !templated(p)),
    ) else {
        return;
    };
    let Some(s) = m.special else {
        return;
    };
    let class = cx.name(&parent.qualified_name);
    let entry = specials.entry(format!("special {class}")).or_default();
    entry.out_of_scope = out_of_scope;
    let state = if f.deleted.is_yes() {
        "not_present"
    } else if d.implicit.is_yes() {
        "implicit"
    } else {
        access(d.access)
    };
    entry
        .facts
        .insert(special_slot(tu, cx, s, f), state.to_string());
    if s == SpecialMember::Destructor && !d.implicit.is_yes() {
        entry
            .facts
            .insert("special.destructor_trivial".into(), yes(m.trivial));
    }
}

fn enum_facts(tu: &TranslationUnit, cx: &Context, en: &autocxx_clang::model::Enum, e: &mut Entity) {
    e.facts.insert("kind".into(), "enum".into());
    e.facts.insert("enum.scoped".into(), yes(en.scoped));
    if let Some(u) = en.underlying {
        e.facts
            .insert("enum.underlying".into(), ir_type(tu, cx, u).to_string());
    }
    let values: Vec<String> = en
        .enumerators
        .iter()
        .map(|v| format!("{}={}", v.name, v.value))
        .collect();
    e.facts.insert("enum.enumerators".into(), values.join(" "));
}

/// The engine's slot for a special member: copy constructors by whether
/// they take a `const` source.
fn special_slot(tu: &TranslationUnit, cx: &Context, s: SpecialMember, f: &Function) -> String {
    let source = f
        .params
        .first()
        .map(|p| ir_type(tu, cx, p.ty.ty).shape)
        .and_then(|shape| match shape {
            Shape::LvalueReference(t) | Shape::RvalueReference(t) => {
                Some((t.is_const, t.is_volatile))
            }
            _ => None,
        });
    let slot = match (s, source) {
        (SpecialMember::CopyConstructor, Some((_, true))) => "volatile_copy_constructor",
        (SpecialMember::CopyConstructor, Some((true, false))) => "const_copy_constructor",
        (SpecialMember::CopyConstructor, _) => "non_const_copy_constructor",
        (SpecialMember::MoveConstructor, Some((_, true))) => "volatile_move_constructor",
        (SpecialMember::MoveConstructor, Some((true, false))) => "const_move_constructor",
        (SpecialMember::MoveConstructor, _) => "move_constructor",
        (SpecialMember::CopyAssignment | SpecialMember::MoveAssignment, _) => {
            return format!("special.assignment.{}", special(s));
        }
        (other, _) => special(other),
    };
    format!("special.{slot}")
}

trait Destructors {
    fn find_record_destructor(&self, class_key: &str, cx: &Context) -> Option<String>;
}

impl Destructors for TranslationUnit {
    fn find_record_destructor(&self, class_key: &str, cx: &Context) -> Option<String> {
        let class = class_key.strip_prefix("special ")?;
        self.decls().iter().find_map(|d| {
            let f = d.as_function()?;
            let m = f.method.as_ref()?;
            let parent = d.parent.and_then(|p| self.decl(p))?;
            (m.special == Some(SpecialMember::Destructor)
                && cx.name(&parent.qualified_name) == class)
                .then(|| yes(m.trivial))
        })
    }
}

fn record_facts(tu: &TranslationUnit, cx: &Context, r: &Record, e: &mut Entity) {
    let tag = match r.tag {
        Tag::Struct => "struct",
        Tag::Class => "class",
        Tag::Union => "union",
    };
    e.facts.insert("kind".into(), "record".into());
    e.facts.insert("record.class_key".into(), tag.into());
    if let Some(l) = r.layout {
        e.facts.insert("record.size".into(), l.size.to_string());
        e.facts.insert("record.align".into(), l.align.to_string());
        e.facts
            .insert("record.data_size".into(), l.data_size.to_string());
    }
    e.facts
        .insert("record.abstract".into(), yes(r.traits.is_abstract));
    e.facts
        .insert("record.final".into(), yes(r.traits.is_final));
    if r.detail == autocxx_clang::model::Detail::Full {
        let (bitfields, fields): (Vec<_>, Vec<_>) =
            r.fields.iter().partition(|f| f.bit_width.is_some());
        for f in bitfields {
            if let Some(w) = f.bit_width {
                e.facts
                    .insert(format!("record.bitfield.{}", f.name), w.to_string());
            }
        }
        let names: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
        e.facts.insert("record.fields".into(), names.join(" "));
        for f in fields {
            e.facts.insert(
                format!("record.field_type.{}", f.name),
                ir_type(tu, cx, f.ty.ty).to_string(),
            );
            e.facts.insert(
                format!("record.field_access.{}", f.name),
                (f.access == Access::Public).to_string(),
            );
            if let Some(o) = f.offset_bits {
                e.facts
                    .insert(format!("record.field_offset.{}", f.name), o.to_string());
            }
        }
        let bases: Vec<String> = r
            .bases
            .iter()
            .map(|b| {
                let name = ir_type(tu, cx, b.ty).to_string();
                format!(
                    "{name}:{}:{}",
                    if b.access == Access::Public {
                        "public"
                    } else {
                        "nonpublic"
                    },
                    if b.is_virtual.is_yes() {
                        "virtual"
                    } else {
                        "direct"
                    }
                )
            })
            .collect();
        e.facts.insert("record.bases".into(), sorted(bases));
    }
}

/// Whether an inherited member is a special member, which lookup through
/// the class does not inherit as a member of a name.
fn special_member(tu: &TranslationUnit, m: &InheritedMember) -> bool {
    if m.name.starts_with('~') || m.name == "operator=" {
        return true;
    }
    let MemberRef::Decl(d) = m.member else {
        return false;
    };
    tu.decl(d)
        .and_then(Decl::as_function)
        .is_some_and(|f| matches!(f.role, FunctionRole::Constructor | FunctionRole::Destructor))
}

/// What qualified lookup into the record finds for each name it has
/// through its bases, as the engine's records give it: one entry a name.
fn inherited_facts(
    tu: &TranslationUnit,
    cx: &Context,
    r: &Record,
) -> BTreeMap<String, BTreeMap<String, String>> {
    let mut by_name: BTreeMap<&str, Vec<&InheritedMember>> = BTreeMap::new();
    for m in r.inherited.iter().filter(|m| !special_member(tu, m)) {
        by_name.entry(m.name.as_str()).or_default().push(m);
    }
    by_name
        .into_iter()
        .map(|(name, members)| {
            let mut facts = BTreeMap::new();
            facts.insert("kind".into(), "inherited".into());
            let visible: Vec<&&InheritedMember> = members
                .iter()
                .filter(|m| m.state == InheritedState::Visible)
                .collect();
            let state = if !visible.is_empty() {
                "visible"
            } else if members.iter().any(|m| m.state == InheritedState::Ambiguous) {
                "ambiguous"
            } else {
                "hidden"
            };
            facts.insert("inherited.state".into(), state.into());
            if !visible.is_empty() {
                let mut from: Vec<String> = visible
                    .iter()
                    .filter_map(|m| tu.decl(m.declaring_class))
                    .map(|d| cx.name(&d.qualified_name))
                    .collect();
                from.sort();
                from.dedup();
                facts.insert("inherited.from".into(), from.join(" "));
                let using = visible
                    .iter()
                    .find(|m| m.path == InheritancePath::UsingDeclaration);
                let path = match using {
                    Some(m) => {
                        facts.insert("inherited.access".into(), access(m.access).into());
                        "using"
                    }
                    None if visible
                        .iter()
                        .any(|m| m.path == InheritancePath::DirectBase) =>
                    {
                        "direct"
                    }
                    None => "indirect",
                };
                facts.insert("inherited.path".into(), path.into());
            }
            (name.to_string(), facts)
        })
        .collect()
}

/// Bases in one order: the engine keeps named bases apart from template
/// specializations, so declaration order is not on both sides.
fn sorted(mut bases: Vec<String>) -> String {
    bases.sort();
    bases.join(" ")
}

fn function_facts(
    tu: &TranslationUnit,
    cx: &Context,
    d: &Decl,
    f: &Function,
    name: &str,
    e: &mut Entity,
) -> (String, String) {
    let params: Vec<Ty> = f
        .params
        .iter()
        .map(|p| ir_type(tu, cx, p.ty.ty).unqualified())
        .collect();
    let (is_const, is_volatile, rq) = f.method.as_ref().map_or((false, false, "none"), |m| {
        (
            m.is_const.is_yes(),
            m.is_volatile.is_yes(),
            match m.ref_qualifier {
                RefQualifier::None => "none",
                RefQualifier::Lvalue => "lvalue",
                RefQualifier::Rvalue => "rvalue",
            },
        )
    });
    let key = function_key(name, &params, &quals(is_const, is_volatile, rq));
    let loose = format!("fn {name}/{}", params.len());
    let ret = if matches!(f.role, FunctionRole::Constructor | FunctionRole::Destructor) {
        Ty::builtin("void")
    } else {
        ir_type(tu, cx, f.ret.ty).unqualified()
    };
    let facts = &mut e.facts;
    facts.insert("kind".into(), "function".into());
    facts.insert("function.return".into(), ret.to_string());
    let rendered: Vec<String> = params.iter().map(ToString::to_string).collect();
    facts.insert("function.params".into(), rendered.join(", "));
    facts.insert("function.variadic".into(), yes(f.variadic));
    facts.insert("function.deleted".into(), yes(f.deleted));
    facts.insert("function.defaulted".into(), yes(f.explicitly_defaulted));
    if d.access != Access::None {
        facts.insert("access".into(), access(d.access).into());
    }
    facts.insert(
        "exception.kind".into(),
        resolved_exception_kind(f.exception.kind, cx.exception_in_type).into(),
    );
    facts.insert("exception.noexcept".into(), yes(f.exception.noexcept));
    if let Some(m) = &f.method {
        facts.insert("method.const".into(), is_const.to_string());
        facts.insert("method.volatile".into(), is_volatile.to_string());
        facts.insert("method.ref_qualifier".into(), rq.into());
        facts.insert("method.static".into(), yes(m.is_static));
        facts.insert("method.virtual".into(), yes(m.is_virtual));
        facts.insert("method.pure".into(), yes(m.pure));
        facts.insert("method.explicit".into(), yes(m.explicit));
        facts.insert(
            "special.kind".into(),
            m.special.map_or("none", special).into(),
        );
    }
    (key, loose)
}

/// A value of an engine record as text, `null` as absent.
fn text(v: &Value, key: &str) -> Option<String> {
    match v.get(key)? {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

fn flag(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// Engine names that are the engine's own scaffolding in the parsed header,
/// never anything a directive asked for.
#[must_use]
pub fn scaffolding(name: &str) -> bool {
    name.starts_with("__autocxx")
        || name.contains("::__autocxx")
        || name.starts_with("autocxx_")
        // cxx.h, which the engine includes and binds as types of its own.
        || name.starts_with("rust::")
}

/// The engine's facts, keyed as [`clang_facts`] keys the extractor's.
#[must_use]
pub fn engine_facts(
    entities: &[Value],
    specials: &[Value],
    inherited: &[Value],
    cx: &Context,
) -> Facts {
    let mut out = Facts::new();
    for v in entities {
        let (Some(kind), Some(cpp)) = (text(v, "kind"), text(v, "cpp")) else {
            continue;
        };
        let name = cx.name(&cpp);
        if scaffolding(&name) {
            continue;
        }
        let mut e = Entity {
            out_of_scope: cx.outside_selection(&name),
            ..Entity::default()
        };
        let key = match kind.as_str() {
            "record" => {
                engine_record(v, cx, &mut e);
                format!("record {name}")
            }
            "enum" => {
                engine_enum(v, &mut e);
                format!("enum {name}")
            }
            "function" => {
                let (key, loose) = engine_function(v, cx, &name, &mut e);
                e.loose_key = Some(loose);
                key
            }
            "typedef" => {
                e.facts.insert("kind".into(), "typedef".into());
                format!("typedef {name}")
            }
            "ignored" => {
                e.facts.insert("kind".into(), "ignored".into());
                e.facts
                    .insert("ignored.why".into(), text(v, "why").unwrap_or_default());
                format!("ignored {name}")
            }
            _ => continue,
        };
        out.insert(key, e);
    }
    for v in specials {
        let Some(cpp) = text(v, "cpp") else {
            continue;
        };
        let name = cx.name(&cpp);
        if scaffolding(&name) {
            continue;
        }
        let mut e = Entity::default();
        for slot in SPECIAL_SLOTS {
            if let Some(state) = text(v, slot) {
                let state = match state.as_str() {
                    "Public" => "public".to_string(),
                    "Protected" => "protected".to_string(),
                    "Private" => "private".to_string(),
                    other => other.to_string(),
                };
                e.facts.insert(format!("special.{slot}"), state);
            }
        }
        if let Some(t) = text(v, "destructor_is_trivial") {
            e.facts.insert("special.destructor_trivial".into(), t);
        }
        out.insert(format!("special {name}"), e);
    }
    for v in inherited {
        let (Some(cpp), Some(member), Some(state)) =
            (text(v, "cpp"), text(v, "name"), text(v, "state"))
        else {
            continue;
        };
        let class = cx.name(&cpp);
        if scaffolding(&class) {
            continue;
        }
        let mut e = Entity::default();
        if state == "unknown" {
            // Stands for every name of the class: see `Tally::compare`.
            e.facts.insert("kind".into(), "inherited".into());
            e.facts.insert("inherited.unknown".into(), "true".into());
            out.insert(format!("inherited {class}::*"), e);
            continue;
        }
        e.facts.insert("kind".into(), "inherited".into());
        e.facts.insert("inherited.state".into(), state);
        if let Some(from) = text(v, "from") {
            e.facts.insert("inherited.from".into(), cx.name(&from));
        }
        if let Some(path) = text(v, "path") {
            e.facts.insert("inherited.path".into(), path);
        }
        if let Some(access) = text(v, "access") {
            e.facts
                .insert("inherited.access".into(), access.to_lowercase());
        }
        out.insert(format!("inherited {class}::{member}"), e);
    }
    out
}

fn engine_record(v: &Value, cx: &Context, e: &mut Entity) {
    let facts = &mut e.facts;
    facts.insert("kind".into(), "record".into());
    // A class template, of which the extractor reports no more.
    if v.get("size").is_none_or(Value::is_null) {
        return;
    }
    if let Some(k) = text(v, "class_key") {
        facts.insert("record.class_key".into(), k.to_lowercase());
    }
    for (from, to) in [("size", "record.size"), ("align", "record.align")] {
        if let Some(n) = text(v, from) {
            facts.insert(to.into(), n);
        }
    }
    facts.insert("record.abstract".into(), flag(v, "abstract").to_string());
    facts.insert("record.final".into(), flag(v, "final").to_string());
    let fields: Vec<&Value> = v
        .get("fields")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter(|f| {
                    text(f, "rust").is_some_and(|r| {
                        !(r.starts_with("_base")
                            || r.starts_with("__bindgen")
                            || r.starts_with("_bindgen")
                            || r == "vtable_"
                            || r == "_address"
                            || r.starts_with("_bitfield"))
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let names: Vec<String> = fields.iter().filter_map(|f| text(f, "name")).collect();
    facts.insert("record.fields".into(), names.join(" "));
    for f in fields {
        let Some(name) = text(f, "name") else {
            continue;
        };
        if let Some(t) = f.get("type") {
            facts.insert(
                format!("record.field_type.{name}"),
                cx.engine_type(t).to_string(),
            );
        }
        if let Some(p) = f.get("public").and_then(Value::as_bool) {
            facts.insert(format!("record.field_access.{name}"), p.to_string());
        }
    }
    if let Some(bases) = v.get("bases").filter(|b| !b.is_null()) {
        let base = |b: &Value, ty: String| {
            format!(
                "{ty}:{}:{}",
                if flag(b, "public") {
                    "public"
                } else {
                    "nonpublic"
                },
                if flag(b, "virtual") {
                    "virtual"
                } else {
                    "direct"
                }
            )
        };
        let list = |key: &str| {
            bases
                .get(key)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
        };
        let rendered: Vec<String> = list("named")
            .map(|b| base(b, cx.name(&text(b, "cpp").unwrap_or_default())))
            .chain(list("instantiations").map(|b| {
                base(
                    b,
                    cx.spelled_type(&text(b, "spelling").unwrap_or_default())
                        .to_string(),
                )
            }))
            .collect();
        let count = bases
            .get("count")
            .and_then(Value::as_u64)
            .and_then(|c| usize::try_from(c).ok())
            .unwrap_or(0);
        let missing = count.saturating_sub(rendered.len());
        let mut listed = sorted(rendered);
        if missing > 0 {
            listed = format!("{listed} (+{missing} not named)");
        }
        facts.insert("record.bases".into(), listed);
    } else {
        facts.insert("record.bases".into(), String::new());
    }
}

/// An enum's underlying type as the engine writes it, `Integer(U32)`, in the
/// comparison form.
#[must_use]
pub fn engine_underlying(text: &str) -> String {
    match text {
        "Bool" => "bool".into(),
        t if t.starts_with("Character(Char(") => "char".into(),
        "Character(WChar)" => "wchar".into(),
        "Character(Char8)" => "char8".into(),
        "Character(Char16)" => "char16".into(),
        "Character(Char32)" => "char32".into(),
        t => t
            .strip_prefix("Integer(")
            .and_then(|i| i.strip_suffix(')'))
            .unwrap_or(t)
            .to_lowercase(),
    }
}

/// An enumerator's value as the engine writes it, tokens included, as a
/// decimal integer.
#[must_use]
pub fn engine_enumerator_value(text: &str) -> String {
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let digits = compact
        .trim_end_matches(|c: char| c.is_ascii_alphabetic() && c != 'x')
        .to_string();
    let trimmed = [
        "i8", "u8", "i16", "u16", "i32", "u32", "i64", "u64", "isize", "usize",
    ]
    .iter()
    .find_map(|s| compact.strip_suffix(s))
    .unwrap_or(&digits);
    trimmed
        .parse::<i128>()
        .map_or_else(|_| trimmed.to_string(), |n| n.to_string())
}

/// A name as C++ writes it where bindgen added `_` to a Rust keyword.
fn unescaped(name: &str) -> &str {
    const KEYWORDS: &[&str] = &[
        "as", "async", "await", "box", "break", "const", "continue", "crate", "dyn", "else",
        "enum", "extern", "false", "fn", "for", "gen", "if", "impl", "in", "let", "loop", "match",
        "mod", "move", "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super",
        "trait", "true", "try", "type", "union", "unsafe", "use", "where", "while", "yield",
    ];
    name.strip_suffix('_')
        .filter(|stem| KEYWORDS.contains(stem))
        .unwrap_or(name)
}

fn engine_enum(v: &Value, e: &mut Entity) {
    let facts = &mut e.facts;
    facts.insert("kind".into(), "enum".into());
    facts.insert("enum.scoped".into(), flag(v, "scoped").to_string());
    if let Some(u) = text(v, "underlying") {
        facts.insert("enum.underlying".into(), engine_underlying(&u));
    }
    let values: Vec<String> = v
        .get("enumerators")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|en| {
            format!(
                "{}={}",
                unescaped(&text(en, "name").unwrap_or_default()),
                text(en, "value").map_or_else(|| "?".into(), |t| engine_enumerator_value(&t))
            )
        })
        .collect();
    facts.insert("enum.enumerators".into(), values.join(" "));
}

fn engine_function(v: &Value, cx: &Context, name: &str, e: &mut Entity) -> (String, String) {
    let params: Vec<Ty> = v
        .get("params")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|p| cx.engine_type(p).unqualified())
        .collect();
    let method_kind = text(v, "method_kind");
    let is_method = text(v, "class").is_some();
    let is_const = flag(v, "const");
    let is_volatile = flag(v, "volatile");
    let rq = match text(v, "ref_qualifier").as_deref() {
        Some("LValue" | "Lvalue") => "lvalue",
        Some("RValue" | "Rvalue") => "rvalue",
        _ => "none",
    };
    let name = engine_function_name(name, method_kind.as_deref());
    let key = function_key(&name, &params, &quals(is_const, is_volatile, rq));
    let loose = format!("fn {name}/{}", params.len());
    let ret = v
        .get("ret")
        .map_or_else(|| Ty::builtin("void"), |r| cx.engine_type(r).unqualified());
    let facts = &mut e.facts;
    facts.insert("kind".into(), "function".into());
    facts.insert("function.return".into(), ret.to_string());
    let rendered: Vec<String> = params.iter().map(ToString::to_string).collect();
    facts.insert("function.params".into(), rendered.join(", "));
    facts.insert("function.variadic".into(), flag(v, "variadic").to_string());
    let explicitness = text(v, "deleted_or_defaulted");
    facts.insert(
        "function.deleted".into(),
        (explicitness.as_deref() == Some("Deleted")).to_string(),
    );
    facts.insert(
        "function.defaulted".into(),
        (explicitness.as_deref() == Some("Defaulted")).to_string(),
    );
    // bindgen reports `public` for a function which is no member.
    if let (true, Some(a)) = (is_method, text(v, "access")) {
        facts.insert("access".into(), a.to_lowercase());
    }
    if let Some(x) = text(v, "exception") {
        facts.insert("exception.kind".into(), engine_exception_kind(&x).into());
    }
    if is_method {
        let virtualness = text(v, "virtualness");
        facts.insert("method.const".into(), is_const.to_string());
        facts.insert("method.volatile".into(), is_volatile.to_string());
        facts.insert("method.ref_qualifier".into(), rq.into());
        facts.insert(
            "method.static".into(),
            (method_kind.as_deref() == Some("Static")).to_string(),
        );
        facts.insert("method.virtual".into(), virtualness.is_some().to_string());
        facts.insert(
            "method.pure".into(),
            (virtualness.as_deref() == Some("PureVirtual")).to_string(),
        );
        facts.insert(
            "special.kind".into(),
            text(v, "special").map_or_else(|| "none".into(), |s| engine_special(&s).to_string()),
        );
    }
    (key, loose)
}

/// The C++ name of a constructor or destructor, which bindgen names after
/// the class.
fn engine_function_name(name: &str, method_kind: Option<&str>) -> String {
    let (scope, item) = name.rsplit_once("::").unwrap_or(("", name));
    let class = scope.rsplit("::").next().unwrap_or(scope);
    let class = class.split('<').next().unwrap_or(class);
    match method_kind {
        Some("Constructor") if !scope.is_empty() => format!("{scope}::{class}"),
        Some(
            "Destructor"
            | "VirtualDestructor { pure_virtual: false }"
            | "VirtualDestructor { pure_virtual: true }",
        ) if !scope.is_empty() => {
            format!("{scope}::~{class}")
        }
        _ if scope.is_empty() => item.to_string(),
        _ => format!("{scope}::{item}"),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        absent_by_design, engine_enumerator_value, engine_exception_kind, engine_facts,
        engine_function_name, engine_underlying, Context, Side,
    };
    use crate::ty::{Ty, Widths};
    use serde_json::json;
    use std::collections::{HashMap, HashSet};

    fn cx() -> Context {
        Context {
            widths: Widths {
                pointer: 64,
                long: 64,
            },
            inline_namespaces: HashSet::from(["__1".to_string()]),
            aliases: HashMap::from([("my_int".to_string(), Ty::builtin("i32"))]),
            exception_in_type: true,
            shortest: HashMap::new(),
            system_scopes: HashSet::new(),
        }
    }

    #[test]
    fn inline_namespaces_are_left_out_of_names() {
        assert_eq!(cx().name("std::__1::vector<int>"), "std::vector<int>");
        assert_eq!(cx().name("::ns::A"), "ns::A");
        assert_eq!(cx().name("A<std::__1::x>::B"), "A::B");
        assert_eq!(cx().name("ns::A<int>"), "ns::A<int>");
    }

    #[test]
    fn engine_types_take_alias_targets() {
        let t = cx().engine_type(&json!({ "lref": { "named": "my_int", "const": true } }));
        assert_eq!(t.to_string(), "&(const i32)");
    }

    #[test]
    fn exception_kinds_translate() {
        assert_eq!(engine_exception_kind("BasicNoexcept"), "noexcept");
        assert_eq!(engine_exception_kind("ComputedNoexcept"), "noexcept(expr)");
        assert_eq!(engine_exception_kind("DynamicNone"), "throw()");
    }

    #[test]
    fn underlying_types_and_values_translate() {
        assert_eq!(engine_underlying("Integer(U32)"), "u32");
        assert_eq!(engine_underlying("Bool"), "bool");
        assert_eq!(engine_underlying("Character(Char(I8))"), "char");
        assert_eq!(engine_underlying("Character(Char16)"), "char16");
        assert_eq!(engine_underlying("Character(WChar)"), "wchar");
        assert_eq!(super::unescaped("type_"), "type");
        assert_eq!(super::unescaped("kind_"), "kind_");
        assert_eq!(engine_enumerator_value("- 1"), "-1");
        assert_eq!(engine_enumerator_value("4294967295u32"), "4294967295");
        assert_eq!(engine_enumerator_value("7"), "7");
    }

    #[test]
    fn constructors_and_destructors_are_named_as_cpp_names_them() {
        assert_eq!(
            engine_function_name("ns::A::new", Some("Constructor")),
            "ns::A::A"
        );
        assert_eq!(
            engine_function_name("ns::A::A_destructor", Some("Destructor")),
            "ns::A::~A"
        );
        assert_eq!(engine_function_name("f", None), "f");
    }

    #[test]
    fn a_method_record_gets_a_function_key() {
        let entity = json!({
            "kind": "function", "cpp": "ns::A::f", "class": "ns::A",
            "params": [{ "builtin": "c_int" }, { "lref": { "named": "ns::A", "const": true } }],
            "ret": { "builtin": "bool" }, "const": true, "volatile": false,
            "ref_qualifier": "None", "access": "Public", "exception": "BasicNoexcept",
            "virtualness": "PureVirtual", "special": null, "method_kind": "Virtual { pure_virtual: true }",
            "deleted_or_defaulted": null, "variadic": false,
        });
        let facts = engine_facts(&[entity], &[], &[], &cx());
        let (key, e) = facts.iter().next().expect("one entity");
        assert_eq!(key, "fn ns::A::f(i32, &(const ns::A)) const");
        assert_eq!(e.facts.get("method.pure").map(String::as_str), Some("true"));
        assert_eq!(
            e.facts.get("exception.kind").map(String::as_str),
            Some("noexcept")
        );
        assert_eq!(e.facts.get("access").map(String::as_str), Some("public"));
    }

    #[test]
    fn scaffolding_is_not_compared() {
        let entity = json!({ "kind": "record", "cpp": "__autocxx_known_types::UniquePtr" });
        assert!(engine_facts(&[entity], &[], &[], &cx()).is_empty());
    }

    #[test]
    fn absent_facts_are_by_prefix() {
        assert!(absent_by_design("record.field_offset.x", Side::Engine));
        assert!(!absent_by_design("record.field_offset.x", Side::Clang));
        assert!(!absent_by_design("record.size", Side::Engine));
    }
}
