// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Overloaded operators other than comparisons which autocxx binds as
//! methods: a non-member's of the class one of its operands is, and a postfix
//! member's without the `int` no caller passes.

use indexmap::map::IndexMap as HashMap;
use indexmap::set::IndexSet as HashSet;
use syn::TypePath;

use crate::conversion::api::{Api, ApiName, FuncToConvert, Provenance};
use crate::conversion::apivec::ApiVec;
use crate::conversion::convert_error::{ConvertErrorWithContext, ErrorContext};
use crate::conversion::generated_names;
use crate::conversion::ConvertErrorFromCpp;
use crate::cpp_operators::{
    is_postfix, reflected_operator_rust_name, refused_operator, stream_operator_rust_name,
    OperatorWithheld,
};
use crate::minisyn::FnArg;
use crate::parse_callbacks::ParseCallbackResults;
use crate::types::{make_ident, QualifiedName};
use crate::vendored_bindgen::callbacks::{OverloadedOperator, OverloadedOperatorFunction};

use super::comparison_operators::{receiver, FirstOperand, OperandCategory};
use super::function_wrapper::{CppFunctionBody, CppFunctionKind, OperatorCall, OperatorReceiver};
use super::implicit_constructors::{ItemsFound, SpecialMemberFound};
use super::{FnKind, FnPrePhase1};
use crate::vendored_bindgen::callbacks::Visibility as CppVisibility;

/// Make a postfix member a method which takes no `int`: its last parameter,
/// which C++ uses only to tell it from the prefix form, is passed as `0` by a
/// call of the member by name. A pointer to it would have that parameter in its
/// type, so it is not called through one. Any other member is called as every
/// member is.
pub(super) fn prepare_member(
    fun: &mut FuncToConvert,
    operator: OverloadedOperator,
    name: &ApiName,
    parse_callback_results: &ParseCallbackResults,
) {
    if !is_postfix(operator) || fun.inputs.len() != 2 {
        return;
    }
    fun.inputs.pop();
    let lookup = parse_callback_results.overloaded_operator_function(&name.name);
    let call = match lookup {
        Some(lookup) if lookup.is_consteval => OperatorCall::Withheld(OperatorWithheld::Consteval),
        Some(lookup) if !lookup.contested => OperatorCall::Member { base: None },
        _ => OperatorCall::Withheld(OperatorWithheld::Contested),
    };
    fun.synthetic_cpp = Some((
        CppFunctionBody::OperatorCall {
            operator,
            call,
            receiver: OperatorReceiver::First,
            receiver_by_value: false,
        },
        CppFunctionKind::Method,
    ));
}

/// What bindgen reported of a non-member operator, which decides how its
/// method calls it.
#[derive(Debug, Clone, Copy)]
pub(super) struct OperatorLookup {
    /// A qualified name finds the declaration bindgen generated.
    pub(super) nameable: bool,
    /// Another declaration of the operator takes operands of the same types.
    pub(super) contested: bool,
    /// A class one of its operands is declares it.
    pub(super) declared_in_operand_class: bool,
    pub(super) is_consteval: bool,
    /// A hidden friend of a class template instantiation.
    pub(super) friend_of_instantiation: bool,
}

impl From<OverloadedOperatorFunction> for OperatorLookup {
    fn from(function: OverloadedOperatorFunction) -> Self {
        Self {
            nameable: function.nameable,
            contested: function.contested,
            declared_in_operand_class: function.declared_in_operand_class,
            is_consteval: function.is_consteval,
            friend_of_instantiation: false,
        }
    }
}

