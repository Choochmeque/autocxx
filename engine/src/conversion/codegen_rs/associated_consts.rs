// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use syn::{
    parse_quote,
    visit_mut::{self, VisitMut},
    Item, Lifetime, Path, Type, TypePath, TypeReference,
};

use crate::{
    conversion::{api::StaticMember, type_helpers::strip_const_markers},
    minisyn::ItemConst,
    types::{make_ident, QualifiedName},
};

use super::{utils::find_output_mod_root, ImplBlockDetails};

/// A static data member whose value C++ fixed, as an associated constant of
/// its class, `Anna::SIZE`, with the value of the constant bindgen generated
/// beside the class.
///
/// The type is bindgen's, which for such a constant is an integer, a float,
/// `bool` or a string's bytes; an alias of one of those is reached through
/// bindgen's mod, where it is declared.
pub(super) fn associated_const(member: &StaticMember, const_item: &ItemConst) -> ImplBlockDetails {
    let (ty, value) = in_output_mod(&member.generated, const_item);
    let ident = make_ident(&member.rust_name);
    let cpp_name = member
        .class
        .as_cpp_name()
        .member(&member.cpp_name)
        .written();
    let doc = if member.rust_name == member.cpp_name {
        format!("The C++ static data member `{cpp_name}`.")
    } else {
        format!(
            "The C++ static data member `{cpp_name}`, named `{}` because `{}` is a Rust keyword.",
            member.rust_name, member.cpp_name
        )
    };
    let class = member.class.get_final_ident();
    ImplBlockDetails {
        item: parse_quote! {
            #[doc = #doc]
            pub const #ident: #ty = #value;
        },
        ty: parse_quote! { #class },
    }
}

/// A constant of the output mod with the value of bindgen's `name`, for one a
/// `use` cannot name alone: beside a namespace called the same, bindgen's
/// module comes with it.
pub(super) fn constant_beside_module(name: &QualifiedName, const_item: &ItemConst) -> Item {
    let (ty, value) = in_output_mod(name, const_item);
    let ident = name.get_final_ident();
    parse_quote! {
        pub const #ident: #ty = #value;
    }
}

/// The type of bindgen's constant `name` and a path to it, both as the output
/// mod writes them.
fn in_output_mod(name: &QualifiedName, const_item: &ItemConst) -> (Type, Path) {
    let ns = name.get_namespace();
    let mut ty = strip_const_markers(&const_item.ty).clone();
    InOutputMod {
        root: find_output_mod_root(ns).map(Into::into).collect(),
    }
    .visit_type_mut(&mut ty);
    let value = find_output_mod_root(ns).chain(name.get_bindgen_path_idents());
    (ty, parse_quote! { #(#value)::* })
}

/// Rewrites bindgen's paths, which start at its `root` mod, to reach that mod
/// from the output mod, and gives a reference the `'static` lifetime a
/// constant's reference has.
struct InOutputMod {
    root: Vec<syn::Ident>,
}

impl VisitMut for InOutputMod {
    fn visit_type_path_mut(&mut self, typ: &mut TypePath) {
        visit_mut::visit_type_path_mut(self, typ);
        if typ.qself.is_none()
            && typ.path.leading_colon.is_none()
            && typ
                .path
                .segments
                .first()
                .is_some_and(|seg| seg.ident == "root")
        {
            let root = &self.root;
            let rest = &typ.path.segments;
            let path: Path = parse_quote! { #(#root ::)* bindgen :: #rest };
            typ.path = path;
        }
    }

    fn visit_type_reference_mut(&mut self, reference: &mut TypeReference) {
        visit_mut::visit_type_reference_mut(self, reference);
        if reference.lifetime.is_none() {
            reference.lifetime = Some(Lifetime::new("'static", proc_macro2::Span::call_site()));
        }
    }
}
