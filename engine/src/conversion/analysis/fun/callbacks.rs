// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The `callback!` directive: a function pointer parameter and the `void*`
//! C++ hands back to it, passed one Rust closure.

use crate::conversion::api::NestedCppNames;
use crate::conversion::cpp_name::ClangSpelling;
use autocxx_parser::{BorrowSource, CallbackMatch, CallbackRequest};
use syn::{punctuated::Punctuated, token::Comma, Type};

use crate::conversion::ConvertErrorFromCpp;
use crate::minisyn::FnArg;
use crate::types::QualifiedName;

use super::function_wrapper::{ContextGlue, TypeConversionPolicy};
use super::{
    declared_parameter_name, directive_name_for, find_named_parameter, is_c_void,
    parameter_type_description, rust_parameter_name, ArgumentAnalysis, CallbackReach, FnAnalyzer,
    FnKind, FuncToConvert, UnsafetyNeeded,
};

/// Which parameters a `callback!` directive pairs, by index into the
/// function's parameters, and where the callback receives the context.
struct CallbackPairing {
    callback: usize,
    context: usize,
    slot: usize,
    /// The destroy function a `scope = notified` directive names.
    destroy: Option<usize>,
}

/// Whether `ty` is a pointer straight to `c_void`, `const` or not: a C++
/// `void*` or `const void*`.
fn is_void_pointer(ty: &Type) -> bool {
    matches!(ty, Type::Ptr(ptr) if is_c_void(&ptr.elem))
}

fn param_type(param: &FnArg) -> Option<&Type> {
    match &param.0 {
        syn::FnArg::Typed(pt) => Some(&pt.ty),
        syn::FnArg::Receiver(_) => None,
    }
}

