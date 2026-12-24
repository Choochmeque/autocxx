// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Every name one conversion gives out, by the scope it has to be unique in.
//!
//! Names C++ spells are reserved as soon as they are known; names the
//! conversion makes up are allocated from candidates, skipping whatever is
//! given or reserved. One rule decides a contest in any scope: a name spelled
//! in C++ outranks one derived from C++ (a keyword's escape, a flattened
//! nested name) and one the conversion generated; between equals, the one
//! declared first keeps it. The loser is numbered, and its entry says from
//! which stem and why.

use crate::conversion::refusal::cpp_name_doc;
use crate::conversion::{CppName, ScopeKind};
use indexmap::{map::IndexMap as HashMap, IndexSet};
use std::collections::HashSet;

use crate::types::{make_ident, Namespace, QualifiedName};

use super::{
    api::{AnalysisPhase, Api},
    generated_names,
};

/// A set of names which must not repeat.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Scope {
    /// The key every item of a namespace is filed under while the
    /// conversion runs, whichever Rust namespace it ends up in.
    Items(Namespace),
    /// The type namespace of the Rust module standing for a C++ namespace.
    Types(Namespace),
    /// The value namespace of that module: functions, variables, constants.
    Values(Namespace),
    /// The associated items of the type of that name in that namespace.
    Members(Namespace, String),
    /// The parameters of the function of that name in that namespace.
    Params(Namespace, String),
    /// The `#[cxx::bridge]` module, one namespace for every kind of item.
    Bridge,
    /// The C++ members of the peer classes of Rust subclasses: the virtual
    /// methods they override and the helpers they add. One set for every
    /// peer, as wide as any peer could need.
    PeerMembers,
    /// The typedefs autocxx declares in a C++ namespace for classes it cannot
    /// name plainly, see [`crate::conversion::cpp_name::AliasKind`], and the
    /// items of their shape. C++ names only: no Rust item gives way to them.
    Aliases(Namespace),
}

impl std::fmt::Display for Scope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Items(ns) => write!(f, "items of `{}`", ns.to_cpp_path()),
            Self::Types(ns) => write!(f, "types of `{}`", ns.to_cpp_path()),
            Self::Values(ns) => write!(f, "values of `{}`", ns.to_cpp_path()),
            Self::Members(ns, ty) => write!(f, "members of `{}`", qualified(ns, ty)),
            Self::Params(ns, function) => {
                write!(f, "parameters of `{}`", qualified(ns, function))
            }
            Self::Bridge => write!(f, "the bridge"),
            Self::PeerMembers => write!(f, "members of the peer classes"),
            Self::Aliases(ns) => write!(f, "class aliases of `{}`", ns.to_cpp_path()),
        }
    }
}

impl Scope {
    /// The associated items of `ty`.
    #[must_use]
    pub fn members_of(ty: &QualifiedName) -> Self {
        Self::Members(ty.get_namespace().clone(), ty.get_final_item().to_string())
    }
}

fn qualified(ns: &Namespace, item: &str) -> String {
    CppName::in_scopes(ScopeKind::Namespace, ns.iter(), item).written()
}

/// Where a name comes from, in rising rank: a spelled name outranks the
/// others in a contest for one name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Origin {
    /// Made up by the conversion: a stub, an accessor, a holder.
    Generated,
    /// Made from a C++ name by a rule: a keyword's escape, a flattened
    /// nested name.
    Derived,
    /// Spelled in C++.
    Spelled,
}

/// What kind of item holds a name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Type,
    Function,
    Method,
    Variable,
    /// Documentation standing in for an item which was not generated.
    Note,
    /// A type the conversion made to hand something out through.
    Holder,
    /// A getter or setter of a data member.
    Accessor,
    Parameter,
    /// A namespace, filed as an item of its enclosing one.
    Namespace,
    /// Anything else filed in a namespace.
    Item,
}

