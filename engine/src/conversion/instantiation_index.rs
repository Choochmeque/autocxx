// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! What is known about each template instantiation a conversion names.
//!
//! One row per concrete type, by the name it was made under, found also by
//! each C++ spelling which reached it and, for a `std::pair`, by its identity.

use indexmap::map::IndexMap;
use syn::{Type, TypePath};

use super::{
    api::{AnalysisPhase, Api, CanonicalTemplate, ConcreteProvenance, HolderSurface},
    apivec::ApiVec,
    parse::InstantiationIdentity,
};
use crate::types::QualifiedName;

/// The facts about one instantiation.
#[derive(Clone, Debug, Default)]
struct InstRow {
    /// What an earlier phase made it from.
    written_definition: Option<Type>,
    /// For a type a `concrete!` directive registered from its spelling alone:
    /// the definition of the first conversion which reached it, if one has.
    found_definition: Option<Option<Type>>,
    /// The identity of a type made under a directive's name.
    identity: Option<InstantiationIdentity>,
    /// The template, for a completed specialization.
    canonical: Option<CanonicalTemplate>,
    /// An argument nothing in this header defines, which it holds by value.
    incomplete_argument: Option<QualifiedName>,
    /// Whether it is the holder of a `const` reference a variable's getter
    /// returns.
    const_ref_holder: bool,
}

/// What concrete type a spelling names, for the holders of variables'
/// getters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpelledHolder<'a> {
    /// None yet.
    Unmade,
    /// The holder of a `const` reference.
    ConstRef(&'a QualifiedName),
    /// One which is not such a holder.
    Other,
}

/// Where an [`InstIndex`] stood, to go back to with [`InstIndex::rollback`].
#[derive(Clone, Copy, Debug)]
pub struct InstMark {
    rows: usize,
    spellings: usize,
    pair_identities: usize,
}

/// Every instantiation a conversion has met, with what it knows of each.
///
/// Each map only gains entries at its end, which is what lets
/// [`Self::rollback`] be a truncation.
#[derive(Debug, Default)]
pub struct InstIndex {
    rows: IndexMap<QualifiedName, InstRow>,
    /// Each C++ spelling, with the concrete type it names.
    by_spelling: IndexMap<String, QualifiedName>,
    /// The first `std::pair` made for each identity.
    by_pair_identity: IndexMap<String, QualifiedName>,
}

impl InstIndex {
    /// The concrete types in `apis`, which an earlier phase made.
    /// `canonical_template` names the template of a completed specialization
    /// from its path and spelling.
    pub fn of_apis<A: AnalysisPhase>(
        apis: &ApiVec<A>,
        canonical_template: fn(&TypePath, &str) -> CanonicalTemplate,
    ) -> Self {
        let mut index = Self::default();
        for api in apis.iter() {
            let Api::ConcreteType {
                rs_definition,
                cpp_definition,
                holder_surface,
                incomplete_argument,
                provenance,
                ..
            } = api
            else {
                continue;
            };
            index.bind_spelling(cpp_definition.as_str(), api.name());
            let row = index.row_for(api.name());
            row.const_ref_holder = matches!(holder_surface, Some(HolderSurface::ConstRef { .. }));
            if let Some(argument) = incomplete_argument {
                row.incomplete_argument = Some(argument.clone());
            }
            match rs_definition {
                Some(rs_definition) => {
                    let definition: Type = (**rs_definition).clone().into();
                    if let (ConcreteProvenance::CanonicalSpecialization, Type::Path(typ)) =
                        (provenance, &definition)
                    {
                        row.canonical = Some(canonical_template(typ, cpp_definition));
                    }
                    row.written_definition = Some(definition);
                }
                None => row.found_definition = Some(None),
            }
        }
        index
    }

    /// The row for `made`, added if there is none.
    fn row_for(&mut self, made: &QualifiedName) -> &mut InstRow {
        self.rows.entry(made.clone()).or_default()
    }

