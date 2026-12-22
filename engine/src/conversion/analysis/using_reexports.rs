// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! What a `generate!` directive gets for a name a namespace-scope
//! using-declaration makes visible: `namespace b { using a::T; }` and
//! `generate!("b::T")` generate `a::T` and re-export it from `b` as `T`.

use autocxx_parser::IncludeCppConfig;
use indexmap::set::IndexSet as HashSet;

use crate::{
    conversion::{
        api::{Api, NestedCppNames},
        apivec::ApiVec,
        name_index::{Entry, Kind, NameIndex, Phase, Scope},
        parse::bindgen_spelling,
        using_index::UsingIndex,
    },
    types::{make_ident, validate_str_ok_for_rust, Namespace, NamespaceSpellings, QualifiedName},
};

use super::fun::{FnAnalysis, FnKind, FnPhase};

/// One `pub use` in the output module of a namespace.
#[derive(Debug, PartialEq, Eq)]
pub struct UsingReExport {
    /// The namespace the using-declaration is written in.
    pub namespace: Namespace,
    /// The item re-exported, by its Rust path in the output.
    pub target: QualifiedName,
    pub kind: Kind,
    /// The name it is re-exported under in `namespace`.
    pub name: String,
}

/// A re-export for each item a `generate!` directive reaches through a
/// namespace-scope using-declaration, under the name the declaration makes
/// visible: given by the index, so numbered apart from what the namespace
/// declares itself and, for an overload set, from the overloads before it.
pub fn using_reexports(
    config: &IncludeCppConfig,
    usings: &UsingIndex,
    namespace_spellings: &NamespaceSpellings,
    apis: &ApiVec<FnPhase>,
    names: &mut NameIndex,
) -> Vec<UsingReExport> {
    let nested_cpp_names = NestedCppNames::new(config, apis.iter().map(Api::name_info));
    let mut reexports = Vec::new();
    for directive in config.must_generate_list() {
        let Some(targets) = usings.declared_targets(&directive) else {
            continue;
        };
        let visible = QualifiedName::new_from_cpp_name(&directive);
        let namespace = rust_namespace(visible.get_namespace(), namespace_spellings);
        let reached: Vec<(QualifiedName, Kind)> = apis
            .iter()
            .filter(|api| {
                api.allowlist_names(&nested_cpp_names)
                    .any(|name| targets.contains(&name))
            })
            .filter_map(reexported_item)
            .collect();
        // The name the declaration makes visible, which is its target's own:
        // where that is no Rust identifier, the target's Rust name.
        let visible_name = visible.get_final_item();
        let Some(stem) = validate_str_ok_for_rust(visible_name)
            .is_ok()
            .then(|| visible_name.to_string())
            .or_else(|| {
                reached
                    .first()
                    .map(|(target, _)| target.get_final_item().to_string())
            })
        else {
            continue;
        };
        for (target, kind) in reached {
            let entry = Entry::from_cpp(kind, Phase::ReExports, &stem, Some(visible_name));
            let name = names.allocate_avoiding(
                &Scope::Items(namespace.clone()),
                &[
                    Scope::Types(namespace.clone()),
                    Scope::Values(namespace.clone()),
                ],
                &stem,
                entry,
            );
            reexports.push(UsingReExport {
                namespace: namespace.clone(),
                target,
                kind,
                name,
            });
        }
    }
    reexports
}

/// The namespace bindgen made of the one C++ writes as `written`, or where
/// it made none, `written` spelled as bindgen would.
fn rust_namespace(written: &Namespace, spellings: &NamespaceSpellings) -> Namespace {
    let cpp_path = written.to_cpp_path();
    spellings.written_as(&cpp_path).unwrap_or_else(|| {
        // Spelled with an item after it, which is not escaped.
        bindgen_spelling(&format!("{cpp_path}::item")).map_or_else(
            || written.clone(),
            |spelling| {
                QualifiedName::new_from_cpp_name(&spelling)
                    .get_namespace()
                    .clone()
            },
        )
    })
}

/// The Rust path of each item of `apis` a `pub use` can name.
#[must_use]
pub fn reexported_items(apis: &ApiVec<FnPhase>) -> HashSet<QualifiedName> {
    apis.iter()
        .filter_map(|api| reexported_item(api).map(|(target, _)| target))
        .collect()
}

/// The Rust path of the item `api` puts in the output module of its
/// namespace, where it is one a `pub use` can name.
fn reexported_item(api: &Api<FnPhase>) -> Option<(QualifiedName, Kind)> {
    let ns = api.name().get_namespace();
    match api {
        Api::Function {
            analysis:
                FnAnalysis {
                    kind: FnKind::Function,
                    rust_name,
                    ..
                },
            ..
        } => Some((
            QualifiedName::new(ns, make_ident(rust_name)),
            Kind::Function,
        )),
        Api::Struct { .. }
        | Api::Enum { .. }
        | Api::Typedef { .. }
        | Api::OpaqueTypedef { .. }
        | Api::ForwardDeclaration { .. }
        | Api::ConcreteType { .. } => Some((api.name().clone(), Kind::Type)),
        Api::Static { .. } | Api::Const { .. } => Some((api.name().clone(), Kind::Variable)),
        _ => None,
    }
}