/// Why a name is not the one asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Because {
    /// Earlier declarations of the same C++ name hold the stem; `ordinal`
    /// counts them, where this one has a C++ declaration.
    Overload { ordinal: Option<usize> },
    /// A name spelled in C++ outranks this one, which was derived.
    Outranked,
    /// Something else already holds the stem.
    Taken,
    /// Another type is the stem, which a nested type's name joined to the
    /// names of its classes makes: `A_B1` for `A::B` beside a class `A_B`.
    Flattened,
}

impl Because {
    /// Why a name numbered from `stem` is not `stem`, as a note says it.
    /// `None` for an overload, whose notes say so in their own words.
    #[must_use]
    pub fn why(&self, stem: &str) -> Option<String> {
        match self {
            Self::Outranked => Some(format!("C++ spells another item `{stem}`")),
            Self::Taken => Some(format!("another item holds `{stem}`")),
            Self::Flattened => Some(format!("another type is `{stem}`")),
            Self::Overload { .. } => None,
        }
    }

    /// The doc line for an item C++ calls `cpp_name` whose name is numbered
    /// from `stem` for this reason.
    #[must_use]
    pub fn rename_note(&self, cpp_name: &str, stem: &str) -> Option<String> {
        let why = self.why(stem)?;
        Some(cpp_name_doc(cpp_name, &format!("numbered because {why}")))
    }
}

/// How a name was arrived at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Derivation {
    /// The name asked for.
    AsRequested,
    /// The first free numbered form of `stem`.
    Numbered { stem: String, because: Because },
}

/// The pass which gave a name out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Parse,
    Statics,
    /// Types made for template instantiations.
    Types,
    Casts,
    Accessors,
    Assignments,
    Allocators,
    Functions,
    Bridge,
    /// Re-exports of what a `using` makes visible in a namespace and of the
    /// member types one brings into a class.
    ReExports,
    /// The typedefs naming classes generated C++ cannot name plainly.
    Aliases,
}

/// What the index knows about one name in one scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub kind: Kind,
    pub origin: Origin,
    /// The C++ name of the item, where it has one.
    pub cpp_name: Option<String>,
    pub derivation: Derivation,
    pub phase: Phase,
}

impl Entry {
    /// A name the conversion made up.
    #[must_use]
    pub const fn generated(kind: Kind, phase: Phase) -> Self {
        Self {
            kind,
            origin: Origin::Generated,
            cpp_name: None,
            derivation: Derivation::AsRequested,
            phase,
        }
    }

    /// A name `cpp_name` gives its item: spelled where it is that name,
    /// derived from it where it is not.
    #[must_use]
    pub fn from_cpp(kind: Kind, phase: Phase, rust_name: &str, cpp_name: Option<&str>) -> Self {
        let origin = match cpp_name {
            Some(cpp) if cpp == rust_name => Origin::Spelled,
            Some(_) => Origin::Derived,
            None => Origin::Generated,
        };
        Self {
            kind,
            origin,
            cpp_name: cpp_name.map(ToString::to_string),
            derivation: Derivation::AsRequested,
            phase,
        }
    }

    /// The doc line for an item whose name is a numbered form of the one it
    /// asked for: its C++ name and why. Overloads have notes of their own.
    #[must_use]
    pub fn rename_note(&self) -> Option<String> {
        let Derivation::Numbered { stem, because } = &self.derivation else {
            return None;
        };
        because.rename_note(self.cpp_name.as_deref().unwrap_or(stem), stem)
    }

    /// Whether C++ spells the name this entry holds: neither derived nor
    /// numbered from one C++ spells.
    #[must_use]
    pub fn is_spelled_as_requested(&self) -> bool {
        self.origin == Origin::Spelled && self.derivation == Derivation::AsRequested
    }

    /// This entry, for a name numbered from `stem`.
    #[must_use]
    pub fn numbered(self, stem: &str, because: Because) -> Self {
        Self {
            derivation: Derivation::Numbered {
                stem: stem.to_string(),
                because,
            },
            ..self
        }
    }
}

/// The names of one scope.
#[derive(Default)]
struct Table {
    given: HashMap<String, Entry>,
    /// Names items which have not come through yet will ask for.
    reserved: HashMap<String, Entry>,
}

