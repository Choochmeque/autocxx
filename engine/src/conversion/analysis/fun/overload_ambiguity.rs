// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Refuses an overload whose generated C++ call cannot select it.
//!
//! A wrapper calls the function it wraps by name, so C++ overload resolution
//! picks the callee. Where a sibling differs only in taking a parameter by
//! value instead of by reference, both bind the argument as an identity
//! conversion and no tie-breaker applies ([over.ics.rank]), so the call is
//! ambiguous. A private or deleted sibling counts: access and deletion are
//! checked after resolution.

use indexmap::map::IndexMap as HashMap;
use indexmap::set::IndexSet as HashSet;
use quote::ToTokens;
use syn::Type;

use crate::{
    conversion::{
        analysis::{
            fun::{
                function_wrapper::{CppFunctionBody, TypeConversionPolicy, WholeCppConversion},
                ArgumentAnalysis, FnAnalysis, FnKind, FnPrePhase1, MethodKind, ReceiverMutability,
            },
            type_converter::TypeKind,
        },
        api::{Api, ApiName},
        apivec::ApiVec,
        convert_error::{ConvertErrorWithContext, ErrorContext},
        type_helpers::extract_pinned_mutable_reference_type,
        ConvertErrorFromCpp,
    },
    types::{make_ident, Namespace, QualifiedName},
};

/// How C++ declared a parameter, as far as telling two overloads apart goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ParamPassing {
    Value(String),
    Reference(String, ReferenceKind),
    /// Anything else, compared by its whole spelling.
    Other(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReferenceKind {
    Const,
    Mutable,
    RValue,
}

impl ParamPassing {
    pub(crate) fn new(kind: &TypeKind, ty: &Type) -> Self {
        let spell = |ty: &Type| ty.to_token_stream().to_string();
        let reference = |kind| {
            let referent = match ty {
                Type::Reference(r) => Some(&*r.elem),
                Type::Ptr(p) => Some(&*p.elem),
                Type::Path(p) => extract_pinned_mutable_reference_type(p),
                _ => None,
            };
            referent.map_or_else(
                || Self::Other(spell(ty)),
                |r| Self::Reference(spell(r), kind),
            )
        };
        match kind {
            TypeKind::Regular => Self::Value(spell(ty)),
            TypeKind::Reference => reference(ReferenceKind::Const),
            TypeKind::MutableReference => reference(ReferenceKind::Mutable),
            TypeKind::RValueReference => reference(ReferenceKind::RValue),
            TypeKind::Pointer | TypeKind::SubclassHolder(_) => Self::Other(spell(ty)),
        }
    }
}

/// The overload set a function belongs to, and the receiver it is called on.
#[derive(PartialEq, Eq, Hash)]
struct OverloadKey {
    namespace: Namespace,
    owner: Option<QualifiedName>,
    /// `None` for a constructor.
    name: Option<String>,
    receiver: Option<ReceiverMutability>,
}

struct Overload<'a> {
    key: OverloadKey,
    params: Vec<&'a ArgumentAnalysis>,
}

fn overload<'a>(name: &ApiName, analysis: &'a FnAnalysis) -> Option<Overload<'a>> {
    let cpp_name = || Some(name.cpp_name().to_string_for_cpp_generation().to_string());
    let (owner, cpp_name) = match &analysis.kind {
        FnKind::Function => (None, cpp_name()),
        FnKind::Method {
            impl_for,
            method_kind: MethodKind::Constructor { .. },
        } => (Some(impl_for.clone()), None),
        FnKind::Method { impl_for, .. } => (Some(impl_for.clone()), cpp_name()),
        FnKind::TraitMethod { .. } => return None,
    };
    let receiver = analysis
        .param_details
        .iter()
        .find_map(|p| p.self_type.as_ref().map(|(_, m)| *m));
    Some(Overload {
        key: OverloadKey {
            namespace: name.name.get_namespace().clone(),
            owner,
            name: cpp_name,
            receiver,
        },
        params: analysis
            .param_details
            .iter()
            .filter(|p| p.self_type.is_none())
            .collect(),
    })
}

/// Whether `analysis` is a wrapper which names its callee for C++ overload
/// resolution to find.
fn calls_by_name(analysis: &FnAnalysis) -> bool {
    matches!(
        analysis.cpp_wrapper.as_ref().map(|w| &w.payload),
        Some(
            CppFunctionBody::PlacementNew(..)
                | CppFunctionBody::FunctionCall(..)
                | CppFunctionBody::StaticMethodCall(..)
                | CppFunctionBody::BaseClassMethodCall { .. }
        )
    )
}