/// Make a non-member overloaded operator a method of the class one of its
/// operands is, where the APIs hold that class.
///
/// The class is the first operand's, `lhs.operator_add(rhs)`. Where the first
/// operand is no class autocxx binds, it is the second's, and the method is
/// named for the reflected operator, `rhs.operator_radd(lhs)`. Where the first
/// is a standard stream, a `<<` or `>>` is the second's `write_to` or
/// `read_from`, the stream its argument.
///
/// The method calls the operator through a pointer of its own type where a
/// qualified name finds it, and as the operator expression where only
/// argument-dependent lookup does: a hidden friend, which is withheld unless a
/// class one of its operands is declares it and no other declaration of the
/// operator takes operands of the same types. An operator of a kind autocxx
/// binds no method for is attached all the same, so that its note stands on
/// the class.
///
/// An operator over enumerations and no class is withheld, its note standing
/// on the enumeration the same rule picks. One over neither stays a free
/// function whose note says so.
pub(super) fn attach(
    name: ApiName,
    mut fun: Box<FuncToConvert>,
    operator: OverloadedOperator,
    classes: &HashSet<QualifiedName>,
    enums: &HashSet<QualifiedName>,
    taken: &mut HashSet<QualifiedName>,
    lookup: Option<OperatorLookup>,
) -> (ApiName, Box<FuncToConvert>) {
    // A literal operator takes no class, and stays a free function whose note
    // says why it is not bound.
    if operator == OverloadedOperator::Literal {
        return (name, fun);
    }
    let (host, receiver_position, call) =
        if let Some((host, receiver_position)) = host(&fun, operator, classes) {
            let class_name = QualifiedName::from_type_path(&host.class);
            let call = call(
                operator,
                receiver_position,
                &host,
                lookup,
                &name,
                &class_name,
            );
            (host, receiver_position, call)
        } else if let Some((host, receiver_position)) = host(&fun, operator, enums) {
            let reason = refused_operator(operator).map_or(
                OperatorWithheld::EnumerationOperands,
                OperatorWithheld::Refused,
            );
            (host, receiver_position, OperatorCall::Withheld(reason))
        } else {
            fun.synthetic_cpp = Some((
                CppFunctionBody::OperatorCall {
                    operator,
                    call: OperatorCall::Withheld(OperatorWithheld::NoBoundOperand),
                    receiver: OperatorReceiver::First,
                    receiver_by_value: false,
                },
                CppFunctionKind::Function,
            ));
            return (name, fun);
        };
    let class_name = QualifiedName::from_type_path(&host.class);
    let stem = generated_names::member_item(class_name.get_final_item(), &fun.ident.to_string());
    let mut ident = stem.clone();
    let mut suffix = 1;
    while !taken.insert(QualifiedName::new(
        class_name.get_namespace(),
        make_ident(&ident),
    )) {
        ident = generated_names::numbered(&stem, suffix);
        suffix += 1;
    }
    let mut inputs = fun.inputs.iter().cloned();
    let this = FnArg::from(host.this);
    fun.inputs = match receiver_position {
        OperatorReceiver::First => {
            inputs.next();
            let rest: Vec<FnArg> = inputs.collect();
            // A postfix operator's `int`, which no caller passes.
            let kept = rest.len() - usize::from(is_postfix(operator) && !rest.is_empty());
            std::iter::once(this)
                .chain(rest.into_iter().take(kept))
                .collect()
        }
        OperatorReceiver::Second | OperatorReceiver::Streamed => {
            // The names C++ gave the operands, in the order they now take.
            if fun.cpp_param_names.len() == 2 {
                fun.cpp_param_names.swap(0, 1);
            }
            std::iter::once(this).chain(inputs.take(1)).collect()
        }
    };
    fun.provenance = Provenance::SynthesizedOther;
    fun.self_ty = Some(class_name.clone());
    fun.synthesized_this_type = Some(class_name.clone());
    fun.synthetic_cpp = Some((
        CppFunctionBody::OperatorCall {
            operator,
            call,
            receiver: receiver_position,
            receiver_by_value: host.category == OperandCategory::ByValue,
        },
        CppFunctionKind::Method,
    ));
    (
        ApiName::new_with_cpp_name(
            class_name.get_namespace(),
            make_ident(ident),
            name.cpp_name_if_present().cloned(),
        ),
        fun,
    )
}

/// The operand whose type, among `types`, a non-member operator becomes a
/// method of, and which operand that is.
fn host(
    fun: &FuncToConvert,
    operator: OverloadedOperator,
    types: &HashSet<QualifiedName>,
) -> Option<(FirstOperand, OperatorReceiver)> {
    let operand = |index: usize| fun.inputs.get(index).and_then(|input| receiver(&input.0));
    let bound =
        |operand: &FirstOperand| types.contains(&QualifiedName::from_type_path(&operand.class));
    let first = operand(0);
    if stream_operator_rust_name(operator).is_some()
        && first
            .as_ref()
            .is_some_and(|first| is_standard_stream(&first.class))
    {
        return operand(1)
            .filter(bound)
            .map(|second| (second, OperatorReceiver::Streamed));
    }
    if let Some(first) = first.filter(bound) {
        return Some((first, OperatorReceiver::First));
    }
    // A unary operator, and a postfix one, has no second operand of a class.
    if is_postfix(operator) {
        return None;
    }
    operand(1)
        .filter(bound)
        .map(|second| (second, OperatorReceiver::Second))
}