    /// Files `spelling` as a C++ name of `made`.
    pub fn bind_spelling(&mut self, spelling: impl Into<String>, made: &QualifiedName) {
        self.row_for(made);
        self.by_spelling.insert(spelling.into(), made.clone());
    }

    /// Files `spelling` as a C++ name of `made`, the holder of a `const`
    /// reference.
    pub fn bind_const_ref_holder(&mut self, spelling: impl Into<String>, made: &QualifiedName) {
        self.bind_spelling(spelling, made);
        self.row_for(made).const_ref_holder = true;
    }

    /// Files `made` as the `std::pair` of `identity`, unless one is already.
    pub fn note_pair(&mut self, identity: String, made: &QualifiedName) {
        self.row_for(made);
        self.by_pair_identity
            .entry(identity)
            .or_insert_with(|| made.clone());
    }

    pub fn set_identity(&mut self, made: &QualifiedName, identity: InstantiationIdentity) {
        self.row_for(made).identity = Some(identity);
    }

    pub fn set_canonical(&mut self, made: &QualifiedName, canonical: CanonicalTemplate) {
        self.row_for(made).canonical = Some(canonical);
    }

    pub fn set_incomplete_argument(&mut self, made: &QualifiedName, argument: QualifiedName) {
        self.row_for(made).incomplete_argument = Some(argument);
    }

    /// Records `definition` as what a conversion found `made` to be built
    /// from, where `made` awaits one.
    pub fn find_definition(&mut self, made: &QualifiedName, definition: &Type) {
        if let Some(InstRow {
            found_definition: Some(found @ None),
            ..
        }) = self.rows.get_mut(made)
        {
            *found = Some(definition.clone());
        }
    }

    /// The concrete type `spelling` names.
    #[must_use]
    pub fn made_for_spelling(&self, spelling: &str) -> Option<&QualifiedName> {
        self.by_spelling.get(spelling)
    }

    /// What concrete type `spelling` names, as a variable's getter sees it.
    #[must_use]
    pub fn holder_for_spelling(&self, spelling: &str) -> SpelledHolder<'_> {
        match self.by_spelling.get(spelling) {
            None => SpelledHolder::Unmade,
            Some(made) if self.rows.get(made).is_some_and(|row| row.const_ref_holder) => {
                SpelledHolder::ConstRef(made)
            }
            Some(_) => SpelledHolder::Other,
        }
    }

    /// The concrete type of each spelling, in the order the spellings were
    /// met: a type once per spelling of it.
    pub fn spelled_types(&self) -> impl Iterator<Item = &QualifiedName> {
        self.by_spelling.values()
    }

    /// What an earlier phase made `made` from.
    #[must_use]
    pub fn written_definition(&self, made: &QualifiedName) -> Option<&Type> {
        self.rows
            .get(made)
            .and_then(|row| row.written_definition.as_ref())
    }

    /// The template `made` is a completed specialization of.
    #[must_use]
    pub fn canonical(&self, made: &QualifiedName) -> Option<&CanonicalTemplate> {
        self.rows.get(made).and_then(|row| row.canonical.as_ref())
    }

    /// The argument nothing in this header defines which `made` holds by
    /// value.
    #[must_use]
    pub fn incomplete_argument(&self, made: &QualifiedName) -> Option<&QualifiedName> {
        self.rows
            .get(made)
            .and_then(|row| row.incomplete_argument.as_ref())
    }

    /// The `std::pair` first made for `identity`.
    #[must_use]
    pub fn pair_made_for(&self, identity: &str) -> Option<&QualifiedName> {
        self.by_pair_identity.get(identity)
    }

    /// The definition a conversion found for `made`, a type a `concrete!`
    /// directive registered from its spelling alone.
    #[must_use]
    pub fn found_definition(&self, made: &QualifiedName) -> Option<&Type> {
        self.rows
            .get(made)
            .and_then(|row| row.found_definition.as_ref())
            .and_then(Option::as_ref)
    }

    /// The identity of `made`, where it was made under a directive's name.
    #[must_use]
    pub fn identity(&self, made: &QualifiedName) -> Option<&InstantiationIdentity> {
        self.rows.get(made).and_then(|row| row.identity.as_ref())
    }

    /// Each concrete type with what an earlier phase made it from.
    pub fn written_definitions(&self) -> impl Iterator<Item = (&QualifiedName, &Type)> {
        self.rows.iter().filter_map(|(made, row)| {
            row.written_definition
                .as_ref()
                .map(|definition| (made, definition))
        })
    }

    /// Where the index stands now.
    #[must_use]
    pub fn mark(&self) -> InstMark {
        InstMark {
            rows: self.rows.len(),
            spellings: self.by_spelling.len(),
            pair_identities: self.by_pair_identity.len(),
        }
    }

    /// Forgets every row, spelling and pair added since `mark`. A fact
    /// recorded since then on an older row stays.
    pub fn rollback(&mut self, mark: InstMark) {
        self.rows.truncate(mark.rows);
        self.by_spelling.truncate(mark.spellings);
        self.by_pair_identity.truncate(mark.pair_identities);
    }
}

