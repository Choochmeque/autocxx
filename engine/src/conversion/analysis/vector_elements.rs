// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Refuses what needs cxx's `CxxVector` support of a class which has none.
//!
//! cxx's C++ for `impl CxxVector<T> {}` moves elements into and out of the
//! vector and destroys them, so a class C++ cannot do that for goes without
//! it; see [`PublicConstructors::vector_element`]. A `cxx::UniquePtr` of such
//! a vector is then Rust which does not compile. A reference to one asks
//! nothing of the element and is left alone.

use crate::conversion::refusal::{Note, Quiet};
use indexmap::map::IndexMap as HashMap;
use syn::{GenericArgument, PathArguments, Type};

use crate::{
    conversion::{
        analysis::{
            destructibility::function_error_context,
            fun::{
                function_wrapper::TypeConversionPolicy, FnPrePhase3, PodAndConstructorAnalysis,
                PublicConstructors,
            },
        },
        api::{Api, TypeKind},
        apivec::ApiVec,
        convert_error::ConvertErrorWithContext,
        ConvertErrorFromCpp,
    },
    types::QualifiedName,
};

/// Refuses each function, and each Rust subclass override, which hands a
/// `std::vector` of a class without `CxxVector` support over in a
/// `cxx::UniquePtr`.
pub fn refuse_vectors_of_unsupported_elements(apis: ApiVec<FnPrePhase3>) -> ApiVec<FnPrePhase3> {
    let unsupported: HashMap<QualifiedName, &'static str> =
        apis.iter()
            .filter_map(|api| match api {
                Api::Struct {
                    name,
                    analysis: PodAndConstructorAnalysis { pod, constructors },
                    ..
                } => unsupported_reason(pod.kind, constructors)
                    .map(|reason| (name.name.clone(), reason)),
                _ => None,
            })
            .collect();
    if unsupported.is_empty() {
        return apis;
    }
    log::info!("Classes without CxxVector support, and why: {unsupported:?}");
    apis.into_iter()
        .map(|mut api| {
            let callback = match &api {
                Api::RustSubclassFn { details, .. } => vector_refusal(
                    details.cpp_impl.return_conversion.iter(),
                    details.cpp_impl.argument_conversion.iter(),
                    &unsupported,
                ),
                Api::SubclassTraitItem { details, .. } => vector_refusal(
                    details.ret_conversion.iter(),
                    details.param_conversions.iter(),
                    &unsupported,
                ),
                _ => None,
            };
            if let Some(err) = callback {
                return Api::IgnoredItem {
                    name: api.name_info().clone(),
                    err,
                    note: Note::Quiet(Quiet::SubclassMember),
                };
            }
            if let Api::Function { analysis, .. } = &mut api {
                if analysis.ignore_reason.is_ok() {
                    if let Some(err) = vector_refusal(
                        analysis.ret_conversion.iter(),
                        analysis.param_details.iter().map(|param| &param.conversion),
                        &unsupported,
                    ) {
                        let ctx = function_error_context(analysis);
                        analysis.ignore_reason = Err(ConvertErrorWithContext(err, Some(ctx)));
                    }
                }
            }
            api
        })
        .collect()
}

/// Why a class has no `CxxVector` support where nothing else stands
/// in for it, phrased to follow the class's name.
///
/// An abstract class gets `cxx`'s own support, which never moves or
/// constructs an element: one which reaches here is not nested in another
/// class, `mark_types_abstract` refusing those, so the bridge declares it as
/// a bare `type T;`.
fn unsupported_reason(kind: TypeKind, constructors: &PublicConstructors) -> Option<&'static str> {
    if kind == TypeKind::Abstract || constructors.vector_element(kind) {
        return None;
    }
    Some(
        if !constructors.destructor || constructors.undestroyable_member.is_some() {
            "has no destructor the generated C++ may call"
        } else if !constructors.move_constructible {
            "has no move constructor anyone may call, nor a T(const T&) which C++ would select in its place"
        } else {
            "is moved or destroyed by a [[deprecated]] member, which the generated C++ would warn about calling"
        },
    )
}

/// The refusal for a function returning one of `returned` and taking one of
/// `passed`, if one of them holds in a `cxx::UniquePtr` a `std::vector` of a
/// class `unsupported` names.
fn vector_refusal<'a>(
    mut returned: impl Iterator<Item = &'a TypeConversionPolicy>,
    mut passed: impl Iterator<Item = &'a TypeConversionPolicy>,
    unsupported: &HashMap<QualifiedName, &'static str>,
) -> Option<ConvertErrorFromCpp> {
    let found = |conversion: &TypeConversionPolicy| {
        [
            conversion.unconverted_rust_type(),
            conversion.converted_rust_type(),
        ]
        .iter()
        .find_map(|ty| owned_vector_element(ty, unsupported))
    };
    let ((element, reason), returned) = returned
        .find_map(found)
        .map(|found| (found, true))
        .or_else(|| passed.find_map(found).map(|found| (found, false)))?;
    Some(ConvertErrorFromCpp::VectorOfUnsupportedElement {
        element: element.to_cpp_name(),
        reason,
        returned,
    })
}

/// The element class of a `UniquePtr<CxxVector<T>>` anywhere in `ty` which
/// `unsupported` names, with why.
fn owned_vector_element(
    ty: &Type,
    unsupported: &HashMap<QualifiedName, &'static str>,
) -> Option<(QualifiedName, &'static str)> {
    match ty {
        Type::Path(path) => {
            let last = path.path.segments.last()?;
            if last.ident == "UniquePtr" {
                if let Some(Type::Path(vector)) = first_type_argument(&last.arguments) {
                    let vector_last = vector.path.segments.last()?;
                    if vector_last.ident == "CxxVector" {
                        if let Some(Type::Path(element)) =
                            first_type_argument(&vector_last.arguments)
                        {
                            let element = QualifiedName::from_type_path(element);
                            if let Some(reason) = unsupported.get(&element) {
                                return Some((element, *reason));
                            }
                        }
                    }
                }
            }
            path.path
                .segments
                .iter()
                .flat_map(|segment| match &segment.arguments {
                    PathArguments::AngleBracketed(args) => args.args.iter().collect(),
                    _ => Vec::new(),
                })
                .find_map(|arg| match arg {
                    GenericArgument::Type(ty) => owned_vector_element(ty, unsupported),
                    _ => None,
                })
        }
        Type::Reference(reference) => owned_vector_element(&reference.elem, unsupported),
        Type::Ptr(pointer) => owned_vector_element(&pointer.elem, unsupported),
        Type::Group(group) => owned_vector_element(&group.elem, unsupported),
        Type::Paren(paren) => owned_vector_element(&paren.elem, unsupported),
        _ => None,
    }
}

/// The first type among `arguments`.
fn first_type_argument(arguments: &PathArguments) -> Option<&Type> {
    match arguments {
        PathArguments::AngleBracketed(args) => args.args.iter().find_map(|arg| match arg {
            GenericArgument::Type(ty) => Some(ty),
            _ => None,
        }),
        _ => None,
    }
}
