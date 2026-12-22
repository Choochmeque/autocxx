// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The identity of a C++ entity: the scopes around it, what each is, and its
//! own name, as C++ declares them.
//!
//! An [`EntityId`] holds no spelling. How generated C++ or a message writes
//! an entity, through a typedef or a scope helper, is the [`CppName`] which
//! renders it.
//!
//! [`check`] compares a name derived from the structure with the one
//! derived from text where [`AUTOCXX_ENTITY_NAMES`] names a file.
//!
//! [`CppName`]: super::cpp_name::CppName

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use super::cpp_name::{CppName, NamePosition, Render, ScopeKind};
use super::cpp_type::{arguments_text, is_operator_name, Style, TemplateArg};

/// Names a file to append each entity a name map derives to, with whether
/// its two derivations render alike: see [`check`].
pub const AUTOCXX_ENTITY_NAMES: &str = "AUTOCXX_ENTITY_NAMES";

/// What an entity is, as far as the facts it was built from say.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EntityKind {
    /// A C++ entity whose kind the facts at hand do not establish.
    Named,
    /// A fundamental C++ type: `int`, `unsigned long`.
    Fundamental,
    /// A Rust primitive, named in C++ by the type it stands for: `u8` as
    /// `uint8_t`. Never the same entity as a C++ declaration of that name.
    RustBuiltin,
}

impl EntityKind {
    /// The kind's name in a diagnostic.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Named => "named",
            Self::Fundamental => "fundamental",
            Self::RustBuiltin => "rust builtin",
        }
    }
}

/// One scope around an entity.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Segment {
    /// As C++ spells it: [`super::cpp_name::ANONYMOUS_NAMESPACE`] for an
    /// anonymous namespace.
    pub name: String,
    pub kind: ScopeKind,
    /// The arguments of a specialization; `None` for a scope which is none.
    pub args: Option<Vec<TemplateArg>>,
}

impl Segment {
    #[must_use]
    pub const fn new(kind: ScopeKind, name: String) -> Self {
        Self {
            name,
            kind,
            args: None,
        }
    }

    /// The name, with its arguments as bindgen's specialization marker
    /// writes them. A name of the entity writes a specialization's arguments
    /// through the [`super::cpp_type::NamedType`] holding it, not from here.
    fn write_with_arguments(&self, out: &mut String) {
        out.push_str(&self.name);
        if let Some(args) = &self.args {
            out.push_str(&arguments_text(args, Style::MARKER));
        }
    }
}

#[derive(Debug, PartialEq, Eq, Hash)]
struct Entity {
    scopes: Vec<Segment>,
    name: String,
    kind: EntityKind,
}

/// One C++ entity. Cheap to clone; equal where the entities are.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct EntityId(Arc<Entity>);

impl EntityId {
    #[must_use]
    pub fn new(scopes: Vec<Segment>, name: String, kind: EntityKind) -> Self {
        Self(Arc::new(Entity { scopes, name, kind }))
    }

    #[must_use]
    pub fn scopes(&self) -> &[Segment] {
        &self.0.scopes
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.0.name
    }

    #[must_use]
    pub fn kind(&self) -> EntityKind {
        self.0.kind
    }

    /// The same entity's scopes and name as another kind of entity.
    #[must_use]
    pub fn with_kind(&self, kind: EntityKind) -> Self {
        Self::new(self.0.scopes.clone(), self.0.name.clone(), kind)
    }

    /// The scope this entity is, with `item` inside it.
    #[must_use]
    pub fn nest(&self, item: &str, kind: ScopeKind) -> Self {
        let mut scopes = self.0.scopes.clone();
        scopes.push(Segment::new(kind, self.0.name.clone()));
        Self::new(scopes, item.to_string(), EntityKind::Named)
    }

    /// Whether the facts this was built from establish every part of it: a
    /// scope or a template argument read from text which does not say what
    /// it is makes no identity, only a candidate for one, and neither does a
    /// specialization's arguments kept as text in a name, which one
    /// instantiation may be spelled with in several ways.
    #[must_use]
    pub fn is_established(&self) -> bool {
        !holds_argument_text(&self.0.name)
            && self.0.scopes.iter().all(|scope| {
                scope.kind != ScopeKind::Unestablished
                    && !holds_argument_text(&scope.name)
                    && !scope
                        .args
                        .iter()
                        .flatten()
                        .any(|arg| matches!(arg, TemplateArg::Unestablished(_)))
            })
    }