#[cfg(test)]
mod tests {
    use super::{InstIndex, SpelledHolder};
    use crate::conversion::api::{
        Api, ApiName, CanonicalTemplate, ConcreteProvenance, HolderSurface, MapContainer, NullPhase,
    };
    use crate::conversion::apivec::ApiVec;
    use crate::conversion::parse::{identity_of, IdentityFacts, WrittenIdentities};
    use crate::types::QualifiedName;
    use syn::{parse_quote, Type};

    struct NoAliases(WrittenIdentities);

    impl IdentityFacts for NoAliases {
        fn written(&self) -> &WrittenIdentities {
            &self.0
        }
        fn alias_target(&self, _: &QualifiedName) -> Option<&Type> {
            None
        }
    }

    fn name(name: &str) -> QualifiedName {
        QualifiedName::new_from_cpp_name(name)
    }

    #[test]
    fn spellings_of_one_type_share_its_row() {
        let mut index = InstIndex::default();
        index.bind_spelling("Foo<int>", &name("Foo_int"));
        index.bind_spelling("Foo<signed int>", &name("Foo_int"));
        assert_eq!(index.rows.len(), 1);
        assert_eq!(
            index.by_spelling.get("Foo<signed int>"),
            Some(&name("Foo_int"))
        );
    }

    #[test]
    fn a_type_is_listed_once_per_spelling_with_its_facts() {
        let mut index = InstIndex::default();
        let map = name("Map_int");
        let other = name("Other");
        index.bind_spelling("std::map<int, int>", &map);
        index.bind_spelling("Other<int>", &other);
        index.bind_spelling("std::map<signed int, int>", &map);
        index.set_canonical(&map, CanonicalTemplate::Map(MapContainer::Ordered));
        index.set_incomplete_argument(&other, name("Incomplete"));
        assert_eq!(
            index.spelled_types().collect::<Vec<_>>(),
            [&map, &other, &map]
        );
        assert_eq!(index.made_for_spelling("Other<int>"), Some(&other));
        assert_eq!(
            index.canonical(&map),
            Some(&CanonicalTemplate::Map(MapContainer::Ordered))
        );
        assert_eq!(index.canonical(&other), None);
        assert_eq!(index.incomplete_argument(&other), Some(&name("Incomplete")));
        assert_eq!(index.written_definition(&map), None);
    }

    fn concrete(
        made: &str,
        cpp_definition: &str,
        holder_surface: Option<HolderSurface>,
    ) -> Api<NullPhase> {
        Api::ConcreteType {
            name: ApiName::new_from_qualified_name(name(made)),
            rs_definition: None,
            cpp_definition: cpp_definition.into(),
            function_value: None,
            holder_surface,
            constructor_and_allocator_deps: Vec::new(),
            incomplete_argument: None,
            provenance: ConcreteProvenance::Written,
            std_container: None,
        }
    }