/// The names of one conversion. See the module documentation.
#[derive(Default)]
pub struct NameIndex {
    scopes: HashMap<Scope, Table>,
}

impl NameIndex {
    /// Note that an item which has not come through yet will ask for `name`,
    /// so that nothing generated takes it first. The first reservation of a
    /// name stands.
    pub fn reserve(&mut self, scope: &Scope, name: &str, entry: Entry) {
        self.table(scope)
            .reserved
            .entry(name.to_string())
            .or_insert(entry);
    }

    /// Give `name` to an item, whether or not it is free: `false` where it was
    /// given already, in which case the first entry stands.
    pub fn give(&mut self, scope: &Scope, name: &str, entry: Entry) -> bool {
        let given = &mut self.table(scope).given;
        if given.contains_key(name) {
            return false;
        }
        given.insert(name.to_string(), entry);
        true
    }

    /// Give `stem` or, where that is given or reserved, its first numbered
    /// form from `stem1` on which is neither.
    pub fn allocate(&mut self, scope: &Scope, stem: &str, entry: Entry) -> String {
        self.allocate_avoiding(scope, &[], stem, entry)
    }

    /// Give `stem` or its first numbered form which is neither given nor
    /// reserved in `scope` and is given in none of `others`.
    pub fn allocate_avoiding(
        &mut self,
        scope: &Scope,
        others: &[Scope],
        stem: &str,
        entry: Entry,
    ) -> String {
        let (name, numbered) = first_free(stem, 0, |candidate| {
            self.is_taken(scope, candidate)
                || others.iter().any(|other| self.is_given(other, candidate))
        });
        let entry = if numbered {
            let because = if self.entry(scope, stem).is_some_and(|holder| {
                holder.is_spelled_as_requested() && holder.origin > entry.origin
            }) {
                Because::Outranked
            } else {
                Because::Taken
            };
            entry.numbered(stem, because)
        } else {
            entry
        };
        self.give(scope, &name, entry);
        name
    }

    /// Give the first numbered form of `stem`, from the `first`th on, which is
    /// neither given nor reserved. `entry` says why it is numbered.
    pub fn allocate_numbered(
        &mut self,
        scope: &Scope,
        stem: &str,
        first: usize,
        entry: Entry,
    ) -> String {
        let (name, _) = first_free(stem, first.max(1), |candidate| {
            self.is_taken(scope, candidate)
        });
        self.give(scope, &name, entry);
        name
    }

    /// Give the typedef autocxx declares for a class in `ns`, see
    /// [`crate::conversion::cpp_name::AliasKind`]: `stem`, or its first
    /// numbered form which no item of `ns` and no other alias there has, and
    /// which `declared_outside`, a name C++ declares there which the index
    /// does not hold, does not name. It is given in [`Scope::Aliases`], so it
    /// outlasts [`Self::forget_items`] and takes no name from a Rust item.
    pub fn allocate_alias(
        &mut self,
        ns: &Namespace,
        stem: &str,
        declared_outside: impl Fn(&str) -> bool,
    ) -> String {
        let items = Scope::Items(ns.clone());
        let aliases = Scope::Aliases(ns.clone());
        let (name, numbered) = first_free(stem, 0, |candidate| {
            self.is_taken(&items, candidate)
                || self.is_taken(&aliases, candidate)
                || declared_outside(candidate)
        });
        let entry = Entry::generated(Kind::Type, Phase::Aliases);
        let entry = if numbered {
            entry.numbered(stem, Because::Taken)
        } else {
            entry
        };
        self.give(&aliases, &name, entry);
        name
    }

    /// Give the key of an item filed in `ns`: `stem`, or its first numbered
    /// form which is free.
    pub fn allocate_item(&mut self, ns: &Namespace, stem: &str, entry: Entry) -> QualifiedName {
        let name = self.allocate(&Scope::Items(ns.clone()), stem, entry);
        QualifiedName::new(ns, make_ident(name))
    }