impl FnAnalyzer<'_> {
    /// What the `callback!` directives say of this function, asked for every
    /// name it answers to, as [`Self::borrow_source_named`] asks: a member
    /// imported from `declaring_base` under the base's spellings too.
    fn callback_request_named(
        &self,
        kind: &FnKind,
        diagnostic_name: &QualifiedName,
        members: &[String],
        declaring_base: Option<&QualifiedName>,
    ) -> CallbackMatch {
        let impl_for = match kind {
            FnKind::Function => None,
            FnKind::Method { impl_for, .. } => Some(impl_for),
            FnKind::TraitMethod { .. } => return CallbackMatch::None,
        };
        let Some(impl_for) = impl_for else {
            return self.config.callback_request(&diagnostic_name.to_cpp_name());
        };
        let mut found = CallbackMatch::None;
        let base_names = declaring_base.into_iter().flat_map(|base| {
            std::iter::once(base).chain(self.concrete_type_aliases.get(base).into_iter().flatten())
        });
        let spellings = std::iter::once(impl_for)
            .chain(base_names)
            .flat_map(|class| self.nested_cpp_names.spellings(class))
            .flat_map(|spelling| {
                members
                    .iter()
                    .map(move |member| NestedCppNames::member_spelling(&spelling, member))
            });
        for spelling in spellings {
            let answer = self.config.callback_request(&spelling);
            found = match (found, answer) {
                (conflict @ CallbackMatch::Conflict(..), _)
                | (_, conflict @ CallbackMatch::Conflict(..)) => conflict,
                (CallbackMatch::None, answer) => answer,
                (CallbackMatch::One(first, request), CallbackMatch::One(second, other)) => {
                    if request == other {
                        // Every directive which reached it through any
                        // spelling, each to be accounted for.
                        let mut both = first;
                        for index in second {
                            if !both.contains(&index) {
                                both.push(index);
                            }
                        }
                        CallbackMatch::One(both, request)
                    } else {
                        CallbackMatch::Conflict(first[0], second[0])
                    }
                }
                (found, CallbackMatch::None) => found,
            };
        }
        found
    }

    /// Pass the callback a `callback!` directive names, and its context, one
    /// closure: rewrite the two parameters' conversions in place. Returns the
    /// requests which named this function, for the directive to be held to
    /// after analysis, and why the directive could not be applied.
    ///
    /// Not asked of the `_fn` entry point, which takes every function
    /// pointer raw, nor of a function whose parameters did not all convert,
    /// which binds through neither.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_callback_directive(
        &self,
        fun: &FuncToConvert,
        kind: &FnKind,
        diagnostic_name: &QualifiedName,
        members: &[String],
        declaring_base: Option<&QualifiedName>,
        params_converted: bool,
        params: &Punctuated<FnArg, Comma>,
        param_details: &mut [ArgumentAnalysis],
    ) -> (Vec<CallbackReach>, Result<(), ConvertErrorFromCpp>) {
        if fun
            .function_type_params
            .iter()
            .flatten()
            .any(|param| param.function_value)
        {
            return (Vec::new(), Ok(()));
        }
        let function = directive_name_for(kind, diagnostic_name);
        let declared = declaring_base.map_or_else(
            || function.clone(),
            |base| {
                base.as_cpp_name()
                    .member(diagnostic_name.get_final_item())
                    .written()
            },
        );
        let reach = |request: usize| CallbackReach {
            request,
            function: function.clone(),
            declared: declared.clone(),
        };
        match self.callback_request_named(kind, diagnostic_name, members, declaring_base) {
            CallbackMatch::None => (Vec::new(), Ok(())),
            CallbackMatch::Conflict(first, second) => {
                let requests = self.config.callback_requests();
                (
                    vec![reach(first), reach(second)],
                    Err(ConvertErrorFromCpp::ConflictingCallbacks {
                        function,
                        first: requests.function(first).to_string(),
                        second: requests.function(second).to_string(),
                    }),
                )
            }
            CallbackMatch::One(indices, _) if !params_converted => {
                (indices.into_iter().map(reach).collect(), Ok(()))
            }
            CallbackMatch::One(indices, request) => {
                let applied = pair_callback(
                    &request,
                    &function,
                    &fun.facts.cpp_param_names,
                    params,
                    param_details,
                )
                .map(|pairing| apply_pairing(&request, &pairing, params, param_details));
                (indices.into_iter().map(reach).collect(), applied)
            }
        }
    }
}

/// The parameters C++ declared, by index: not the receiver.
fn declared(param_details: &[ArgumentAnalysis]) -> impl Iterator<Item = usize> + Clone + '_ {
    param_details
        .iter()
        .enumerate()
        .filter(|(_, pd)| pd.is_declared())
        .map(|(index, _)| index)
}

/// The callback's parameters which are a `void*` or `const void*`.
fn context_slots(pd: &ArgumentAnalysis) -> Vec<usize> {
    pd.conversion
        .stateless_closure_glue()
        .map(|glue| {
            glue.params
                .iter()
                .enumerate()
                .filter(|(_, ty)| is_void_pointer(&ty.0))
                .map(|(index, _)| index)
                .collect()
        })
        .unwrap_or_default()
}

fn find_parameter(
    parameter: &BorrowSource,
    function: &str,
    cpp_names: &[Option<String>],
    param_details: &[ArgumentAnalysis],
) -> Result<usize, ConvertErrorFromCpp> {
    let found = match parameter {
        BorrowSource::Named(name) => {
            find_named_parameter(name, cpp_names, param_details, declared(param_details))
        }
        BorrowSource::Position(position) => declared(param_details).nth(*position),
        BorrowSource::Receiver => None,
    };
    found.ok_or_else(|| ConvertErrorFromCpp::CallbackParameterNotFound {
        function: function.to_string(),
        parameter: parameter.to_string(),
    })
}

