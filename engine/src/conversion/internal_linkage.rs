// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Which types the generated C++ holds that have internal linkage.

use indexmap::set::IndexSet as HashSet;
use syn::{GenericArgument, PathArguments, Type};

use crate::conversion::{
    analysis::{deps::HasDependencies, fun::FnPhase},
    api::Api,
    apivec::ApiVec,
};
use crate::parse_callbacks::ParseCallbackResults;
use crate::types::QualifiedName;

/// The types of the bindings which are, or are instantiated over, a type
/// declared in an anonymous namespace.
///
/// A class C++ defines in the generated header with a member of such a type
/// has to be in an anonymous namespace itself: a class shared by every file
/// including the header cannot hold a type each file has a different one of.
#[derive(Default)]
pub struct InternalLinkage(HashSet<QualifiedName>);

impl InternalLinkage {
    /// Adds every type in `apis` naming, at any depth, a type declared in an
    /// anonymous namespace: through an instantiation's arguments or a
    /// typedef. Noted before garbage collection as well, which drops typedefs
    /// an argument may still be written as.
    pub fn note(&mut self, apis: &ApiVec<FnPhase>, parse_callback_results: &ParseCallbackResults) {
        let internal = |name: &QualifiedName, found: &HashSet<QualifiedName>| {
            parse_callback_results.has_internal_linkage(name) || found.contains(name)
        };
        // An instantiation's argument may itself be an instantiation or a
        // typedef, in any order in `apis`.
        loop {
            let newly: Vec<QualifiedName> = apis
                .iter()
                .filter(|api| !internal(api.name(), &self.0))
                .filter(|api| match api {
                    Api::ConcreteType {
                        rs_definition: Some(definition),
                        ..
                    } => {
                        let mut names = Vec::new();
                        named_types(definition, &mut names);
                        names.iter().any(|name| internal(name, &self.0))
                    }
                    Api::Typedef { .. } => api.deps().any(|target| internal(target, &self.0)),
                    _ => false,
                })
                .map(|api| api.name().clone())
                .collect();
            if newly.is_empty() {
                break;
            }
            self.0.extend(newly);
        }
        self.0.extend(
            apis.iter()
                .map(Api::name)
                .filter(|name| parse_callback_results.has_internal_linkage(name))
                .cloned(),
        );
    }

    /// Whether `name` is, or is instantiated over, a type with internal
    /// linkage.
    #[must_use]
    pub fn holds(&self, name: &QualifiedName) -> bool {
        self.0.contains(name)
    }

    /// `definition`, of a class with members of the types `held`, in an
    /// anonymous namespace where one of them has internal linkage.
    #[must_use]
    pub fn scope_definition<'n>(
        &self,
        held: impl IntoIterator<Item = &'n QualifiedName>,
        definition: String,
    ) -> String {
        if held.into_iter().any(|name| self.holds(name)) {
            Self::in_anonymous_namespace(&definition)
        } else {
            definition
        }
    }

    /// `definition` in an anonymous namespace.
    #[must_use]
    pub fn in_anonymous_namespace(definition: &str) -> String {
        format!("namespace {{\n{definition}\n}}")
    }
}

/// The name of each type `ty` spells, with its template arguments' at any
/// depth.
fn named_types(ty: &Type, names: &mut Vec<QualifiedName>) {
    match ty {
        Type::Path(typ) => {
            names.push(QualifiedName::from_type_path(typ));
            for segment in &typ.path.segments {
                if let PathArguments::AngleBracketed(args) = &segment.arguments {
                    for arg in &args.args {
                        if let GenericArgument::Type(inner) = arg {
                            named_types(inner, names);
                        }
                    }
                }
            }
        }
        Type::Ptr(ptr) => named_types(&ptr.elem, names),
        Type::Reference(reference) => named_types(&reference.elem, names),
        Type::Array(array) => named_types(&array.elem, names),
        Type::Slice(slice) => named_types(&slice.elem, names),
        Type::Group(group) => named_types(&group.elem, names),
        Type::Paren(paren) => named_types(&paren.elem, names),
        Type::Tuple(tuple) => {
            for elem in &tuple.elems {
                named_types(elem, names);
            }
        }
        _ => {}
    }
}
