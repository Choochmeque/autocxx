// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Comparison operators C++ declares outside a class, which autocxx binds as
//! methods of the class their first parameter is.

use indexmap::set::IndexSet as HashSet;
use syn::{parse_quote, GenericArgument, PathArguments, Type, TypePath};

use crate::conversion::analysis::pod::PodPhase;
use crate::conversion::api::{Api, ApiName, Provenance};
use crate::conversion::apivec::ApiVec;
use crate::conversion::generated_names;
use crate::conversion::type_helpers::{ptr_is_mut, unwrap_const};
use crate::minisyn::FnArg;
use crate::types::{make_ident, QualifiedName};

use super::function_wrapper::{CppFunctionBody, CppFunctionKind};
use super::signature_check::receiver_class;

/// Make each non-member comparison operator bindgen generated a method of the
/// class its first parameter is, by value or by reference, where the APIs
/// hold that class; drop the others, which nothing binds.
///
/// The method is called through the operator expression, `lhs == rhs`, which
/// is how C++ code reaches a hidden friend: only argument-dependent lookup
/// finds one. It is autocxx's own, no member of the class, so a deriving class
/// inherits nothing from it.
pub(super) fn attach_non_member_comparison_operators(apis: ApiVec<PodPhase>) -> ApiVec<PodPhase> {
    let classes: HashSet<QualifiedName> = apis
        .iter()
        .filter_map(|api| match api {
            Api::Struct { name, .. } => Some(name.name.clone()),
            _ => None,
        })
        .collect();
    let mut taken: HashSet<QualifiedName> = apis.iter().map(|api| api.name().clone()).collect();
    let mut results = ApiVec::new();
    for api in apis.into_iter() {
        let Api::Function {
            name,
            mut fun,
            analysis,
        } = api
        else {
            results.push(api);
            continue;
        };
        // A member has a `this`, whether or not bindgen put it in an `impl`
        // block, which it does not for a virtual one.
        let Some(operator) = fun
            .comparison_operator
            .filter(|_| receiver_class(&fun).is_none())
        else {
            results.push(Api::Function {
                name,
                fun,
                analysis,
            });
            continue;
        };
        let Some((class, this)) = fun.inputs.first().and_then(|first| receiver(&first.0)) else {
            continue;
        };
        let class_name = QualifiedName::from_type_path(&class);
        if !classes.contains(&class_name) {
            continue;
        }
        let stem =
            generated_names::member_item(class_name.get_final_item(), &fun.ident.to_string());
        let mut ident = stem.clone();
        let mut suffix = 1;
        while !taken.insert(QualifiedName::new(
            class_name.get_namespace(),
            make_ident(&ident),
        )) {
            ident = generated_names::numbered(&stem, suffix);
            suffix += 1;
        }
        let rest = fun.inputs.iter().skip(1).cloned();
        fun.inputs = std::iter::once(FnArg::from(this)).chain(rest).collect();
        fun.provenance = Provenance::SynthesizedOther;
        fun.self_ty = Some(class_name.clone());
        fun.synthesized_this_type = Some(class_name.clone());
        fun.synthetic_cpp = Some((
            CppFunctionBody::ComparisonOperatorCall(operator),
            CppFunctionKind::Method,
        ));
        results.push(Api::Function {
            name: ApiName::new_with_cpp_name(
                class_name.get_namespace(),
                make_ident(ident),
                name.cpp_name_if_present().cloned(),
            ),
            fun,
            analysis,
        });
    }
    results
}

/// The class a comparison operator's first parameter is, and the `this`
/// parameter a method of that class takes in its place: through a pointer to
/// `const` for a parameter by value or by `const` reference, a pointer to
/// mutable for one by any other lvalue reference. `None` for anything else.
fn receiver(first: &syn::FnArg) -> Option<(TypePath, syn::FnArg)> {
    let syn::FnArg::Typed(pt) = first else {
        return None;
    };
    let Type::Path(typ) = pt.ty.as_ref() else {
        return None;
    };
    let last = typ.path.segments.last()?;
    let (class, mutable) = if last.ident == "__bindgen_marker_Reference" {
        let PathArguments::AngleBracketed(args) = &last.arguments else {
            return None;
        };
        let Some(GenericArgument::Type(Type::Ptr(ptr))) = args.args.first() else {
            return None;
        };
        let pointee = match ptr.elem.as_ref() {
            Type::Path(pointee) => unwrap_const(pointee).unwrap_or(&ptr.elem),
            other => other,
        };
        let Type::Path(class) = pointee else {
            return None;
        };
        (class.clone(), ptr_is_mut(&ptr.mutability))
    } else {
        (typ.clone(), false)
    };
    if class
        .path
        .segments
        .iter()
        .any(|segment| segment.ident.to_string().starts_with("__bindgen_marker"))
    {
        return None;
    }
    let this: syn::FnArg = if mutable {
        parse_quote! { this: *mut #class }
    } else {
        parse_quote! { this: *const #class }
    };
    Some((class, this))
}