    /// The entity as a person debugging autocxx reads it: every scope,
    /// anonymous namespaces included, and the kind.
    #[must_use]
    pub fn diagnostic(&self) -> String {
        let mut out = String::new();
        for scope in &self.0.scopes {
            scope.write_with_arguments(&mut out);
            out.push_str("::");
        }
        out.push_str(&self.0.name);
        out.push_str(" [");
        out.push_str(self.0.kind.label());
        out.push(']');
        out
    }
}

/// Whether `name` holds a specialization's argument list as text: a `<`
/// which is not the operator an operator function's name names.
fn holds_argument_text(name: &str) -> bool {
    name.contains('<') && !is_operator_name(name)
}

/// What one derivation from the facts about an entity gives, which [`check`]
/// compares with what another gives.
pub trait Derived {
    /// The entity it is of.
    fn entity(&self) -> &EntityId;

    /// `same` where `self` and `legacy` agree, otherwise what differs.
    fn verdict(&self, legacy: &Self) -> String;
}

impl Derived for CppName {
    fn entity(&self) -> &EntityId {
        self.id()
    }

    fn verdict(&self, legacy: &Self) -> String {
        verdict(self, legacy)
    }
}

/// Where [`AUTOCXX_ENTITY_NAMES`] names a file, appends one line for
/// `derived`, built from structured facts, and `legacy`, what the same facts
/// give through text: the caller's location, its [`Derived::verdict`] and
/// the entity. `unestablished` precedes the verdict of an entity which is
/// not [`EntityId::is_established`]. Nothing is done otherwise. The variable
/// is read once, at the first derivation.
///
/// # Panics
///
/// Panics if the file cannot be opened or written, as the other diagnostic
/// files the engine writes on request do.
#[track_caller]
pub fn check<T: Derived>(derived: &T, legacy: impl FnOnce() -> T) {
    static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    let path = PATH.get_or_init(|| std::env::var_os(AUTOCXX_ENTITY_NAMES).map(PathBuf::from));
    if let Some(path) = path {
        let site = std::panic::Location::caller().to_string();
        let entity = derived.entity();
        let verdict = derived.verdict(&legacy());
        let verdict = if entity.is_established() {
            verdict
        } else {
            format!("unestablished {verdict}")
        };
        super::clang_type_text::record(
            path,
            AUTOCXX_ENTITY_NAMES,
            &site,
            &verdict,
            &entity.diagnostic(),
        );
    }
}

/// One way a derivation is rendered.
pub type Rendering<T> = fn(&T) -> String;

/// `same` where each of `renderings` of `derived` and `legacy` agrees,
/// otherwise the first which differs and both texts.
#[must_use]
pub fn first_difference<T>(derived: &T, legacy: &T, renderings: &[(&str, Rendering<T>)]) -> String {
    renderings
        .iter()
        .find_map(|(what, render)| {
            let (new, old) = (render(derived), render(legacy));
            (new != old).then(|| format!("differs {what} {old} | {new}"))
        })
        .unwrap_or_else(|| "same".to_string())
}

/// `same` where every rendering of the two names agrees, otherwise which
/// one differs and both texts.
#[must_use]
pub fn verdict(derived: &CppName, legacy: &CppName) -> String {
    let renderings: [(&str, Rendering<CppName>); 5] = [
        ("type", |name| name.render(Render::Cpp(NamePosition::Type))),
        ("class", |name| {
            name.render(Render::Cpp(NamePosition::ClassName))
        }),
        ("written", CppName::written),
        ("type_id", CppName::type_id),
        ("in_namespace", CppName::in_its_namespace),
    ];
    first_difference(derived, legacy, &renderings)
}

#[cfg(test)]
mod tests {
    use super::{verdict, EntityId, EntityKind, Segment};
    use crate::conversion::cpp_name::{CppName, NamePosition, ScopeKind, ANONYMOUS_NAMESPACE};

