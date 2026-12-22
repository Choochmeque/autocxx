// Copyright 2022 Google LLC
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//    https://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use crate::conversion::refusal::{Note, Quiet};
use crate::conversion::{generated_names, name_index};
use indexmap::set::IndexSet as HashSet;

use crate::{
    conversion::{
        api::ApiName,
        convert_error::{ErrorContext, HiddenDeclaration},
        ConvertErrorFromCpp,
    },
    types::{make_ident, QualifiedName},
};

use super::api::{AnalysisPhase, Api};
use crate::conversion::convert_error::ErrorContextType;
use crate::minisyn::Ident;

/// What we append to a function's or constant's name to file the stub which
/// records that a type took that name away from it.
const DISPLACED_ROLE: &str = "hidden";

/// A type C++ can still name with an elaborated type specifier once something
/// hides it, and which is therefore worth keeping in preference to whatever
/// hid it.
///
/// A typedef is deliberately not one: a hidden typedef name cannot be spelled
/// at all, so keeping it would only produce C++ which doesn't compile.
const fn is_unshadowable_type<P: AnalysisPhase>(api: &Api<P>) -> bool {
    matches!(
        api,
        Api::Struct { .. } | Api::Enum { .. } | Api::ForwardDeclaration { .. }
    )
}

/// What `api` is, if it is a declaration which C++ lets hide a type of the
/// same name and which bindgen reports under that name. A variable is one
/// too, but [`Api::discard_duplicates`] already gives way for it.
const fn hiding_declaration<P: AnalysisPhase>(api: &Api<P>) -> Option<HiddenDeclaration> {
    match api {
        Api::Function { .. } => Some(HiddenDeclaration::Function),
        Api::Const { member: None, .. } => Some(HiddenDeclaration::Constant),
        _ => None,
    }
}

/// The name a stub we filed for a displaced declaration answers to, however
/// many times we have had to re-file it, and what the declaration was;
/// `None` if `api` is no such stub.
fn displaced<P: AnalysisPhase>(api: &Api<P>) -> Option<(Ident, HiddenDeclaration)> {
    let Api::IgnoredItem {
        err: ConvertErrorFromCpp::HiddenByType { hidden, .. },
        note: Note::Stub(ctx),
        ..
    } = api
    else {
        return None;
    };
    match ctx.get_type() {
        ErrorContextType::SanitizedItem { lookup, .. } => Some((lookup.clone(), *hidden)),
        _ => None,
    }
}

/// Newtype wrapper for a list of APIs, which enforces the invariant
/// that each API has a unique name.
///
/// Specifically, each API should have a unique [`QualifiedName`] which is kept
/// within an [`ApiName`]. The [`QualifiedName`] is used to refer to this API
/// from others, e.g. to represent edges in the graph used for garbage collection,
/// so that's why this uniqueness is so important.
///
/// At present, this type also refuses to allow mutation of an API once it
/// has been added to a set. This is because the autocxx engine is
/// fundamentally organized into lots of analysis phases, each one _adding_
/// fields rather than mutating earlier fields. The idea here is that it's
/// impossible for stupid future maintainers (i.e. me) to make errors by
/// referring to fields before they're filled in. If a field exists, it's
/// correct.
///
/// While this is currently the case, it's possible that in future we could
/// see legitimate reasons to break this latter invariant and allow mutation
/// of APIs within an existing `ApiVec`. But it's extremely important that
/// the naming-uniqueness-invariant remains, so any such mutation should
/// allow mutation only of other fields, not the name.
#[derive(Debug)]
pub struct ApiVec<P: AnalysisPhase> {
    apis: Vec<Api<P>>,
    names: HashSet<QualifiedName>,
}