/// How the method calls the operator, or why it is withheld.
fn call(
    operator: OverloadedOperator,
    receiver_position: OperatorReceiver,
    host: &FirstOperand,
    lookup: Option<OperatorLookup>,
    name: &ApiName,
    class_name: &QualifiedName,
) -> OperatorCall {
    if let Some(refusal) = refused_operator(operator) {
        return OperatorCall::Withheld(OperatorWithheld::Refused(refusal));
    }
    if receiver_position == OperatorReceiver::Second
        && reflected_operator_rust_name(operator).is_none()
    {
        return OperatorCall::Withheld(OperatorWithheld::NoReflectedForm);
    }
    let Some(lookup) = lookup else {
        return OperatorCall::Withheld(OperatorWithheld::Contested);
    };
    if lookup.is_consteval {
        return OperatorCall::Withheld(OperatorWithheld::Consteval);
    }
    if host.category == OperandCategory::RvalueReference {
        return OperatorCall::Withheld(OperatorWithheld::ReceiverByRvalueReference);
    }
    if lookup.friend_of_instantiation {
        return OperatorCall::NonMember;
    }
    let ns = name.name.get_namespace().clone();
    match lookup {
        // Its pointer's type would name the `int` the binding does not take.
        _ if is_postfix(operator) && lookup.contested => {
            OperatorCall::Withheld(OperatorWithheld::Contested)
        }
        _ if is_postfix(operator) && lookup.nameable => OperatorCall::Qualified(ns),
        _ if lookup.nameable => OperatorCall::Named {
            ns,
            class: class_name.clone(),
            signature: None,
        },
        _ if !lookup.declared_in_operand_class => {
            OperatorCall::Withheld(OperatorWithheld::FriendOfAnotherClass)
        }
        _ if lookup.contested => OperatorCall::Withheld(OperatorWithheld::Contested),
        _ => OperatorCall::Infix,
    }
}

/// Whether a class is one of the standard streams a `<<` writes a value to or
/// a `>>` reads one from: `std::basic_ostream`, `std::basic_istream` and
/// `std::basic_iostream`, under any of their names.
fn is_standard_stream(class: &TypePath) -> bool {
    let segments: Vec<String> = class
        .path
        .segments
        .iter()
        .map(|segment| segment.ident.to_string())
        .collect();
    segments.iter().any(|segment| segment == "std")
        && segments.last().is_some_and(|last| {
            matches!(
                last.as_str(),
                "ostream"
                    | "istream"
                    | "iostream"
                    | "basic_ostream"
                    | "basic_istream"
                    | "basic_iostream"
                    | "wostream"
                    | "wistream"
                    | "wiostream"
            )
        })
}

/// Withhold each operator whose operand is a class taken by value and is the
/// receiver, where the class has no public `T(const T&)` to copy the receiver
/// into it with, or is one of `instantiations`, whose copy constructor is
/// unknown.
pub(super) fn withhold_uncopyable_receivers(
    apis: ApiVec<FnPrePhase1>,
    all_items_found: &HashMap<QualifiedName, ItemsFound>,
    instantiations: &HashSet<QualifiedName>,
) -> ApiVec<FnPrePhase1> {
    apis.into_iter()
        .map(|mut api| {
            if let Api::Function { fun, analysis, .. } = &mut api {
                let by_value = analysis.ignore_reason.is_ok()
                    && analysis.cpp_wrapper.as_ref().is_some_and(|wrapper| {
                        matches!(
                            wrapper.payload,
                            CppFunctionBody::OperatorCall {
                                receiver_by_value: true,
                                ..
                            }
                        )
                    });
                // Every such body is an operator's.
                if let (true, FnKind::Method { impl_for, .. }, Some(operator)) =
                    (by_value, &analysis.kind, fun.operator)
                {
                    let reason = if instantiations.contains(impl_for) {
                        Some(OperatorWithheld::ReceiverCopyUnknown)
                    } else {
                        let copyable = all_items_found.get(impl_for).is_some_and(|found| {
                            matches!(
                                found.const_copy_constructor,
                                SpecialMemberFound::Implicit
                                    | SpecialMemberFound::Explicit(CppVisibility::Public)
                            )
                        });
                        (!copyable).then_some(OperatorWithheld::ReceiverNotCopyable)
                    };
                    if let Some(reason) = reason {
                        analysis.ignore_reason = Err(ConvertErrorWithContext(
                            ConvertErrorFromCpp::OperatorWithheld {
                                operator: operator.cpp_name().to_string(),
                                reason,
                            },
                            Some(ErrorContext::new_for_method(
                                impl_for.get_final_ident(),
                                make_ident(&analysis.rust_name),
                            )),
                        ));
                    }
                }
            }
            api
        })
        .collect()
}
