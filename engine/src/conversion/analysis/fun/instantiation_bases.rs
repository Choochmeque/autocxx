// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! What a class inherits from a class template instantiation which an
//! `instantiable!` directive names: `class B : public S<A>` with
//! `concrete!("S<A>", SA)` and `instantiable!("SA")`.
//!
//! bindgen reports nothing of a specialization, so the members are the class
//! template's, read as for the instantiation itself (see
//! `add_template_instantiation_members`). They are the specialization's only
//! where it is instantiated from the primary template, so a base instantiated
//! from a partial specialization, an explicit specialization or a standard
//! library template gets nothing. The directive is the user's word that the
//! instantiation has them. Each is called through a pointer to member typed
//! with its signature, so one the specialization does not have fails to
//! compile rather than calling something else.

use indexmap::map::IndexMap as HashMap;
use syn::Type;

use super::{instantiated_template, FnAnalyzer, FnPrePhase1};
use crate::{
    conversion::{
        analysis::pod::{
            InstantiationBaseMembers, InstantiationBaseUse, InstantiationBaseUses, PodAnalysis,
        },
        api::Api,
        apivec::ApiVec,
    },
    parse_callbacks::InstantiationBase,
    types::QualifiedName,
    vendored_bindgen::callbacks::InstantiationKind,
};

/// An `instantiable!` concrete type, as a base names it.
struct Instantiable<'a> {
    name: &'a QualifiedName,
    definition: Option<&'a Type>,
    cpp_definition: &'a str,
    template: Option<QualifiedName>,
}

impl FnAnalyzer<'_> {
    /// Record on each class with a base which is a class template
    /// instantiation an `instantiable!` directive names what that directive
    /// does for it; see the module documentation. A class no such directive
    /// reaches is left as it was.
    pub(super) fn add_instantiation_base_members(
        &mut self,
        apis: ApiVec<FnPrePhase1>,
    ) -> ApiVec<FnPrePhase1> {
        if self.instantiable_concrete_types.is_empty() {
            return apis;
        }
        let uses = self.instantiation_base_uses(&apis);
        if uses.is_empty() {
            return apis;
        }
        apis.into_iter()
            .map(|api| match api {
                Api::Struct {
                    name,
                    details,
                    mut analysis,
                } => {
                    if let Some(uses) = uses.get(&name.name) {
                        analysis.instantiation_base_uses = uses.clone();
                    }
                    Api::Struct {
                        name,
                        details,
                        analysis,
                    }
                }
                other => other,
            })
            .collect()
    }

    /// What `instantiable!` does for each class with a base it names.
    fn instantiation_base_uses(
        &self,
        apis: &ApiVec<FnPrePhase1>,
    ) -> HashMap<QualifiedName, InstantiationBaseUses> {
        let instantiables: Vec<Instantiable<'_>> = apis
            .iter()
            .filter_map(|api| match api {
                Api::ConcreteType {
                    name,
                    rs_definition,
                    cpp_definition,
                    holder_surface: None,
                    ..
                } if self.instantiable_concrete_types.contains(&name.name) => Some(Instantiable {
                    name: &name.name,
                    definition: rs_definition.as_deref().map(|ty| &ty.0),
                    cpp_definition,
                    template: instantiated_template(rs_definition.as_deref(), cpp_definition),
                }),
                _ => None,
            })
            .collect();
        let mut uses_by_class = HashMap::new();
        for api in apis.iter() {
            let Api::Struct {
                name,
                analysis:
                    PodAnalysis {
                        has_unnamed_base: true,
                        ..
                    },
                ..
            } = api
            else {
                continue;
            };
            let Some(reported) = self.parse_callback_results.get_bases(&name.name) else {
                continue;
            };
            let mut uses = InstantiationBaseUses {
                uses: Vec::new(),
                covers_every_unnamed_base: !reported.any_unnamed_other,
            };
            for base in &reported.instantiations {
                match self.instantiable_named_by(base, &instantiables) {
                    Some(instantiable) => uses.uses.push(InstantiationBaseUse {
                        base: instantiable.cpp_definition.to_owned(),
                        concrete: instantiable.name.clone(),
                        members: members_of(base, instantiable),
                    }),
                    None => uses.covers_every_unnamed_base = false,
                }
            }
            if !uses.uses.is_empty() {
                uses_by_class.insert(name.name.clone(), uses);
            }
        }
        uses_by_class
    }

    /// The `instantiable!` concrete type `base` is, if it is one.
    fn instantiable_named_by<'i>(
        &self,
        base: &InstantiationBase,
        instantiables: &'i [Instantiable<'i>],
    ) -> Option<&'i Instantiable<'i>> {
        // Tokens bindgen wrote. Unparseable ones name nothing, which leaves
        // the class as it was without the directive.
        let ty = syn::parse_str::<Type>(&base.rendered).ok()?;
        let found = self.type_converter.concrete_type_for(
            &ty,
            instantiables
                .iter()
                .map(|instantiable| (instantiable.name, instantiable.definition)),
        )?;
        instantiables
            .iter()
            .find(|instantiable| *instantiable.name == found)
    }
}

/// What becomes of the members a class inherits from `base`, which is
/// `instantiable`.
fn members_of(
    base: &InstantiationBase,
    instantiable: &Instantiable<'_>,
) -> InstantiationBaseMembers {
    let is_std = base
        .template
        .as_ref()
        .or(instantiable.template.as_ref())
        .is_some_and(|template| {
            template
                .get_namespace()
                .iter()
                .next()
                .is_some_and(|ns| ns == "std")
        });
    if is_std {
        return InstantiationBaseMembers::Standard;
    }
    match base.kind {
        InstantiationKind::Partial => InstantiationBaseMembers::PartialSpecialization,
        InstantiationKind::Explicit => InstantiationBaseMembers::ExplicitSpecialization,
        InstantiationKind::Implicit if !base.is_public => InstantiationBaseMembers::NotPublic,
        InstantiationKind::Implicit => InstantiationBaseMembers::Bound,
    }
}

#[cfg(test)]
mod tests {
    use super::members_of;
    use crate::{
        conversion::analysis::pod::InstantiationBaseMembers, parse_callbacks::InstantiationBase,
        types::QualifiedName, vendored_bindgen::callbacks::InstantiationKind,
    };

    fn base(template: &str, kind: InstantiationKind, is_public: bool) -> InstantiationBase {
        InstantiationBase {
            rendered: String::new(),
            template: Some(QualifiedName::new_from_cpp_name(template)),
            kind,
            is_public,
        }
    }

    #[test]
    fn only_a_public_primary_template_instantiation_binds_members() {
        let instantiable = super::Instantiable {
            name: &QualifiedName::new_from_cpp_name("SA"),
            definition: None,
            cpp_definition: "S<A>",
            template: None,
        };
        let cases = [
            (
                base("S", InstantiationKind::Implicit, true),
                InstantiationBaseMembers::Bound,
            ),
            (
                base("S", InstantiationKind::Implicit, false),
                InstantiationBaseMembers::NotPublic,
            ),
            (
                base("S", InstantiationKind::Partial, true),
                InstantiationBaseMembers::PartialSpecialization,
            ),
            (
                base("S", InstantiationKind::Explicit, true),
                InstantiationBaseMembers::ExplicitSpecialization,
            ),
            (
                base("std::vector", InstantiationKind::Implicit, true),
                InstantiationBaseMembers::Standard,
            ),
        ];
        for (base, expected) in cases {
            assert_eq!(members_of(&base, &instantiable), expected);
        }
    }
}