fn pair_callback(
    request: &CallbackRequest,
    function: &str,
    cpp_names: &[Option<String>],
    params: &Punctuated<FnArg, Comma>,
    param_details: &[ArgumentAnalysis],
) -> Result<CallbackPairing, ConvertErrorFromCpp> {
    let params: Vec<&FnArg> = params.iter().collect();
    let destroy = request
        .destroy
        .as_ref()
        .map(|destroy| find_destroy(destroy, function, cpp_names, &params, param_details))
        .transpose()?;
    // The destroy function is no callback, and takes the context too.
    let candidates = || declared(param_details).filter(move |index| Some(*index) != destroy);
    // The bridge carries a function pointer as a `void*` too.
    let is_context = |index: usize| {
        param_type(params[index]).is_some_and(is_void_pointer)
            && !param_details[index].conversion.is_function_pointer()
    };
    let (callback, context) =
        if let (Some(callback), Some(context)) = (&request.callback, &request.context) {
            let callback_index = find_parameter(callback, function, cpp_names, param_details)?;
            if param_details[callback_index]
                .conversion
                .stateless_closure_glue()
                .is_none()
            {
                return Err(ConvertErrorFromCpp::CallbackNotAFunctionPointer {
                    function: function.to_string(),
                    parameter: callback.to_string(),
                    rust_type: parameter_type_description(params[callback_index]),
                });
            }
            let context_index = find_parameter(context, function, cpp_names, param_details)?;
            if !is_context(context_index) {
                return Err(ConvertErrorFromCpp::CallbackTypedContext {
                    function: function.to_string(),
                    parameter: context.to_string(),
                    rust_type: parameter_type_description(params[context_index]),
                });
            }
            (callback_index, context_index)
        } else {
            let short_form = |reason: String| ConvertErrorFromCpp::CallbackShortForm {
                function: function.to_string(),
                reason,
            };
            let callbacks: Vec<usize> = candidates()
                .filter(|index| !context_slots(&param_details[*index]).is_empty())
                .collect();
            let contexts: Vec<usize> = candidates().filter(|i| is_context(*i)).collect();
            let [callback] = callbacks[..] else {
                return Err(short_form(format!(
                    "this one has {} function pointer parameters taking a void*",
                    callbacks.len()
                )));
            };
            if context_slots(&param_details[callback]).len() != 1 {
                return Err(short_form(
                    "its function pointer parameter takes several".to_string(),
                ));
            }
            let [context] = contexts[..] else {
                return Err(short_form(format!(
                    "this one has {} void* parameters",
                    contexts.len()
                )));
            };
            (callback, context)
        };
    let slots = context_slots(&param_details[callback]);
    let slot = match request.context_arg {
        Some(slot) if slots.contains(&slot) => slot,
        Some(slot) => {
            return Err(ConvertErrorFromCpp::CallbackContextSlot {
                function: function.to_string(),
                reason: format!(
                    "context_arg = {slot} names no void* parameter of the callback, counting its \
                     parameters from zero"
                ),
            })
        }
        None => match slots[..] {
            [slot] => slot,
            [] => {
                return Err(ConvertErrorFromCpp::CallbackContextSlot {
                    function: function.to_string(),
                    reason: "the callback takes no void* for it to arrive in".to_string(),
                })
            }
            _ => {
                return Err(ConvertErrorFromCpp::CallbackContextSlot {
                    function: function.to_string(),
                    reason: "the callback takes several void* parameters; say which one is the \
                             context with context_arg = n, counting the callback's parameters \
                             from zero"
                        .to_string(),
                })
            }
        },
    };
    if let Some(other) = candidates()
        .find(|index| *index != callback && !context_slots(&param_details[*index]).is_empty())
    {
        return Err(ConvertErrorFromCpp::CallbackSharedContext {
            function: function.to_string(),
            other: declared_parameter_name(cpp_names, other)
                .map(str::to_string)
                .or_else(|| rust_parameter_name(&param_details[other]))
                .unwrap_or_else(|| {
                    let position = declared(param_details).position(|i| i == other);
                    format!("#{}", position.unwrap_or(other))
                }),
        });
    }
    if destroy == Some(callback) {
        return Err(ConvertErrorFromCpp::CallbackDestroyShape {
            function: function.to_string(),
            parameter: request
                .destroy
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default(),
            reason: "it is the callback itself".to_string(),
        });
    }
    Ok(CallbackPairing {
        callback,
        context,
        slot,
        destroy,
    })
}