impl<P: AnalysisPhase> ApiVec<P> {
    pub(crate) fn push(&mut self, api: Api<P>) {
        let name = api.name().clone();
        if !self.already_contains(&name) {
            self.insert(api);
            return;
        }

        // The stub we file for a displaced declaration is documentation under a
        // name we invented, so whenever anything else wants that name, the
        // stub is the one that moves. That covers a C++ item which happens to
        // be called `foo_autocxx_hidden` arriving after us, and a stub of ours
        // arriving somewhere its name is already taken.
        if let Some((lookup, hidden)) = displaced(&api) {
            self.record_displaced(&QualifiedName::new(name.get_namespace(), lookup), hidden);
            return;
        }
        if let Some((lookup, hidden)) = self.take_displaced(&name) {
            self.push(api);
            self.record_displaced(&QualifiedName::new(name.get_namespace(), lookup), hidden);
            return;
        }

        if api.discard_duplicates() {
            // This is already an IgnoredItem or something else where
            // we can silently drop it.
            log::info!("Discarding duplicate API for {name}: {}", Quiet::Duplicate);
            return;
        }

        // C++ lets a function, a constant or an enumerator hide a type of the
        // same name declared in the same scope, just as a variable does, and
        // `bindgen` reports both under that one name. Only one of them can keep it, and it has to be
        // the type, since any other API we generate may depend on it -
        // including, quite possibly, the function's own signature.
        //
        // As it happens the type always arrives first, because
        // `ParseBindgen::parse_mod_items` pushes each struct as it walks the
        // mod and only hands over that mod's functions afterwards, in
        // `ParseForeignMod::finished`. Later phases rebuild an `ApiVec` by
        // pushing what an earlier one held, though, and synthesized functions
        // are appended as they are invented, so nothing here leans on that
        // ordering: whichever of the two turns up second, the type ends up
        // with the name.
        let incoming_hides_a_type =
            hiding_declaration(&api).filter(|_| self.contains_unshadowable_type(&name));
        let hidden_by_stored = if is_unshadowable_type(&api) {
            self.stored_hiding_declaration(&name)
        } else {
            None
        };
        if let Some(hidden) = incoming_hides_a_type.or(hidden_by_stored) {
            if hidden_by_stored.is_some() {
                self.retain(|stored| stored.name() != &name);
                self.insert(api);
            }
            self.record_displaced(&name, hidden);
            return;
        }

        log::info!(
            "Duplicate API for {name} - removing all of them and replacing with an IgnoredItem."
        );
        self.retain(|api| api.name() != &name);
        self.push(Api::IgnoredItem {
            name: ApiName::new_from_qualified_name(name.clone()),
            err: ConvertErrorFromCpp::DuplicateItemsFoundInParsing,
            note: Note::Stub(ErrorContext::new_for_item(name.get_final_ident())),
        });
    }

    /// Add an API whose name we have already established is free.
    fn insert(&mut self, api: Api<P>) {
        self.names.insert(api.name().clone());
        self.apis.push(api);
    }

    fn already_contains(&self, name: &QualifiedName) -> bool {
        self.names.contains(name)
    }

    /// Note that a function or constant has lost its name to a type of the
    /// same name.
    ///
    /// The declaration is not silently forgotten: it stays on as an
    /// `IgnoredItem` saying what happened to it, so that the output mod
    /// carries a documented stub for it. That item has to be filed under a
    /// name of our own, because the one the user knows it by is now the
    /// type's, but it still answers to the original name when `generate!`
    /// directives are matched - which is why a directive naming it is
    /// satisfied by the type rather than being reported as a failure. Giving
    /// the declaration a Rust name of its own would keep both, but that is a
    /// naming-policy decision rather than a fix for this clash.
    fn record_displaced(&mut self, hidden: &QualifiedName, declaration: HiddenDeclaration) {
        let lookup = hidden.get_final_ident();
        let stem = generated_names::companion(&lookup.to_string(), DISPLACED_ROLE);
        let filed_under = self.first_free_name(&QualifiedName::new(
            hidden.get_namespace(),
            make_ident(&stem),
        ));
        let numbered_from = (filed_under.get_final_item() != stem).then_some(stem);
        log::info!(
            "{declaration} {hidden} is hidden by a type of the same name; recording it as {filed_under}"
        );
        let display = filed_under.get_final_ident();
        self.insert(Api::IgnoredItem {
            name: ApiName::new_from_qualified_name(filed_under),
            err: ConvertErrorFromCpp::HiddenByType {
                hidden: declaration,
                numbered_from,
            },
            note: Note::Stub(ErrorContext::new_for_displaced_item(lookup, display)),
        });
    }

    /// Remove the displaced-declaration stub filed under this name, if that
    /// is what is there, and say what it stood for.
    fn take_displaced(&mut self, name: &QualifiedName) -> Option<(Ident, HiddenDeclaration)> {
        let index = self
            .apis
            .iter()
            .position(|api| api.name() == name && displaced(api).is_some())?;
        let stub = self.apis.remove(index);
        self.names.shift_remove(stub.name());
        displaced(&stub)
    }

    /// The first name in this family which nothing has claimed.
    fn first_free_name(&self, base: &QualifiedName) -> QualifiedName {
        let ns = base.get_namespace();
        let (name, _) = name_index::first_free(base.get_final_item(), 0, |candidate| {
            self.already_contains(&QualifiedName::new(ns, make_ident(candidate)))
        });
        QualifiedName::new(ns, make_ident(name))
    }

