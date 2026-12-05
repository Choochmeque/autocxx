// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Which C++ type a template instantiation is, however it was spelled.
//!
//! Two spellings of one instantiation - `Interval<Id>` with `using Id = int;`
//! and `Interval<int>`, `std::set<Item>` with or without its defaults - reach
//! the analysis as different Rust types. Where bindgen marked the
//! instantiation (see [`super::specializations`]) its canonical arguments say
//! what it is: an [`InstantiationIdentity`] renders the template and those
//! arguments from bindgen's item paths, never from a C++ spelling, so it
//! keeps apart what a spelling may run together. Elsewhere the identity is
//! the type as written with every alias followed.

use indexmap::map::{Entry, IndexMap as HashMap};
use indexmap::set::IndexSet as HashSet;
use quote::ToTokens;
use syn::{GenericArgument, PathArguments, Type, TypePath};

use crate::conversion::type_helpers::{ptr_is_mut, unwrap_const, unwrap_written_arguments_differ};
use crate::types::QualifiedName;

use super::specializations::{cpp_name_parts, marker_parts};

/// One C++ type, the same for every spelling of it which bindgen marked.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct InstantiationIdentity(String);

impl InstantiationIdentity {
    #[cfg(test)]
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

/// The identity of each marked instantiation the analysis receives written
/// back, which no longer carries its canonical arguments, by what it was
/// written back as. A written form two different instantiations share - a
/// template bindgen writes without arguments - has none.
#[derive(Clone, Debug, Default)]
pub(crate) struct WrittenIdentities(HashMap<String, Option<InstantiationIdentity>>);

impl WrittenIdentities {
    pub(crate) fn record(&mut self, written: &Type, identity: InstantiationIdentity) {
        let Type::Path(written) = written else {
            return;
        };
        match self.0.entry(key(written)) {
            Entry::Vacant(entry) => {
                entry.insert(Some(identity));
            }
            Entry::Occupied(mut entry) => {
                if entry.get().as_ref() != Some(&identity) {
                    entry.insert(None);
                }
            }
        }
    }

