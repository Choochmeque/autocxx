// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! What a `generate!` directive gets for a name a namespace-scope `using`
//! makes visible: `namespace b { using a::T; }` and `generate!("b::T")`
//! generate `a::T` and re-export it from `b` as `T`, as `using namespace a;`
//! in `b` does. An enumerator a `using enum a::E;` makes visible is a
//! constant of `a::E`'s type.

use autocxx_parser::IncludeCppConfig;
use indexmap::set::IndexSet as HashSet;

use crate::{
    conversion::{
        api::{Api, EnumDefinition, NestedCppNames},
        apivec::ApiVec,
        convert_error::ConvertErrorFromCpp,
        name_index::{Entry, Kind, NameIndex, Phase, Scope},
        parse::{bindgen_spelling, unescaped_keyword},
        using_index::{FoundThroughUsing, UsingIndex},
    },
    types::{make_ident, validate_str_ok_for_rust, Namespace, NamespaceSpellings, QualifiedName},
};

use super::fun::{FnAnalysis, FnKind, FnPhase};

/// One `pub use` in the output module of a namespace.
#[derive(Debug, PartialEq, Eq)]
pub struct UsingReExport {
    /// The namespace the using-declaration is written in.
    pub namespace: Namespace,
    /// The item re-exported, by its Rust path in the output: for an
    /// enumerator, its enumeration.
    pub target: QualifiedName,
    /// The Rust name of the enumerator, where one is re-exported.
    pub enumerator: Option<String>,
    pub kind: Kind,
    /// The name it is re-exported under in `namespace`.
    pub name: String,
}

/// A re-export for each item a `generate!` directive reaches through a
/// namespace-scope `using`, under the name the `using` makes visible: given
/// by the index, so numbered apart from what the namespace declares itself
/// and, for an overload set, from the overloads before it.
///
/// Using-directives can make two entities visible under a name which C++
/// then does not let it be used for, as two namespaces they nominate each
/// declaring a type of that name: that is an error. Functions found in
/// several are one overload set.
pub fn using_reexports(
    config: &IncludeCppConfig,
    usings: &UsingIndex,
    namespace_spellings: &NamespaceSpellings,
    apis: &ApiVec<FnPhase>,
    names: &mut NameIndex,
) -> Result<Vec<UsingReExport>, ConvertErrorFromCpp> {
    let nested_cpp_names = NestedCppNames::new(config, apis.iter().map(Api::name_info));
    let mut reexports = Vec::new();
    for directive in config.must_generate_list() {
        let Some(found) = usings.found_through_using(&directive) else {
            continue;
        };
        if found.ambiguous {
            return Err(ambiguity(directive, found));
        }
        let visible = QualifiedName::new_from_cpp_name(&directive);
        let namespace = rust_namespace(visible.get_namespace(), namespace_spellings);
        let reached = reached_items(found, apis, &nested_cpp_names);
        // The name the `using` makes visible, which is its target's own:
        // where that is no Rust identifier, the target's Rust name.
        let visible_name = visible.get_final_item();
        let Some(stem) = validate_str_ok_for_rust(visible_name)
            .is_ok()
            .then(|| visible_name.to_string())
            .or_else(|| reached.first().map(Reached::rust_name))
        else {
            continue;
        };
        for Reached {
            target,
            enumerator,
            kind,
        } in reached
        {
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
                enumerator,
                kind,
                name,
            });
        }
    }
    Ok(reexports)
}

/// One item lookup through a `using` reached.
struct Reached {
    /// Its Rust path in the output: for an enumerator, its enumeration's.
    target: QualifiedName,
    /// The Rust name of the enumerator, for one.
    enumerator: Option<String>,
    kind: Kind,
}

impl Reached {
    fn rust_name(&self) -> String {
        self.enumerator
            .clone()
            .unwrap_or_else(|| self.target.get_final_item().to_string())
    }
}

/// The items of `apis` generating what `found` names.
fn reached_items(
    found: &FoundThroughUsing,
    apis: &ApiVec<FnPhase>,
    nested_cpp_names: &NestedCppNames,
) -> Vec<Reached> {
    let declarations = with_bindgen_spellings(&found.declarations);
    let mut reached: Vec<Reached> = apis
        .iter()
        .filter(|api| {
            api.allowlist_names(nested_cpp_names)
                .any(|name| declarations.contains(&name))
        })
        .filter_map(reexported_item)
        .map(|(target, kind)| Reached {
            target,
            enumerator: None,
            kind,
        })
        .collect();
    for (enumeration, enumerator) in &found.enumerators {
        let spellings = with_bindgen_spellings(std::slice::from_ref(enumeration));
        reached.extend(apis.iter().find_map(|api| {
            let Api::Enum { item, .. } = api else {
                return None;
            };
            api.allowlist_names(nested_cpp_names)
                .any(|name| spellings.contains(&name))
                .then(|| enumerator_constant(item, enumerator))
                .flatten()
                .map(|constant| Reached {
                    target: api.name().clone(),
                    enumerator: Some(constant),
                    kind: Kind::Item,
                })
        }));
    }
    reached
}

/// The Rust name of the constant of `enumeration` for the enumerator C++
/// names `enumerator`: a variant, or an associated constant of an alias.
/// bindgen escapes a keyword by appending `_`, which a name of that spelling
/// in C++ already ends with.
fn enumerator_constant(enumeration: &EnumDefinition, enumerator: &str) -> Option<String> {
    let constants: Vec<&syn::Ident> = enumeration
        .enumerators()
        .into_iter()
        .chain(&enumeration.aliases)
        .collect();
    constants
        .iter()
        .find(|constant| **constant == enumerator)
        .or_else(|| {
            constants.iter().find(|constant| {
                unescaped_keyword(&constant.to_string()).as_deref() == Some(enumerator)
            })
        })
        .map(ToString::to_string)
}

/// The error for a `generate!` of `directive`, whose lookup finds more than
/// one entity C++ does not let it be used for.
fn ambiguity(directive: String, found: &FoundThroughUsing) -> ConvertErrorFromCpp {
    let enumerators = found.enumerators.iter().map(|(enumeration, enumerator)| {
        let enumeration = QualifiedName::new_from_cpp_name(enumeration);
        let scope = enumeration
            .get_namespace()
            .push(enumeration.get_final_item().to_string());
        QualifiedName::new(&scope, make_ident(enumerator)).to_cpp_name()
    });
    let candidates: Vec<String> = found
        .declarations
        .iter()
        .cloned()
        .chain(enumerators)
        .map(|candidate| format!("'{candidate}'"))
        .collect();
    ConvertErrorFromCpp::AmbiguousThroughUsing(directive, candidates.join(" and "))
}

/// Each of `names` as C++ spells it and, where a namespace in it is a Rust
/// keyword, as bindgen does.
fn with_bindgen_spellings(names: &[String]) -> Vec<String> {
    names
        .iter()
        .flat_map(|name| std::iter::once(name.clone()).chain(bindgen_spelling(name)))
        .collect()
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