    /// Whether we already hold, under this name, a type which C++ can still
    /// name with an elaborated type specifier once something hides it - and
    /// which is therefore worth keeping in preference to the hiding
    /// declaration. See
    /// [`crate::conversion::codegen_cpp::type_to_cpp::UnshadowingAlias`].
    fn contains_unshadowable_type(&self, name: &QualifiedName) -> bool {
        self.apis
            .iter()
            .any(|api| api.name() == name && is_unshadowable_type(api))
    }

    /// What we hold under this name, if it is a declaration which hides a
    /// type of the same name.
    fn stored_hiding_declaration(&self, name: &QualifiedName) -> Option<HiddenDeclaration> {
        self.apis
            .iter()
            .filter(|api| api.name() == name)
            .find_map(hiding_declaration)
    }

    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn append(&mut self, more: &mut Self) {
        self.extend(more.apis.drain(..));
    }

    pub(crate) fn extend(&mut self, it: impl Iterator<Item = Api<P>>) {
        // Could be optimized in future
        for api in it {
            self.push(api);
        }
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &Api<P>> {
        self.apis.iter()
    }

    pub(crate) fn into_iter(self) -> impl Iterator<Item = Api<P>> {
        self.apis.into_iter()
    }

    pub(crate) const fn is_empty(&self) -> bool {
        self.apis.is_empty()
    }

    fn retain<F>(&mut self, f: F)
    where
        F: FnMut(&Api<P>) -> bool,
    {
        self.apis.retain(f);
        self.names.clear();
        self.names.extend(self.apis.iter().map(Api::name).cloned());
    }

    /// Removes each API for which `why` gives a reason it goes without a
    /// note. The only way to drop an API in place, so that each such removal
    /// is a decision with a name.
    pub fn remove_quietly<F>(&mut self, mut why: F)
    where
        F: FnMut(&Api<P>) -> Option<Quiet>,
    {
        self.retain(|api| {
            why(api).is_none_or(|reason| {
                log::info!("Removing {} without a note: {reason}", api.name());
                false
            })
        });
    }
}

impl<P: AnalysisPhase> Default for ApiVec<P> {
    fn default() -> Self {
        Self {
            apis: Vec::default(),
            names: HashSet::default(),
        }
    }
}

impl<P: AnalysisPhase> FromIterator<Api<P>> for ApiVec<P> {
    fn from_iter<I: IntoIterator<Item = Api<P>>>(iter: I) -> Self {
        let mut this = Self::new();
        for i in iter {
            // Could be optimized in future
            this.push(i);
        }
        this
    }
}

#[cfg(test)]
mod tests {
    use super::{displaced, ApiVec};
    use crate::conversion::api::{
        Api, ApiName, FuncToConvert, FunctionFacts, NullPhase, Provenance, StructDetails,
        VariableReach,
    };
    use crate::conversion::convert_error::ErrorContextType;
    use crate::conversion::convert_error::HiddenDeclaration;
    use crate::conversion::refusal::{Note, Quiet};

    use crate::conversion::ConvertErrorFromCpp;
    use crate::types::QualifiedName;

    use syn::parse_quote;

    fn name(id: &str) -> ApiName {
        ApiName::new_from_qualified_name(QualifiedName::new_from_cpp_name(id))
    }