    fn get(&self, typ: &TypePath) -> Option<&InstantiationIdentity> {
        self.0.get(&key(typ)).and_then(Option::as_ref)
    }
}

/// `typ` as the bindgen mod spells it: the analysis renames its root `output`.
fn key(typ: &TypePath) -> String {
    let mut typ = typ.clone();
    if let Some(first) = typ.path.segments.first_mut() {
        if first.ident == "output" {
            first.ident = syn::Ident::new("root", first.ident.span());
        }
    }
    typ.to_token_stream().to_string()
}

/// What [`identity_of`] may look up beyond the type in front of it.
pub(crate) trait IdentityFacts {
    fn written(&self) -> &WrittenIdentities;
    /// The target bindgen wrote for the alias `name`, if it is one.
    fn alias_target(&self, name: &QualifiedName) -> Option<&Type>;
}

impl IdentityFacts for WrittenIdentities {
    fn written(&self) -> &WrittenIdentities {
        self
    }
    fn alias_target(&self, _: &QualifiedName) -> Option<&Type> {
        None
    }
}

/// The identity of `ty`, which is a marker, a completed instantiation or one
/// bindgen wrote back.
pub(crate) fn identity_of(ty: &Type, facts: &dyn IdentityFacts) -> InstantiationIdentity {
    InstantiationIdentity(render(ty, facts, &mut HashSet::new()))
}

/// The identity of the marker `written`, `arguments`.
pub(crate) fn identity_of_marker(written: &Type, arguments: &Type) -> InstantiationIdentity {
    InstantiationIdentity(render_marker(
        written,
        arguments,
        &WrittenIdentities::default(),
        &mut HashSet::new(),
    ))
}

fn render(ty: &Type, facts: &dyn IdentityFacts, seen: &mut HashSet<QualifiedName>) -> String {
    match ty {
        Type::Path(typ) if typ.qself.is_none() => {
            if let Some((written, arguments)) = marker_parts(typ) {
                return render_marker(written, arguments, facts, seen);
            }
            if let Some(inner) = unwrap_written_arguments_differ(typ) {
                return render(inner, facts, seen);
            }
            if let Some((inner, _)) = cpp_name_parts(ty) {
                return render(inner, facts, seen);
            }
            if let Some(inner) = unwrap_const(typ) {
                return format!("const {}", render(inner, facts, seen));
            }
            if let Some(identity) = facts.written().get(typ) {
                return identity.0.clone();
            }
            let last = typ.path.segments.last().map(|s| &s.arguments);
            // An alias template's own parameters would be left in its target.
            if !matches!(last, Some(PathArguments::AngleBracketed(_))) {
                let name = QualifiedName::from_type_path(typ);
                if let Some(target) = facts.alias_target(&name) {
                    if seen.insert(name) {
                        return render(target, facts, seen);
                    }
                }
            }
            let arguments = match last {
                Some(PathArguments::AngleBracketed(args)) => args
                    .args
                    .iter()
                    .map(|arg| match arg {
                        GenericArgument::Type(arg) => render(arg, facts, seen),
                        _ => arg.to_token_stream().to_string(),
                    })
                    .collect(),
                _ => Vec::new(),
            };
            with_arguments(typ, arguments)
        }
        Type::Ptr(ptr) => format!(
            "{}({})",
            if ptr_is_mut(&ptr.mutability) {
                "ptr"
            } else {
                "ptr_const"
            },
            render(&ptr.elem, facts, seen)
        ),
        Type::Reference(reference) => format!(
            "{}({})",
            if reference.mutability.is_some() {
                "ref"
            } else {
                "ref_const"
            },
            render(&reference.elem, facts, seen)
        ),
        Type::Paren(inner) => render(&inner.elem, facts, seen),
        Type::Group(inner) => render(&inner.elem, facts, seen),
        _ => ty.to_token_stream().to_string(),
    }
}

fn render_marker(
    written: &Type,
    arguments: &Type,
    facts: &dyn IdentityFacts,
    seen: &mut HashSet<QualifiedName>,
) -> String {
    match (written, arguments) {
        (Type::Path(written), Type::Tuple(arguments)) => with_arguments(
            written,
            arguments
                .elems
                .iter()
                .map(|argument| render(argument, facts, seen))
                .collect(),
        ),
        _ => written.to_token_stream().to_string(),
    }
}

/// The template `typ` names, by bindgen's path to it, applied to
/// `arguments`; a path without arguments where there are none.
fn with_arguments(typ: &TypePath, arguments: Vec<String>) -> String {
    let template = typ
        .path
        .segments
        .iter()
        .enumerate()
        .map(|(index, segment)| match segment.ident.to_string() {
            ident if index == 0 && ident == "output" => "root".to_string(),
            ident => ident,
        })
        .collect::<Vec<_>>()
        .join("::");
    if arguments.is_empty() {
        template
    } else {
        format!("{template}<{}>", arguments.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::{identity_of, identity_of_marker, IdentityFacts, WrittenIdentities};
    use crate::types::QualifiedName;
    use syn::{parse_quote, Type};

    struct Aliases(WrittenIdentities, Vec<(QualifiedName, Type)>);

    impl IdentityFacts for Aliases {
        fn written(&self) -> &WrittenIdentities {
            &self.0
        }
        fn alias_target(&self, name: &QualifiedName) -> Option<&Type> {
            self.1.iter().find(|(n, _)| n == name).map(|(_, t)| t)
        }
    }

    fn interval_marker(written: Type) -> (Type, Type) {
        (
            written,
            parse_quote! { (__bindgen_marker_CppName<::std::os::raw::c_uint, "unsigned int">,) },
        )
    }

    /// `Interval<uint32_t>` written back, `Interval<unsigned int>` completed
    /// and the same through a chain of aliases are one type.
    #[test]
    fn spellings_of_one_instantiation_are_one_identity() {
        let (written, arguments) = interval_marker(parse_quote! { root::Interval<u32> });
        let canonical = identity_of_marker(&written, &arguments);
        assert_eq!(canonical.as_str(), "root::Interval<std::os::raw::c_uint>");
        let mut recorded = WrittenIdentities::default();
        recorded.record(&written, canonical.clone());
        let facts = Aliases(
            recorded,
            vec![
                (
                    QualifiedName::new_from_cpp_name("Id"),
                    parse_quote! { root::Uint },
                ),
                (
                    QualifiedName::new_from_cpp_name("Uint"),
                    parse_quote! { ::std::os::raw::c_uint },
                ),
            ],
        );
        let as_converted: Type = parse_quote! { output::Interval<u32> };
        assert_eq!(identity_of(&as_converted, &facts), canonical);
        let completed: Type = parse_quote! {
            output::Interval<__bindgen_marker_CppName<::std::os::raw::c_uint, "unsigned int">>
        };
        assert_eq!(identity_of(&completed, &facts), canonical);
        let through_aliases: Type = parse_quote! { output::Interval<root::Id> };
        assert_eq!(identity_of(&through_aliases, &facts), canonical);
        let other: Type = parse_quote! { output::Interval<::std::os::raw::c_int> };
        assert_ne!(identity_of(&other, &facts), canonical);
    }

    /// A written form two instantiations share names neither.
    #[test]
    fn a_shared_written_form_has_no_identity() {
        let mut recorded = WrittenIdentities::default();
        let bare: Type = parse_quote! { root::std::set };
        let (_, ints) = interval_marker(bare.clone());
        recorded.record(&bare, identity_of_marker(&bare, &ints));
        recorded.record(
            &bare,
            identity_of_marker(
                &bare,
                &parse_quote! { (__bindgen_marker_CppName<root::Item, "Item">,) },
            ),
        );
        assert_eq!(identity_of(&bare, &recorded).as_str(), "root::std::set");
    }

    /// Bindgen's paths, not C++ spellings: a const argument and a nested
    /// marker render from what they name.
    #[test]
    fn nested_markers_render_from_their_paths() {
        let written: Type = parse_quote! { root::std::set };
        let arguments: Type = parse_quote! { (
            __bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::pair, (
                __bindgen_marker_CppName<__bindgen_marker_Const<::std::os::raw::c_int>, "const int">,
                __bindgen_marker_CppName<root::Item, "Item">,
            )>, "std::pair<const int, Item>">,
        ) };
        assert_eq!(
            identity_of_marker(&written, &arguments).as_str(),
            "root::std::set<root::std::pair<const std::os::raw::c_int, root::Item>>"
        );
    }
}