    #[test]
    fn equal_entities_are_equal_however_built() {
        let built = EntityId::new(
            vec![
                Segment::new(ScopeKind::Namespace, "a".into()),
                Segment::new(ScopeKind::Class, "Outer".into()),
            ],
            "Inner".into(),
            EntityKind::Named,
        );
        assert_eq!(
            built,
            CppName::in_namespace("a", "Outer::Inner").id().clone()
        );
        assert_eq!(built.diagnostic(), "a::Outer::Inner [named]");
        assert_ne!(built, built.with_kind(EntityKind::RustBuiltin));
    }

    /// An anonymous namespace a name is derived through is a scope of the
    /// entity which no rendering writes; one read from clang's text is
    /// written as clang wrote it, and generated C++ cannot name it.
    #[test]
    fn anonymous_namespaces_are_one_scope_kind() {
        let derived = CppName::in_namespace("n", "A").in_anonymous_namespaces(&[1]);
        let read = CppName::in_scopes_of(
            [
                (ScopeKind::Namespace, "n"),
                (ScopeKind::AnonymousNamespace, ANONYMOUS_NAMESPACE),
            ],
            "A",
        );
        assert_eq!(derived.id(), read.id());
        assert_eq!(derived.written(), "n::A");
        assert_eq!(read.written(), "n::(anonymous namespace)::A");
        assert!(!derived.through_anonymous_namespace(NamePosition::Type));
        assert!(read.through_anonymous_namespace(NamePosition::Type));
        assert_eq!(derived.in_its_namespace(), "A");
        assert_eq!(read.in_its_namespace(), "A");
    }

    /// A scope text does not establish the kind of makes no identity.
    #[test]
    fn what_text_does_not_establish_is_no_identity() {
        assert!(CppName::in_namespace("n", "A::B").id().is_established());
        assert!(!CppName::from_text("a::B", ScopeKind::Unestablished)
            .id()
            .is_established());
    }

    /// A `<` is argument text unless it is part of the operator an
    /// operator function's name names.
    #[test]
    fn only_an_operator_s_own_token_is_no_argument_text() {
        let member = |name: &str| CppName::global("C").member(name).id().is_established();
        for operator in [
            "operator<",
            "operator<<",
            "operator<=>",
            "operator<<=",
            "operator->",
        ] {
            assert!(member(operator), "{operator}");
        }
        for name in [
            "operator Box<int>",
            "operator< <int>",
            "operator<<<int>",
            "operators<int>",
        ] {
            assert!(!member(name), "{name}");
        }
        assert!(!CppName::global("operator_box<int>").id().is_established());
    }

    /// A fundamental type is the same entity however C++ spells it, and
    /// is still written as spelled.
    #[test]
    fn a_fundamental_type_is_the_type_not_its_spelling() {
        let id = |text: &str| CppName::from_text(text, ScopeKind::Namespace).id().clone();
        for spellings in [
            &["int", "signed int", "signed", "int signed"][..],
            &["long", "long int", "signed long", "signed long int"],
            &["unsigned", "unsigned int"],
            &["short", "short int", "signed short"],
            &["long long", "long long int"],
            &["unsigned long long", "unsigned long long int"],
            &["wchar_t"],
        ] {
            for spelling in spellings {
                assert_eq!(id(spelling), id(spellings[0]), "{spelling}");
                assert_eq!(
                    CppName::from_text(spelling, ScopeKind::Namespace).cpp(),
                    *spelling
                );
            }
        }
        let chars = ["char", "signed char", "unsigned char"].map(id);
        assert_ne!(chars[0], chars[1]);
        assert_ne!(chars[0], chars[2]);
        assert_ne!(chars[1], chars[2]);
        assert_ne!(id("long"), id("long long"));
        assert_ne!(id("int"), id("unsigned"));
    }

    #[test]
    fn verdicts_name_the_rendering_which_differs() {
        let a = CppName::in_namespace("n", "A");
        assert_eq!(verdict(&a, &a), "same");
        assert_eq!(
            verdict(&a, &CppName::in_namespace("m", "A")),
            "differs type ::m::A | ::n::A"
        );
    }
}