    /// Record the key of each of `apis`, which keep a key already given.
    pub fn note_items<'b, P: AnalysisPhase + 'b>(
        &mut self,
        apis: impl IntoIterator<Item = &'b Api<P>>,
        phase: Phase,
    ) {
        for api in apis {
            let name = api.name();
            let rust_name = name.get_final_item();
            let cpp_name = api
                .name_info()
                .cpp_name_if_present()
                .map(|cpp| cpp.for_validation());
            let entry = Entry::from_cpp(kind_of(api), phase, rust_name, cpp_name);
            self.give(
                &Scope::Items(name.get_namespace().clone()),
                rust_name,
                entry,
            );
        }
    }

    /// Record each namespace enclosing an item of `apis` as an item of its
    /// own enclosing namespace, where it is a module of the bindings.
    pub fn note_namespaces<'b, P: AnalysisPhase + 'b>(
        &mut self,
        apis: impl IntoIterator<Item = &'b Api<P>>,
        phase: Phase,
    ) {
        let namespaces: IndexSet<&Namespace> = apis
            .into_iter()
            .map(|api| api.name().get_namespace())
            .collect();
        for ns in namespaces {
            let mut outer = Namespace::new();
            for segment in ns.iter() {
                let entry = Entry::from_cpp(Kind::Namespace, phase, segment, Some(segment));
                self.give(&Scope::Items(outer.clone()), segment, entry);
                outer = outer.push(segment.to_string());
            }
        }
    }

    /// One line per name: its scope, the name and its entry.
    #[must_use]
    pub fn dump(&self) -> String {
        let mut lines: Vec<String> = self
            .scopes
            .iter()
            .flat_map(|(scope, table)| {
                table
                    .given
                    .iter()
                    .map(move |(name, entry)| format!("  {scope}: {name} {entry:?}"))
                    .chain(
                        table
                            .reserved
                            .iter()
                            .filter(|(name, _)| !table.given.contains_key(*name))
                            .map(move |(name, entry)| {
                                format!("  {scope}: {name} (reserved) {entry:?}")
                            }),
                    )
            })
            .collect();
        lines.sort();
        lines.join("\n")
    }

    /// Drop every item key, which a pass is about to note afresh from the
    /// items it holds: a key an item has since given up is free again. The
    /// names reserved for items still to come stay.
    pub fn forget_items(&mut self) {
        for (scope, table) in &mut self.scopes {
            if matches!(scope, Scope::Items(_)) {
                table.given.clear();
            }
        }
    }

    /// Take `name` back from the `kind` of item holding it, whose place an
    /// item about to be named is taking.
    pub fn release(&mut self, scope: &Scope, name: &str, kind: Kind) {
        if let Some(table) = self.scopes.get_mut(scope) {
            if table
                .given
                .get(name)
                .is_some_and(|entry| entry.kind == kind)
            {
                table.given.shift_remove(name);
            }
        }
    }

    /// Each variable given a name at namespace scope, with that name and the
    /// one C++ gives it.
    pub fn variables(&self) -> impl Iterator<Item = (&Namespace, &str, &str)> {
        self.scopes.iter().flat_map(|(scope, table)| {
            let ns = match scope {
                Scope::Values(ns) => Some(ns),
                _ => None,
            };
            ns.into_iter().flat_map(move |ns| {
                table.given.iter().filter_map(move |(name, entry)| {
                    let cpp_name = entry.cpp_name.as_deref()?;
                    (entry.kind == Kind::Variable).then_some((ns, name.as_str(), cpp_name))
                })
            })
        })
    }

    /// Drop every name of `scope`.
    pub fn forget(&mut self, scope: &Scope) {
        self.scopes.shift_remove(scope);
    }

    /// Whether the index keeps a table for `scope`.
    #[cfg(test)]
    pub fn holds_scope(&self, scope: &Scope) -> bool {
        self.scopes.contains_key(scope)
    }

    /// Whether an item holds `name`.
    #[must_use]
    pub fn is_given(&self, scope: &Scope, name: &str) -> bool {
        self.scopes
            .get(scope)
            .is_some_and(|table| table.given.contains_key(name))
    }

    /// Whether `name` is given or reserved.
    #[must_use]
    pub fn is_taken(&self, scope: &Scope, name: &str) -> bool {
        self.entry(scope, name).is_some()
    }