    #[test]
    fn a_spelling_names_a_const_ref_holder_only_where_one_was_made() {
        let item: Type = parse_quote! { root::Item };
        let mut apis: ApiVec<NullPhase> = ApiVec::new();
        apis.push(concrete(
            "Held",
            "std::reference_wrapper<const Item>",
            Some(HolderSurface::ConstRef {
                payload: Box::new(item.into()),
                deps: std::iter::once(name("Item")).collect(),
            }),
        ));
        apis.push(concrete("Other", "Other<int>", None));
        let mut index = InstIndex::of_apis(&apis, |_, _| CanonicalTemplate::Other("unused".into()));
        assert_eq!(
            index.holder_for_spelling("std::reference_wrapper<const Item>"),
            SpelledHolder::ConstRef(&name("Held"))
        );
        assert_eq!(
            index.holder_for_spelling("Other<int>"),
            SpelledHolder::Other
        );
        assert_eq!(index.holder_for_spelling("New<int>"), SpelledHolder::Unmade);
        index.bind_const_ref_holder("New<int>", &name("New"));
        assert_eq!(
            index.holder_for_spelling("New<int>"),
            SpelledHolder::ConstRef(&name("New"))
        );
    }

    #[test]
    fn the_first_pair_of_an_identity_stays() {
        let mut index = InstIndex::default();
        index.note_pair("std::pair<int, int>".into(), &name("First"));
        index.note_pair("std::pair<int, int>".into(), &name("Second"));
        assert_eq!(
            index.by_pair_identity.get("std::pair<int, int>"),
            Some(&name("First"))
        );
    }

    #[test]
    fn a_found_definition_is_recorded_once_and_only_where_awaited() {
        let mut index = InstIndex::default();
        let made = name("Directive");
        let first: Type = parse_quote! { root::Foo<i32> };
        let second: Type = parse_quote! { root::Foo<u32> };
        index.find_definition(&made, &first);
        assert!(index.rows.is_empty());
        index.row_for(&made).found_definition = Some(None);
        index.find_definition(&made, &first);
        index.find_definition(&made, &second);
        assert_eq!(
            index
                .rows
                .get(&made)
                .and_then(|row| row.found_definition.clone()),
            Some(Some(first))
        );
    }

    #[test]
    fn rollback_forgets_what_came_after_the_mark() {
        let mut index = InstIndex::default();
        let kept = name("Kept");
        let gone = name("Gone");
        index.bind_spelling("Kept<int>", &kept);
        let mark = index.mark();
        index.bind_spelling("Kept<signed int>", &kept);
        index.bind_spelling("Gone<int>", &gone);
        index.note_pair("std::pair<int, int>".into(), &gone);
        index.set_canonical(&gone, CanonicalTemplate::Other("Gone".into()));
        index.set_incomplete_argument(&kept, name("Incomplete"));
        index.rollback(mark);
        assert_eq!(index.rows.len(), 1);
        assert_eq!(index.by_spelling.len(), 1);
        assert!(index.by_pair_identity.is_empty());
        assert_eq!(
            index
                .rows
                .get(&kept)
                .and_then(|row| row.incomplete_argument.clone()),
            Some(name("Incomplete"))
        );
        assert_eq!(index.row_for(&gone).canonical, None);
    }

    #[test]
    fn an_identity_goes_with_its_row() {
        let mut index = InstIndex::default();
        let made = name("Chosen");
        let definition: Type = parse_quote! { root::Foo<i32> };
        let identity = identity_of(&definition, &NoAliases(WrittenIdentities::default()));
        let mark = index.mark();
        index.set_identity(&made, identity.clone());
        assert_eq!(index.identity(&made), Some(&identity));
        index.rollback(mark);
        assert_eq!(index.identity(&made), None);
    }
}