/// The destroy function's parameter, which has to be a function pointer
/// taking one `void*` or `const void*` and returning nothing: C++ hands it
/// the context and nothing else.
fn find_destroy(
    destroy: &BorrowSource,
    function: &str,
    cpp_names: &[Option<String>],
    params: &[&FnArg],
    param_details: &[ArgumentAnalysis],
) -> Result<usize, ConvertErrorFromCpp> {
    let index = find_parameter(destroy, function, cpp_names, param_details)?;
    let shape = |reason: &str| ConvertErrorFromCpp::CallbackDestroyShape {
        function: function.to_string(),
        parameter: destroy.to_string(),
        reason: reason.to_string(),
    };
    let Some(glue) = param_details[index].conversion.stateless_closure_glue() else {
        return Err(shape(&format!(
            "autocxx passes it as {}, not as a function pointer",
            parameter_type_description(params[index])
        )));
    };
    match (&glue.params[..], &glue.ret) {
        ([context], None) if is_void_pointer(&context.0) => Ok(index),
        _ => Err(shape(
            "it has to take the context, a void* or const void*, alone and return nothing",
        )),
    }
}

fn apply_pairing(
    request: &CallbackRequest,
    pairing: &CallbackPairing,
    params: &Punctuated<FnArg, Comma>,
    param_details: &mut [ArgumentAnalysis],
) {
    let glue = param_details[pairing.callback]
        .conversion
        .stateless_closure_glue()
        .expect("the callback was checked to be passed a closure")
        .clone();
    let cpp = param_details[pairing.callback]
        .conversion
        .function_pointer_cpp()
        .expect("a function pointer parameter is cast to its exact type")
        .to_string();
    let destroy_param = pairing.destroy.map(|destroy| {
        param_details[destroy]
            .conversion
            .stateless_closure_glue()
            .expect("the destroy function was checked to be passed a closure")
            .params[0]
            .clone()
    });
    let callback = &mut param_details[pairing.callback];
    let glue = ContextGlue {
        glue,
        slot: pairing.slot,
        scope: request.scope,
        destroy: destroy_param,
    };
    // A value the closure returns is treated as an argument would be: a raw
    // pointer makes the call `unsafe`.
    callback.requires_unsafe = if glue.returns_pointer() {
        UnsafetyNeeded::Always
    } else {
        UnsafetyNeeded::JustBridge
    };
    callback.conversion = TypeConversionPolicy::context_closure(
        callback.conversion.cxxbridge_type(),
        glue,
        ClangSpelling::new(cpp),
    );
    let carrier = param_type(params.iter().nth(pairing.context).expect("in range"))
        .expect("a declared parameter")
        .clone();
    let context = &mut param_details[pairing.context];
    context.conversion = TypeConversionPolicy::callback_context(carrier);
    // Only the bridge declaration takes the pointer; the caller passes none.
    context.requires_unsafe = UnsafetyNeeded::JustBridge;
    if let Some(destroy) = pairing.destroy {
        let destroy = &mut param_details[destroy];
        let cpp = destroy
            .conversion
            .function_pointer_cpp()
            .expect("a function pointer parameter is cast to its exact type")
            .to_string();
        destroy.conversion = TypeConversionPolicy::callback_destroy(
            destroy.conversion.cxxbridge_type(),
            ClangSpelling::new(cpp),
        );
        destroy.requires_unsafe = UnsafetyNeeded::JustBridge;
    }
}