    /// Each name given in `scope`, with what holds it.
    pub fn given(&self, scope: &Scope) -> impl Iterator<Item = (&str, &Entry)> {
        self.scopes.get(scope).into_iter().flat_map(|table| {
            table
                .given
                .iter()
                .map(|(name, entry)| (name.as_str(), entry))
        })
    }

    /// What holds `name`, or failing that, what reserved it.
    #[must_use]
    pub fn entry(&self, scope: &Scope, name: &str) -> Option<&Entry> {
        let table = self.scopes.get(scope)?;
        table.given.get(name).or_else(|| table.reserved.get(name))
    }

    /// How many reserved names of `scope` are `stem` followed by a number.
    #[must_use]
    pub fn reserved_numbered_forms(&self, scope: &Scope, stem: &str) -> usize {
        self.scopes.get(scope).map_or(0, |table| {
            table
                .reserved
                .keys()
                .filter(|name| {
                    name.strip_prefix(stem)
                        .is_some_and(|n| n.parse::<usize>().is_ok())
                })
                .count()
        })
    }

    fn table(&mut self, scope: &Scope) -> &mut Table {
        self.scopes.entry(scope.clone()).or_default()
    }
}

/// The first of `stem` (where `first` is 0) and its numbered forms from the
/// `first`th on which is not `taken`, and whether that is a numbered form.
pub fn first_free(stem: &str, first: usize, taken: impl Fn(&str) -> bool) -> (String, bool) {
    let (name, n) = first_free_by(first, |n| numbered_form(stem, n), taken);
    (name, n != 0)
}

/// `stem` for 0, its `n`th numbered form otherwise.
fn numbered_form(stem: &str, n: usize) -> String {
    match n {
        0 => stem.to_string(),
        n => generated_names::numbered(stem, n),
    }
}

/// The first of `candidate(first)`, `candidate(first + 1)` and so on which is
/// not `taken`, with its place in that sequence. Every name the conversion
/// numbers, or marks again and again until it is free, is chosen here.
pub fn first_free_by(
    first: usize,
    candidate: impl Fn(usize) -> String,
    taken: impl Fn(&str) -> bool,
) -> (String, usize) {
    (first..=usize::MAX)
        .map(|n| (candidate(n), n))
        .find(|(name, _)| !taken(name))
        .unwrap_or_else(|| (candidate(usize::MAX), usize::MAX))
}

/// The places in one sequence of candidates which an outer scope leaves free,
/// found as inner scopes ask for them: each place is asked of the outer scope
/// at most once, so across all inner scopes the outer one answers for no more
/// places than the furthest any of them reached. An inner scope walks these
/// places in order checking only its own names, so it does one step plus one
/// for each of its own names a free place meets. Valid for one sequence and
/// one outer scope which does not change: its owner keys it by both.
#[derive(Default)]
pub struct OuterCandidates {
    free: Vec<usize>,
    /// Every place before this one has been asked.
    asked: usize,
}

impl OuterCandidates {
    /// The `i`th place `outer` does not hold, asking it about places not
    /// asked yet.
    fn nth_free(
        &mut self,
        i: usize,
        candidate: impl Fn(usize) -> String,
        outer: impl Fn(&str) -> bool,
    ) -> usize {
        while self.free.len() <= i && self.asked < usize::MAX {
            if !outer(&candidate(self.asked)) {
                self.free.push(self.asked);
            }
            self.asked += 1;
        }
        self.free.get(i).copied().unwrap_or(usize::MAX)
    }
}

/// The names of a scope only the code generated for one item has, such as
/// the locals of one generated function: no other item meets them, and the
/// index is gone by the time that code is written. Chosen by the same rule.
#[derive(Default)]
pub struct LocalNames {
    taken: HashSet<String>,
}

impl LocalNames {
    /// A scope where `taken` are held already.
    #[must_use]
    pub fn past(taken: impl IntoIterator<Item = String>) -> Self {
        Self {
            taken: taken.into_iter().collect(),
        }
    }