/// Whether a reference of `kind` binds the argument a wrapper passes for a
/// by-value parameter converted by `conversion`.
fn binds_by_value_argument(kind: ReferenceKind, conversion: &TypeConversionPolicy) -> bool {
    // Only an unconverted parameter is handed on as the wrapper's own lvalue;
    // every other conversion yields an rvalue.
    let is_rvalue = !matches!(
        conversion,
        TypeConversionPolicy::Whole {
            cpp: WholeCppConversion::None,
            ..
        }
    );
    match kind {
        ReferenceKind::Const => true,
        ReferenceKind::Mutable => !is_rvalue,
        ReferenceKind::RValue => is_rvalue,
    }
}

/// The parameter of `this` at which `other` is as good a match for the call
/// that `this`'s wrapper makes, if every other parameter is identical. Both
/// are of one overload set.
fn ambiguous_parameter(this: &Overload, other: &Overload) -> Option<String> {
    if this.params.len() != other.params.len() {
        return None;
    }
    let mut ambiguous_at = None;
    for (mine, theirs) in this.params.iter().zip(other.params.iter()) {
        let tie = match (&mine.passing, &theirs.passing) {
            (a, b) if a == b => continue,
            (ParamPassing::Value(a), ParamPassing::Reference(b, kind)) if a == b => {
                binds_by_value_argument(*kind, &mine.conversion)
            }
            (ParamPassing::Reference(a, _), ParamPassing::Value(b)) => a == b,
            _ => false,
        };
        if !tie {
            return None;
        }
        ambiguous_at.get_or_insert_with(|| mine.name.to_token_stream().to_string());
    }
    ambiguous_at
}

/// The refusal of `analysis`, which `ambiguous_parameter` cannot select.
fn refusal(analysis: &FnAnalysis, parameter: String) -> ConvertErrorWithContext {
    let rust_name = make_ident(&analysis.rust_name);
    match &analysis.kind {
        FnKind::Method {
            impl_for,
            method_kind: MethodKind::Constructor { .. },
        } => ConvertErrorWithContext(
            ConvertErrorFromCpp::AmbiguousConstructorOverload { parameter },
            Some(ErrorContext::new_for_method(
                impl_for.get_final_ident(),
                rust_name,
            )),
        ),
        FnKind::Method { impl_for, .. } => ConvertErrorWithContext(
            ConvertErrorFromCpp::AmbiguousOverloadCall { parameter },
            Some(ErrorContext::new_for_method(
                impl_for.get_final_ident(),
                rust_name,
            )),
        ),
        _ => ConvertErrorWithContext(
            ConvertErrorFromCpp::AmbiguousOverloadCall { parameter },
            Some(ErrorContext::new_for_item(rust_name)),
        ),
    }
}

/// Refuses each wrapper whose call by name C++ cannot resolve to the function
/// it wraps.
pub(crate) fn refuse_ambiguous_overloads(apis: ApiVec<FnPrePhase1>) -> ApiVec<FnPrePhase1> {
    // A function needing a type autocxx already gave up on is refused for that
    // later, which is the more specific reason.
    let ignored_types: HashSet<&QualifiedName> = apis
        .iter()
        .filter_map(|api| match api {
            Api::IgnoredItem { name, .. } => Some(&name.name),
            _ => None,
        })
        .collect();
    let overloads: Vec<Option<Overload>> = apis
        .iter()
        .map(|api| match api {
            Api::Function { name, analysis, .. } => overload(name, analysis),
            _ => None,
        })
        .collect();
    let mut sets: HashMap<&OverloadKey, Vec<usize>> = HashMap::new();
    for (index, overload) in overloads.iter().enumerate() {
        if let Some(overload) = overload {
            sets.entry(&overload.key).or_default().push(index);
        }
    }
    let refusals: Vec<Option<ConvertErrorWithContext>> = apis
        .iter()
        .zip(overloads.iter())
        .enumerate()
        .map(|(index, (api, this))| {
            let (Api::Function { analysis, .. }, Some(this)) = (api, this) else {
                return None;
            };
            if analysis.ignore_reason.is_err()
                || !calls_by_name(analysis)
                || analysis.deps.iter().any(|dep| ignored_types.contains(dep))
            {
                return None;
            }
            let parameter = sets[&this.key]
                .iter()
                .filter(|other| **other != index)
                .find_map(|other| ambiguous_parameter(this, overloads[*other].as_ref()?))?;
            Some(refusal(analysis, parameter))
        })
        .collect();
    apis.into_iter()
        .zip(refusals)
        .map(|(mut api, refusal)| {
            if let (Api::Function { analysis, .. }, Some(refusal)) = (&mut api, refusal) {
                analysis.ignore_reason = Err(refusal);
            }
            api
        })
        .collect()
}