    fn struct_api(id: &str) -> Api<NullPhase> {
        let ident = quote::format_ident!("{}", id);
        Api::Struct {
            name: name(id),
            details: Box::new(StructDetails {
                item: parse_quote! { pub struct #ident { pub a: u32 } },
                has_rvalue_reference_fields: false,
                layout: None,
                assignment_operators: Vec::new(),
            }),
            analysis: (),
        }
    }

    fn static_api(id: &str) -> Api<NullPhase> {
        Api::Static {
            name: name(id),
            cpp_ty: None,
            name_is_cpp_name: true,
            member: None,
            reach: VariableReach::Symbol,
        }
    }

    fn fn_api(id: &str) -> Api<NullPhase> {
        let ident = quote::format_ident!("{}", id);
        Api::Function {
            name: name(id),
            fun: Box::new(FuncToConvert {
                provenance: Provenance::Bindgen,
                ident: ident.into(),
                doc_attrs: Vec::new(),
                inputs: syn::punctuated::Punctuated::default(),
                variadic: false,
                output: parse_quote! {},
                vis: parse_quote! { pub },
                original_name: None,
                self_ty: None,
                synthesized_this_type: None,
                add_to_trait: None,
                synthetic_cpp: None,
                omitted_argument_form_of: None,
                function_type_params: Vec::new(),
                function_type_return: None,
                facts: FunctionFacts::default(),
            }),
            analysis: (),
        }
    }

    /// What `remove_quietly` removes is gone, names and all, so the name is
    /// free again; everything else stays in its order.
    #[test]
    fn removal_with_a_reason_frees_the_name() {
        let mut apis = ApiVec::new();
        apis.push(struct_api("first"));
        apis.push(fn_api("gone"));
        apis.push(struct_api("last"));
        apis.remove_quietly(|api| {
            (api.name().get_final_item() == "gone").then_some(Quiet::AbstractConstructor)
        });
        let kept: Vec<_> = apis.iter().map(|api| api.name().get_final_item()).collect();
        assert_eq!(kept, ["first", "last"]);
        apis.push(struct_api("gone"));
        assert_eq!(apis.iter().count(), 3);
    }

    /// C++ lets a variable share a name with a type - `struct stat {...};
    /// extern struct stat stat;` - and bindgen calls both of them `stat`. Only
    /// one of them can keep the name, and it has to be the type, since
    /// anything else we generate may depend on it.
    ///
    /// This is why [`Api::discard_duplicates`] answers `true` for
    /// [`Api::Static`]; see the note there about why the type is always the
    /// one already in the vec.
    #[test]
    fn variable_clashing_with_type_yields_to_it() {
        let mut apis = ApiVec::new();
        apis.push(struct_api("stat"));
        apis.push(static_api("stat"));
        let survivors: Vec<_> = apis.iter().collect();
        assert_eq!(survivors.len(), 1);
        assert!(
            matches!(survivors[0], Api::Struct { .. }),
            "the type should have survived, but we kept {:?}",
            survivors[0]
        );
    }

    /// A function hides a type of the same name in C++ exactly as a variable
    /// does - `struct foo {...}; void foo();` - and the type has to win for the
    /// same reason. The function is not forgotten, though: it stays on as an
    /// `IgnoredItem` under a name of its own, so that we can say what became
    /// of it.
    #[test]
    fn function_clashing_with_type_yields_to_it() {
        let mut apis = ApiVec::new();
        apis.push(struct_api("foo"));
        apis.push(fn_api("foo"));
        let survivors: Vec<_> = apis.iter().collect();
        assert_eq!(survivors.len(), 2);
        assert!(
            matches!(survivors[0], Api::Struct { .. }),
            "the type should have kept the name, but we kept {:?}",
            survivors[0]
        );
        let Api::IgnoredItem {
            err:
                ConvertErrorFromCpp::HiddenByType {
                    hidden: HiddenDeclaration::Function,
                    numbered_from: None,
                },
            note: Note::Stub(ctx),
            ..
        } = survivors[1]
        else {
            panic!(
                "expected the function to survive as an ignored item, got {:?}",
                survivors[1]
            );
        };
        assert_eq!(survivors[1].name().to_cpp_name(), "foo_autocxx_hidden");
        // The stub goes under a name of its own, but the user still knows the
        // item as `foo`, so that is what their directives are matched against.
        assert!(matches!(
            ctx.get_type(),
            ErrorContextType::SanitizedItem { lookup, display }
                if lookup == "foo" && display == "foo_autocxx_hidden"
        ));
    }

    /// An enumerator of an anonymous enum, or a constant, hides a type of the
    /// same name - `struct bar {...}; enum { bar };` - and gives way to it as
    /// a function does.
    #[test]
    fn constant_clashing_with_type_yields_to_it() {
        for constant_first in [false, true] {
            let mut apis = ApiVec::new();
            let constant = Api::Const {
                name: name("bar"),
                const_item: parse_quote! { pub const bar: u32 = 0; },
                written: false,
                member: None,
            };
            if constant_first {
                apis.push(constant);
                apis.push(struct_api("bar"));
            } else {
                apis.push(struct_api("bar"));
                apis.push(constant);
            }
            let survivors: Vec<_> = apis.iter().collect();
            assert_eq!(survivors.len(), 2);
            assert!(matches!(survivors[0], Api::Struct { .. }));
            assert_eq!(survivors[1].name().to_cpp_name(), "bar_autocxx_hidden");
            assert!(matches!(
                survivors[1],
                Api::IgnoredItem {
                    err: ConvertErrorFromCpp::HiddenByType {
                        hidden: HiddenDeclaration::Constant,
                        numbered_from: None,
                    },
                    ..
                }
            ));
        }
    }

    /// The parse phase happens to offer the type first, but nothing relies on
    /// that, so the other order has to reach the same place.
    #[test]
    fn type_arriving_after_the_function_still_wins() {
        let mut apis = ApiVec::new();
        apis.push(fn_api("foo"));
        apis.push(struct_api("foo"));
        let survivors: Vec<_> = apis.iter().collect();
        assert_eq!(survivors.len(), 2);
        assert!(
            matches!(survivors[0], Api::Struct { .. }),
            "the type should have taken the name, but we kept {:?}",
            survivors[0]
        );
        assert!(displaced(survivors[1]).is_some());
        assert_eq!(survivors[1].name().to_cpp_name(), "foo_autocxx_hidden");
    }

    /// `foo_autocxx_hidden` is a name a C++ author may perfectly well have
    /// used. If they got there first, the stub takes the next name along
    /// rather than being dropped on the floor.
    #[test]
    fn stub_gives_way_to_a_real_api_which_got_the_name_first() {
        let mut apis = ApiVec::new();
        apis.push(struct_api("foo_autocxx_hidden"));
        apis.push(struct_api("foo"));
        apis.push(fn_api("foo"));
        let survivors: Vec<_> = apis.iter().collect();
        assert_eq!(survivors.len(), 3);
        assert_eq!(survivors[0].name().to_cpp_name(), "foo_autocxx_hidden");
        assert!(matches!(survivors[0], Api::Struct { .. }));
        assert_eq!(survivors[1].name().to_cpp_name(), "foo");
        assert!(displaced(survivors[2]).is_some());
        assert_eq!(survivors[2].name().to_cpp_name(), "foo_autocxx_hidden1");
    }

    /// And if they get there second, the stub moves aside: it is documentation
    /// under a name we invented, and the real API is neither.
    #[test]
    fn stub_gives_way_to_a_real_api_which_arrives_later() {
        let mut apis = ApiVec::new();
        apis.push(struct_api("foo"));
        apis.push(fn_api("foo"));
        apis.push(struct_api("foo_autocxx_hidden"));
        let mut survivors: Vec<_> = apis.iter().collect();
        survivors.sort_by_key(|api| api.name().to_cpp_name());
        assert_eq!(survivors.len(), 3);
        assert_eq!(survivors[0].name().to_cpp_name(), "foo");
        assert_eq!(survivors[1].name().to_cpp_name(), "foo_autocxx_hidden");
        assert!(
            matches!(survivors[1], Api::Struct { .. }),
            "the real type should have the name it asked for, but we kept {:?}",
            survivors[1]
        );
        assert!(displaced(survivors[2]).is_some());
        assert_eq!(survivors[2].name().to_cpp_name(), "foo_autocxx_hidden1");
    }

    /// The concession above is only made to a type C++ can still name once it
    /// is hidden. Nothing can rescue a hidden typedef, so a clash with one is
    /// still reported rather than resolved.
    #[test]
    fn function_clashing_with_unrescuable_type_is_not_preferred() {
        let mut apis = ApiVec::new();
        apis.push(Api::Typedef {
            name: name("foo"),
            item: crate::conversion::api::TypedefKind::Use(Box::new(parse_quote! { u32 })),
            old_tyname: None,
            analysis: (),
        });
        apis.push(fn_api("foo"));
        let survivors: Vec<_> = apis.iter().collect();
        assert_eq!(survivors.len(), 1);
        assert!(matches!(survivors[0], Api::IgnoredItem { .. }));
    }

    /// Two APIs which genuinely can't be told apart still lose out to an
    /// `IgnoredItem`, so that we document the problem rather than picking one
    /// arbitrarily.
    #[test]
    fn indistinguishable_duplicates_become_ignored() {
        let mut apis = ApiVec::new();
        apis.push(struct_api("Bob"));
        apis.push(struct_api("Bob"));
        let survivors: Vec<_> = apis.iter().collect();
        assert_eq!(survivors.len(), 1);
        assert!(matches!(survivors[0], Api::IgnoredItem { .. }));
    }

    /// Two functions which really are duplicates of each other are still
    /// reported: the concession above is to a type, not to whichever function
    /// happened to arrive first.
    #[test]
    fn duplicate_functions_become_ignored() {
        let mut apis = ApiVec::new();
        apis.push(fn_api("foo"));
        apis.push(fn_api("foo"));
        let survivors: Vec<_> = apis.iter().collect();
        assert_eq!(survivors.len(), 1);
        assert!(matches!(survivors[0], Api::IgnoredItem { .. }));
    }
}