    /// Give `stem` or its first numbered form which is free.
    pub fn allocate(&mut self, stem: &str) -> String {
        let (name, _) = first_free(stem, 0, |candidate| self.taken.contains(candidate));
        self.taken.insert(name.clone());
        name
    }

    /// Give `stem` or its first numbered form which is free and which `taken`,
    /// the names of other scopes it must not meet, does not hold.
    pub fn allocate_avoiding(&mut self, stem: &str, taken: impl Fn(&str) -> bool) -> String {
        self.allocate_from(
            &mut OuterCandidates::default(),
            |n| numbered_form(stem, n),
            taken,
        )
    }

    /// Give the first of `candidate(first)`, `candidate(first + 1)` and so on
    /// which is free.
    pub fn allocate_by(&mut self, first: usize, candidate: impl Fn(usize) -> String) -> String {
        let (name, _) = first_free_by(first, candidate, |name| self.taken.contains(name));
        self.taken.insert(name.clone());
        name
    }

    /// Give the first of `candidate(0)`, `candidate(1)` and so on which is
    /// free and which `outer`, the names of another scope it must not meet,
    /// does not hold, asking `outer` only through `free`.
    pub fn allocate_from(
        &mut self,
        free: &mut OuterCandidates,
        candidate: impl Fn(usize) -> String,
        outer: impl Fn(&str) -> bool,
    ) -> String {
        let name = (0..=usize::MAX)
            .map(|i| candidate(free.nth_free(i, &candidate, &outer)))
            .find(|name| !self.taken.contains(name))
            .unwrap_or_else(|| candidate(usize::MAX));
        self.taken.insert(name.clone());
        name
    }
}

