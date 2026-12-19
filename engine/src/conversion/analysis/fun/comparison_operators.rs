// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Comparison operators C++ declares outside a class, which autocxx binds as
//! methods of the class their first parameter is.

use indexmap::map::IndexMap as HashMap;
use indexmap::set::IndexSet as HashSet;
use syn::{parse_quote, GenericArgument, PathArguments, Type, TypePath};

use crate::conversion::analysis::pod::PodPhase;
use crate::conversion::api::{Api, ApiName, Provenance};
use crate::conversion::apivec::ApiVec;
use crate::conversion::convert_error::{ConvertErrorWithContext, ErrorContext};
use crate::conversion::generated_names;
use crate::conversion::name_index::{Entry, Kind, NameIndex, Phase, Scope};
use crate::conversion::type_helpers::{ptr_is_mut, unwrap_const};
use crate::conversion::ConvertErrorFromCpp;
use crate::cpp_operators::CppOperator;
use crate::known_types::known_types;
use crate::minisyn::FnArg;
use crate::parse_callbacks::ParseCallbackResults;
use crate::types::{make_ident, QualifiedName};
use crate::vendored_bindgen::callbacks::Visibility as CppVisibility;

use super::function_wrapper::{
    CppFunctionBody, CppFunctionKind, NonMemberComparisonCall, NonMemberComparisonRefusal,
};
use super::implicit_constructors::{ItemsFound, SpecialMemberFound};
use super::overloaded_operators;
use super::signature_check::receiver_class;
use super::{FnKind, FnPrePhase1};

