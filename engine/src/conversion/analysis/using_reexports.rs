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
        generated_names,
        name_index::{Entry, Kind, NameIndex, Phase, Scope},
        parse::{bindgen_spelling, escaped_variable_spelling, unescaped_keyword},
        using_index::{FoundThroughUsing, UsingIndex},
    },
    types::{make_ident, validate_str_ok_for_rust, Namespace, NamespaceSpellings, QualifiedName},
    vendored_bindgen::callbacks::Visibility,
};

use super::fun::{FnAnalysis, FnKind, FnPhase};

/// One `pub use` in the output module of a namespace.
#[derive(Debug, PartialEq, Eq)]
pub struct UsingReExport {
    /// The namespace the using-declaration is written in, or that of the
    /// class it is written in.
    pub namespace: Namespace,
    /// For a using-declaration written in a class, the member it declares
    /// there, as C++ spells it.
    pub member: Option<String>,
    /// The item re-exported, by its Rust path in the output: for an
    /// enumerator, its enumeration.
    pub target: QualifiedName,
    /// The Rust name of the enumerator, where one is re-exported.
    pub enumerator: Option<String>,
    pub kind: Kind,
    /// The name it is re-exported under in `namespace`, or for an enumerator
    /// a class's declaration brings in, among the class's members.
    pub name: String,
    /// The class an enumerator is an associated constant of.
    pub class: Option<QualifiedName>,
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
    for spelling in config.must_generate_list() {
        let directive = spelling.cpp();
        let Some(found) = usings.found_through_using(directive) else {
            continue;
        };
        if found.ambiguous {
            return Err(ambiguity(spelling.written().to_string(), found));
        }
        let visible = QualifiedName::new_from_cpp_name(directive);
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
                member: None,
                target,
                enumerator,
                kind,
                name,
                class: None,
            });
        }
    }
    reexports.extend(member_type_reexports(usings, apis, names));
    reexports.extend(class_enumerators(usings, apis, names));
    Ok(reexports)
}

/// A re-export on each class of each member type a public `using Base::T;`
/// written in it brings in, where the member type is public in `Base` and
/// generated. Named as bindgen names a member type the class declares
/// itself, by the index.
fn member_type_reexports(
    usings: &UsingIndex,
    apis: &ApiVec<FnPhase>,
    names: &mut NameIndex,
) -> Vec<UsingReExport> {
    let types: HashSet<QualifiedName> = apis
        .iter()
        .filter_map(reexported_item)
        .filter(|(_, kind)| *kind == Kind::Type)
        .map(|(target, _)| target)
        .collect();
    let mut reexports = Vec::new();
    for api in apis.iter() {
        let Api::Struct { name, .. } = api else {
            continue;
        };
        let class = QualifiedName::new_from_cpp_name(
            &name
                .nested_cpp_spelling()
                .unwrap_or_else(|| name.name.to_cpp_name()),
        );
        let namespace = name.name.get_namespace();
        for import in usings.member_types_of(&name.name) {
            if import.own
                || !import.target_is_public
                || !matches!(import.visibility, Visibility::Public)
                || !types.contains(&import.target)
            {
                continue;
            }
            // A member type's name is an identifier.
            let member = QualifiedName::new(
                &class
                    .get_namespace()
                    .push(class.get_final_item().to_string()),
                make_ident(&import.name),
            )
            .to_cpp_name();
            let stem = generated_names::member_item(name.name.get_final_item(), &import.name);
            let entry = Entry::from_cpp(Kind::Type, Phase::ReExports, &stem, Some(&member));
            let allocated = names.allocate_avoiding(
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
                member: Some(member),
                target: import.target.clone(),
                enumerator: None,
                kind: Kind::Type,
                name: allocated,
                class: None,
            });
        }
    }
    reexports
}

/// An associated constant of each class for each enumerator a public
/// using-declaration or using-enum-declaration written in it brings in, as
/// C++ code names it `D::E1`, named by the index among the class's members.
fn class_enumerators(
    usings: &UsingIndex,
    apis: &ApiVec<FnPhase>,
    names: &mut NameIndex,
) -> Vec<UsingReExport> {
    let mut constants = Vec::new();
    for api in apis.iter() {
        let Api::Struct { name, analysis, .. } = api else {
            continue;
        };
        if analysis.pod.num_generics > 0 {
            continue;
        }
        let class = &name.name;
        let namespace = class.get_namespace();
        let members = Scope::Members(namespace.clone(), class.get_final_item().to_string());
        // The class's static data members are its associated items too.
        for member in apis.iter().filter_map(|api| match api {
            Api::Const {
                member: Some(member),
                ..
            }
            | Api::Static {
                member: Some(member),
                ..
            } if member.class == *class => Some(member),
            _ => None,
        }) {
            let entry = Entry::from_cpp(
                Kind::Variable,
                Phase::ReExports,
                &member.rust_name,
                Some(&member.cpp_name),
            );
            names.reserve(&members, &member.rust_name, entry);
        }
        for import in usings.enumerators_of(class) {
            if !matches!(import.visibility, Visibility::Public) {
                continue;
            }
            let Some(enumeration) = import.enumeration.as_ref() else {
                continue;
            };
            let enumerators: Vec<String> = match generated_enumeration(apis, enumeration) {
                Some(definition) => import.enumerator.as_ref().map_or_else(
                    || {
                        definition
                            .enumerators()
                            .into_iter()
                            .chain(&definition.aliases)
                            .map(ToString::to_string)
                            .collect()
                    },
                    |enumerator| {
                        enumerator_constant(definition, enumerator)
                            .into_iter()
                            .collect()
                    },
                ),
                // Generated by bindgen alone, as code outside cannot name it,
                // with a constant of each enumerator's name.
                None if !import.enumeration_is_public => import
                    .enumerators
                    .iter()
                    .map(|enumerator| {
                        escaped_variable_spelling(enumerator).unwrap_or_else(|| enumerator.clone())
                    })
                    .collect(),
                None => continue,
            };
            for constant in enumerators {
                let cpp_name = unescaped_keyword(&constant).unwrap_or_else(|| constant.clone());
                let entry =
                    Entry::from_cpp(Kind::Item, Phase::ReExports, &constant, Some(&cpp_name));
                // The name was reserved for the member the using-declaration
                // declares, which this constant is.
                let reserved_for_it = !names.is_given(&members, &constant)
                    && names
                        .entry(&members, &constant)
                        .is_some_and(|held| held.cpp_name.as_deref() == Some(cpp_name.as_str()));
                let allocated = if reserved_for_it && names.give(&members, &constant, entry.clone())
                {
                    constant.clone()
                } else {
                    names.allocate(&members, &constant, entry)
                };
                constants.push(UsingReExport {
                    namespace: namespace.clone(),
                    member: None,
                    target: enumeration.clone(),
                    enumerator: Some(constant),
                    kind: Kind::Item,
                    name: allocated,
                    class: Some(class.clone()),
                });
            }
        }
    }
    constants
}

/// The definition of the enumeration `apis` generates as `name`.
fn generated_enumeration<'a>(
    apis: &'a ApiVec<FnPhase>,
    name: &QualifiedName,
) -> Option<&'a EnumDefinition> {
    apis.iter().find_map(|api| match api {
        Api::Enum {
            name: api_name,
            item,
        } if api_name.name == *name => Some(item),
        _ => None,
    })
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
        bindgen_spelling(&written.name_of("item").written()).map_or_else(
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