/// What kind of item `api` is.
const fn kind_of<P: AnalysisPhase>(api: &Api<P>) -> Kind {
    match api {
        Api::Function { .. } | Api::RustFn { .. } | Api::RustSubclassFn { .. } => Kind::Function,
        Api::Const { .. } | Api::Static { .. } => Kind::Variable,
        Api::IgnoredItem { .. } => Kind::Note,
        Api::ConcreteType {
            holder_surface: Some(_),
            ..
        } => Kind::Holder,
        Api::ForwardDeclaration { .. }
        | Api::OpaqueTypedef { .. }
        | Api::ConcreteType { .. }
        | Api::Typedef { .. }
        | Api::Enum { .. }
        | Api::Struct { .. }
        | Api::CType { .. }
        | Api::RustType { .. }
        | Api::Subclass { .. }
        | Api::ExternCppType { .. } => Kind::Type,
        Api::StringConstructor { .. } | Api::SubclassTraitItem { .. } => Kind::Item,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        first_free_by, Because, Derivation, Entry, Kind, LocalNames, NameIndex, Origin,
        OuterCandidates, Phase, Scope,
    };
    use crate::types::{make_ident, Namespace, QualifiedName};

    fn values() -> Scope {
        Scope::Values(Namespace::new())
    }

    fn generated() -> Entry {
        Entry::generated(Kind::Note, Phase::Functions)
    }

    /// A sequence of marked forms is walked from the place asked for.
    #[test]
    fn test_first_free_by_starts_at_first() {
        let marked = |n: usize| format!("f{}", "_".repeat(n));
        assert_eq!(
            first_free_by(0, marked, |name| name == "f"),
            ("f_".into(), 1)
        );
        assert_eq!(first_free_by(2, marked, |_| false), ("f__".into(), 2));
    }

    /// A local scope numbers past what it holds and what it has given.
    #[test]
    fn test_local_names_number_past_held_and_given_names() {
        let mut locals = LocalNames::past(["a".to_string(), "a1".to_string()]);
        assert_eq!(locals.allocate("a"), "a2");
        assert_eq!(locals.allocate("a"), "a3");
        assert_eq!(locals.allocate("b"), "b");
        let underscored = |n: usize| format!("b{}", "_".repeat(n));
        assert_eq!(locals.allocate_by(0, underscored), "b_");
    }

    /// Each place is asked of the outer scope once whatever inner scopes
    /// walk past it, and each gets the first place free in both.
    #[test]
    fn test_outer_candidates_are_asked_once() {
        let asked = std::cell::Cell::new(0);
        let outer = |name: &str| {
            asked.set(asked.get() + 1);
            ["a1", "a2", "a4"].contains(&name)
        };
        let candidate = |n: usize| format!("a{n}");
        let mut free = OuterCandidates::default();
        let mut first = LocalNames::past(["a0".to_string(), "a3".to_string()]);
        assert_eq!(first.allocate_from(&mut free, candidate, outer), "a5");
        let mut second = LocalNames::default();
        assert_eq!(second.allocate_from(&mut free, candidate, outer), "a0");
        assert_eq!(asked.get(), 6);
    }

    #[test]
    fn test_allocate_takes_the_stem_while_it_is_free() {
        let mut index = NameIndex::default();
        assert_eq!(index.allocate(&values(), "f", generated()), "f");
        assert_eq!(index.allocate(&values(), "f", generated()), "f1");
        assert_eq!(index.allocate(&values(), "f", generated()), "f2");
        assert_eq!(
            index.entry(&values(), "f2").map(|entry| &entry.derivation),
            Some(&Derivation::Numbered {
                stem: "f".into(),
                because: Because::Taken
            })
        );
    }

    #[test]
    fn test_allocate_skips_reserved_names() {
        let mut index = NameIndex::default();
        let spelled = Entry::from_cpp(Kind::Function, Phase::Statics, "f1", Some("f1"));
        index.reserve(&values(), "f1", spelled);
        index.give(&values(), "f", generated());
        assert_eq!(index.allocate(&values(), "f", generated()), "f2");
        assert!(index.is_taken(&values(), "f1"));
        assert!(!index.is_given(&values(), "f1"));
        assert_eq!(index.reserved_numbered_forms(&values(), "f"), 1);
    }

    #[test]
    fn test_forget_items_keeps_other_scopes() {
        let ns = Namespace::new();
        let mut index = NameIndex::default();
        index.give(&Scope::Items(ns.clone()), "a", generated());
        index.give(&values(), "a", generated());
        index.forget_items();
        assert!(!index.is_given(&Scope::Items(ns), "a"));
        assert!(index.is_given(&values(), "a"));
    }

    #[test]
    fn test_release_frees_only_the_kind_named() {
        let mut index = NameIndex::default();
        let variable = Entry::generated(Kind::Variable, Phase::Parse);
        index.give(&values(), "v", variable);
        index.give(&values(), "f", generated());
        index.release(&values(), "v", Kind::Variable);
        index.release(&values(), "f", Kind::Variable);
        assert!(!index.is_given(&values(), "v"));
        assert!(index.is_given(&values(), "f"));
    }

    #[test]
    fn test_scopes_are_apart() {
        let ns = Namespace::new();
        let mut index = NameIndex::default();
        let class = Scope::members_of(&QualifiedName::new(&ns, make_ident("A")));
        index.give(&Scope::Types(ns.clone()), "A", generated());
        assert!(!index.is_taken(&Scope::Values(ns.clone()), "A"));
        assert!(!index.is_taken(&class, "A"));
        assert_eq!(index.allocate(&Scope::Values(ns), "A", generated()), "A");
        assert_eq!(index.allocate(&class, "A", generated()), "A");
        assert_eq!(class.to_string(), "members of `A`");
    }

    #[test]
    fn test_peer_members_are_a_scope_of_their_own() {
        let class = Scope::members_of(&QualifiedName::new(&Namespace::new(), make_ident("A")));
        let mut index = NameIndex::default();
        index.give(&Scope::PeerMembers, "foo", generated());
        assert!(!index.is_given(&class, "foo"));
        assert_eq!(
            index.allocate(&Scope::PeerMembers, "foo", generated()),
            "foo1"
        );
        assert_eq!(
            Scope::PeerMembers.to_string(),
            "members of the peer classes"
        );
    }

    #[test]
    fn test_give_keeps_the_first_entry() {
        let mut index = NameIndex::default();
        assert!(index.give(&values(), "x", generated()));
        let spelled = Entry::from_cpp(Kind::Variable, Phase::Statics, "x", Some("x"));
        assert!(!index.give(&values(), "x", spelled));
        assert_eq!(
            index.entry(&values(), "x").map(|entry| entry.origin),
            Some(Origin::Generated)
        );
    }

    #[test]
    fn test_origin_ranks_spelled_first() {
        assert!(Origin::Spelled > Origin::Derived);
        assert!(Origin::Derived > Origin::Generated);
        let escaped = Entry::from_cpp(Kind::Function, Phase::Statics, "type_", Some("type"));
        assert_eq!(escaped.origin, Origin::Derived);
        let genuine = Entry::from_cpp(Kind::Function, Phase::Statics, "type_", Some("type_"));
        assert_eq!(genuine.origin, Origin::Spelled);
    }

    #[test]
    fn test_rename_note_says_why() {
        let escaped = Entry::from_cpp(Kind::Variable, Phase::Parse, "type_", Some("type"));
        assert_eq!(escaped.rename_note(), None);
        let outranked = escaped.clone().numbered("type_", Because::Outranked);
        assert_eq!(
            outranked.rename_note().as_deref(),
            Some(" C++: `type`, numbered because C++ spells another item `type_`.")
        );
        let taken = generated().numbered("f", Because::Taken);
        assert_eq!(
            taken.rename_note().as_deref(),
            Some(" C++: `f`, numbered because another item holds `f`.")
        );
        let overload = escaped.numbered("type_", Because::Overload { ordinal: None });
        assert_eq!(overload.rename_note(), None);
    }

    #[test]
    fn test_every_numbering_reason_but_an_overload_has_a_note() {
        assert_eq!(
            Because::Flattened.rename_note("A::B", "A_B").as_deref(),
            Some(" C++: `A::B`, numbered because another type is `A_B`.")
        );
        assert_eq!(
            Because::Taken.why("f").as_deref(),
            Some("another item holds `f`")
        );
        assert_eq!(Because::Overload { ordinal: Some(1) }.why("f"), None);
    }

    #[test]
    fn test_an_alias_is_numbered_past_items_and_names_declared_outside() {
        let ns = Namespace::new();
        let mut index = NameIndex::default();
        index.give(
            &Scope::Items(ns.clone()),
            "A_autocxx_nested",
            Entry::generated(Kind::Type, Phase::Parse),
        );
        let alias =
            index.allocate_alias(&ns, "A_autocxx_nested", |name| name == "A_autocxx_nested1");
        assert_eq!(alias, "A_autocxx_nested2");
        assert!(!index.is_taken(&Scope::Items(ns.clone()), &alias));
        index.forget_items();
        assert!(index.is_taken(&Scope::Aliases(ns.clone()), &alias));
        assert_eq!(
            index.allocate_alias(&ns, "A_autocxx_nested", |_| false),
            "A_autocxx_nested"
        );
    }

    #[test]
    fn test_dump_lists_given_and_reserved_names() {
        let mut index = NameIndex::default();
        index.give(&values(), "b", generated());
        index.reserve(&values(), "a", generated());
        index.reserve(&values(), "b", generated());
        let dump = index.dump();
        let lines: Vec<&str> = dump.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("  values of ``: a (reserved) Entry {"));
        assert!(lines[1].starts_with("  values of ``: b Entry {"));
    }

    #[test]
    fn test_a_derived_name_numbered_beside_a_spelled_one_is_outranked() {
        let mut index = NameIndex::default();
        let genuine = Entry::from_cpp(Kind::Variable, Phase::Statics, "type_", Some("type_"));
        index.give(&values(), "type_", genuine);
        let escaped = Entry::from_cpp(Kind::Variable, Phase::Statics, "type_", Some("type"));
        assert_eq!(index.allocate(&values(), "type_", escaped), "type_1");
        assert_eq!(
            index
                .entry(&values(), "type_1")
                .map(|entry| &entry.derivation),
            Some(&Derivation::Numbered {
                stem: "type_".into(),
                because: Because::Outranked
            })
        );
    }
}