/// Make each non-member comparison operator bindgen generated a method of the
/// class its first parameter is, where the APIs hold that class; drop the
/// others, which nothing binds.
///
/// The method calls the operator through a pointer of its own type where a
/// qualified name finds it, which selects exactly that declaration. A hidden
/// friend has no such name: it is called as C++ code compares, `lhs == rhs`,
/// only where that expression is certain to call it - the class declaring it
/// is the first operand's, which converts to nothing, and nothing else of its
/// comparison may be found instead - and withheld otherwise. So is one whose
/// first operand is not an lvalue reference, which a receiver cannot stand
/// for, and a `consteval` one, which no call at run time may name. A first
/// operand of the class by value is copied from the receiver. The method
/// is autocxx's own, no member of the class, so a deriving class inherits
/// nothing from it.
pub(super) fn attach_non_member_comparison_operators(
    apis: ApiVec<PodPhase>,
    parse_callback_results: &ParseCallbackResults,
    names: &mut NameIndex,
) -> ApiVec<PodPhase> {
    let classes: HashSet<QualifiedName> = apis
        .iter()
        .filter_map(|api| match api {
            Api::Struct { name, .. } => Some(name.name.clone()),
            _ => None,
        })
        .collect();
    let enums: HashSet<QualifiedName> = apis
        .iter()
        .filter_map(|api| match api {
            Api::Enum { name, .. } => Some(name.name.clone()),
            _ => None,
        })
        .collect();
    names.forget_items();
    names.note_items(apis.iter(), Phase::Functions);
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
            .facts
            .operator()
            .filter(|_| receiver_class(&fun).is_none())
        else {
            if let Some(CppOperator::Overloaded(operator)) = fun.facts.operator() {
                overloaded_operators::prepare_member(
                    &mut fun,
                    operator,
                    &name,
                    parse_callback_results,
                );
            }
            results.push(Api::Function {
                name,
                fun,
                analysis,
            });
            continue;
        };
        let operator = match operator {
            CppOperator::Comparison(operator) => operator,
            CppOperator::Overloaded(operator) => {
                let lookup = parse_callback_results
                    .overloaded_operator_function(&name.name)
                    .map(overloaded_operators::OperatorLookup::from);
                let (name, fun) = overloaded_operators::attach(
                    name, fun, operator, &classes, &enums, names, lookup,
                );
                results.push(Api::Function {
                    name,
                    fun,
                    analysis,
                });
                continue;
            }
        };
        let Some(first) = fun.inputs.first().and_then(|first| receiver(&first.0)) else {
            continue;
        };
        let class_name = QualifiedName::from_type_path(&first.class);
        if !classes.contains(&class_name) {
            continue;
        }
        let lookup = parse_callback_results.comparison_function(&name.name);
        let converts = !parse_callback_results
            .conversion_functions(&class_name)
            .is_empty();
        // A class by value is copied from the receiver, as an argument is;
        // `withhold_uncopyable_operands` withholds one which cannot be.
        let call = match (first.category, lookup) {
            (_, Some(lookup)) if lookup.is_consteval => {
                NonMemberComparisonCall::Withheld(NonMemberComparisonRefusal::Consteval)
            }
            (OperandCategory::RvalueReference, _) => NonMemberComparisonCall::Withheld(
                NonMemberComparisonRefusal::FirstOperandRValueReference,
            ),
            (_, Some(lookup)) if lookup.nameable => NonMemberComparisonCall::Named {
                ns: name.name.get_namespace().clone(),
                class: class_name.clone(),
                signature: None,
            },
            (_, Some(lookup)) if !lookup.declared_in_operand_class => {
                NonMemberComparisonCall::Withheld(NonMemberComparisonRefusal::FriendOfAnotherClass)
            }
            (_, Some(_)) if converts => {
                NonMemberComparisonCall::Withheld(NonMemberComparisonRefusal::FirstOperandConverts)
            }
            (_, Some(lookup)) if !lookup.contested => NonMemberComparisonCall::Infix,
            (_, _) => NonMemberComparisonCall::Withheld(NonMemberComparisonRefusal::Contested),
        };
        let stem =
            generated_names::member_item(class_name.get_final_item(), &fun.ident.to_string());
        let ident = names.allocate(
            &Scope::Items(class_name.get_namespace().clone()),
            &stem,
            Entry::generated(Kind::Method, Phase::Functions),
        );
        let rest = fun.inputs.iter().skip(1).cloned();
        fun.inputs = std::iter::once(FnArg::from(first.this))
            .chain(rest)
            .collect();
        fun.provenance = Provenance::SynthesizedOther;
        fun.self_ty = Some(class_name.clone());
        fun.synthesized_this_type = Some(class_name.clone());
        fun.synthetic_cpp = Some((
            CppFunctionBody::NonMemberComparison {
                operator,
                call,
                receiver_by_value: first.category == OperandCategory::ByValue,
            },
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

/// Withhold each comparison operator taking a class by value, as the operand
/// its receiver stands for or as another, which its binding takes by
/// reference for C++ to copy, where the class has no public `T(const T&)` to
/// copy it with, or is one of `instantiations`, the concrete template
/// instantiations, whose copy constructor is unknown.
pub(super) fn withhold_uncopyable_operands(
    apis: ApiVec<FnPrePhase1>,
    all_items_found: &HashMap<QualifiedName, ItemsFound>,
    instantiations: &HashSet<QualifiedName>,
) -> ApiVec<FnPrePhase1> {
    apis.into_iter()
        .map(|mut api| {
            if let Api::Function { fun, analysis, .. } = &mut api {
                if analysis.ignore_reason.is_err()
                    || fun
                        .facts
                        .operator()
                        .and_then(CppOperator::comparison)
                        .is_none()
                {
                    return api;
                }
                let refusal = super::copied_comparison_operands(fun, analysis)
                    .find_map(|class| copy_refusal(class, all_items_found, instantiations));
                if let Some(err) = refusal {
                    let rust_name = make_ident(&analysis.rust_name);
                    let ctx = match &analysis.kind {
                        FnKind::Method { impl_for, .. } => {
                            ErrorContext::new_for_method(impl_for.get_final_ident(), rust_name)
                        }
                        _ => ErrorContext::new_for_item(rust_name),
                    };
                    analysis.ignore_reason = Err(ConvertErrorWithContext(err, Some(ctx)));
                }
            }
            api
        })
        .collect()
}

/// Why a comparison operator cannot copy an operand of `class`, if it cannot.
fn copy_refusal(
    class: &QualifiedName,
    all_items_found: &HashMap<QualifiedName, ItemsFound>,
    instantiations: &HashSet<QualifiedName>,
) -> Option<ConvertErrorFromCpp> {
    let spelling = class.to_cpp_name_for_diagnostics();
    if instantiations.contains(class) {
        return Some(ConvertErrorFromCpp::ComparisonOperandCopyUnknown(spelling));
    }
    let copyable = all_items_found.get(class).map_or_else(
        || known_types().is_known_type(class) && !known_types().lacks_copy_constructor(class),
        |found| {
            matches!(
                found.const_copy_constructor,
                SpecialMemberFound::Implicit | SpecialMemberFound::Explicit(CppVisibility::Public)
            )
        },
    );
    (!copyable).then_some(ConvertErrorFromCpp::ComparisonOperandNotCopyable(spelling))
}

/// How an operator's operand takes its class.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum OperandCategory {
    LvalueReference,
    RvalueReference,
    ByValue,
}

/// An operator's operand, as the receiver of a method.
pub(super) struct FirstOperand {
    pub(super) class: TypePath,
    pub(super) category: OperandCategory,
    /// The `this` parameter a method of the class takes in its place.
    pub(super) this: syn::FnArg,
}

/// The class a comparison operator's first parameter is, by value or by
/// reference, with the `this` a method of that class takes in its place:
/// through a pointer to `const` for a parameter by `const` reference or by
/// value, a pointer to mutable for any other reference. `None` for anything
/// else.
pub(super) fn receiver(first: &syn::FnArg) -> Option<FirstOperand> {
    let syn::FnArg::Typed(pt) = first else {
        return None;
    };
    let Type::Path(typ) = pt.ty.as_ref() else {
        return None;
    };
    let last = typ.path.segments.last()?;
    let (class, mutable, category) = if last.ident == "__bindgen_marker_Reference"
        || last.ident == "__bindgen_marker_RValueReference"
    {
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
        let category = if last.ident == "__bindgen_marker_Reference" {
            OperandCategory::LvalueReference
        } else {
            OperandCategory::RvalueReference
        };
        (class.clone(), ptr_is_mut(&ptr.mutability), category)
    } else {
        (typ.clone(), false, OperandCategory::ByValue)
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
    Some(FirstOperand {
        class,
        category,
        this,
    })
}
