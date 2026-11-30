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
//! value instead of by reference, and both bind the argument passed, both bind
//! it as an identity conversion and no tie-breaker applies ([over.ics.rank]),
//! so the call is ambiguous. A private or deleted sibling counts: access and
//! deletion are checked after resolution. So does a static sibling of an
//! instance member and the reverse ([over.match.funcs], [over.call.func]).
//!
//! Every decision needs facts about the C++ the call sees; where one is not
//! known the overload is not refused.

use indexmap::map::IndexMap as HashMap;
use indexmap::set::IndexSet as HashSet;
use quote::ToTokens;
use syn::Type;

use crate::{
    conversion::{
        analysis::{
            fun::{
                function_wrapper::{
                    CppFunctionBody, PointerCppConversion, TypeConversionPolicy, WholeCppConversion,
                },
                implicit_constructors::ItemsFound,
                ArgumentAnalysis, FnAnalysis, FnKind, FnPrePhase1, MethodKind, ReceiverMutability,
            },
            type_converter::{Annotated, TypeKind, UnwrittenVolatile},
        },
        api::{Api, ApiName},
        apivec::ApiVec,
        convert_error::{ConvertErrorWithContext, ErrorContext},
        type_helpers::{extract_pinned_mutable_reference_type, ptr_is_mut},
        ConvertErrorFromCpp,
    },
    types::{make_ident, Namespace, QualifiedName},
    vendored_bindgen::callbacks::{Explicitness, SpecialMemberKind},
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
    ConstRValue,
}

impl ParamPassing {
    pub(crate) fn new(annotated: &Annotated<Box<Type>>) -> Self {
        let ty = &*annotated.ty;
        let marker = if annotated.is_std_array {
            "std::array "
        } else {
            ""
        };
        let spell = |ty: &Type| format!("{marker}{}", ty.to_token_stream());
        // A qualifier the Rust type cannot spell: never the same C++ type as
        // anything spelled alike.
        if annotated.has_volatile_pointee
            || annotated.unwritten_volatile != UnwrittenVolatile::Nowhere
        {
            return Self::Other(format!("volatile {}", spell(ty)));
        }
        let (referent, mutable) = match ty {
            Type::Reference(r) => (Some(&*r.elem), r.mutability.is_some()),
            Type::Ptr(p) => (Some(&*p.elem), ptr_is_mut(&p.mutability)),
            Type::Path(p) => (extract_pinned_mutable_reference_type(p), true),
            _ => (None, false),
        };
        // cxx spells `rust::Str` and `rust::Slice<T>` themselves as Rust
        // references, so one of those is the parameter's value.
        if matches!(
            annotated.kind,
            TypeKind::Reference | TypeKind::MutableReference
        ) && matches!(referent, Some(Type::Slice(_)))
            || matches!(referent, Some(Type::Path(p)) if p.path.is_ident("str"))
        {
            return Self::Value(spell(ty));
        }
        let kind = match (&annotated.kind, mutable) {
            (TypeKind::Regular | TypeKind::Pointer, _) => return Self::Value(spell(ty)),
            (TypeKind::Reference, _) => ReferenceKind::Const,
            (TypeKind::MutableReference, _) => ReferenceKind::Mutable,
            (TypeKind::RValueReference, true) => ReferenceKind::RValue,
            (TypeKind::RValueReference, false) => ReferenceKind::ConstRValue,
            (TypeKind::SubclassHolder(_), _) => return Self::Other(spell(ty)),
        };
        referent.map_or_else(
            || Self::Other(spell(ty)),
            |r| Self::Reference(spell(r), kind),
        )
    }

    /// Whether a parameter declared like this binds `argument`. `None` is an
    /// argument whose value category is not known.
    fn binds(&self, argument: Option<Argument>) -> bool {
        match self {
            Self::Value(_) | Self::Reference(_, ReferenceKind::Const) => true,
            Self::Reference(_, ReferenceKind::Mutable) => argument == Some(Argument::LValue),
            Self::Reference(_, ReferenceKind::RValue | ReferenceKind::ConstRValue) => {
                argument == Some(Argument::Temporary)
            }
            Self::Other(_) => false,
        }
    }

    fn referent(&self) -> Option<&str> {
        match self {
            Self::Value(t) | Self::Reference(t, _) => Some(t),
            Self::Other(_) => None,
        }
    }
}

/// The value category, and constness, of an argument a generated call passes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Argument {
    /// An rvalue.
    Temporary,
    ConstLValue,
    LValue,
}

/// The overload set a function belongs to.
#[derive(PartialEq, Eq, Hash)]
struct OverloadKey {
    namespace: Namespace,
    owner: Option<QualifiedName>,
    /// `None` for a constructor.
    name: Option<String>,
}

struct Overload<'a> {
    key: OverloadKey,
    /// `None` for a static member or a free function.
    receiver: Option<ReceiverMutability>,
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
    Some(Overload {
        key: OverloadKey {
            namespace: name.name.get_namespace().clone(),
            owner,
            name: cpp_name,
        },
        receiver: analysis
            .param_details
            .iter()
            .find_map(|p| p.self_type.as_ref().map(|(_, m)| *m)),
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

/// What `::autocxx_move_or_copy` hands over for a `T` stored by Rust: the
/// first of `T&&`, `const T&` and `T&` that `T` can be constructed from.
fn move_or_copy_result(
    ty: &Type,
    items_found: &HashMap<QualifiedName, ItemsFound>,
    deleted_moves: &HashSet<QualifiedName>,
) -> Option<Argument> {
    let Type::Path(path) = ty else {
        return None;
    };
    let name = QualifiedName::from_type_path(path);
    let found = items_found.get(&name)?;
    let constructible_from_rvalue = if found.move_constructor.exists() {
        found.move_constructor.callable_any()
    } else if deleted_moves.contains(&name) {
        false
    } else if found.const_move_constructor.is_some() {
        return None;
    } else {
        // An absent or defaulted-as-deleted move constructor leaves the copy
        // constructor to take the rvalue.
        found.const_copy_constructor.callable_any()
    };
    Some(if constructible_from_rvalue {
        Argument::Temporary
    } else if found.const_copy_constructor.callable_any() {
        Argument::ConstLValue
    } else {
        Argument::LValue
    })
}

/// What the wrapper of the function owning `param` passes for it.
fn wrapper_argument(
    param: &ArgumentAnalysis,
    move_or_copy: &dyn Fn(&Type) -> Option<Argument>,
) -> Option<Argument> {
    let lvalue = |kind| match kind {
        ReferenceKind::Const => Some(Argument::ConstLValue),
        ReferenceKind::Mutable => Some(Argument::LValue),
        ReferenceKind::RValue | ReferenceKind::ConstRValue => None,
    };
    match (&param.conversion, &param.passing) {
        (
            TypeConversionPolicy::Whole {
                cpp: WholeCppConversion::None,
                ..
            }
            | TypeConversionPolicy::Pointer {
                cpp: PointerCppConversion::None,
                ..
            },
            ParamPassing::Value(_),
        ) => Some(Argument::LValue),
        (
            TypeConversionPolicy::Whole {
                cpp: WholeCppConversion::None,
                ..
            },
            ParamPassing::Reference(_, kind),
        ) => lvalue(*kind),
        (
            TypeConversionPolicy::Pointer {
                cpp: PointerCppConversion::FromPointerToReference,
                pointer,
                ..
            },
            _,
        ) => Some(if pointer.is_mut() {
            Argument::LValue
        } else {
            Argument::ConstLValue
        }),
        (
            TypeConversionPolicy::Whole {
                cpp:
                    WholeCppConversion::Move
                    | WholeCppConversion::FromRustBytesToStringView {
                        by_reference: false,
                    }
                    | WholeCppConversion::FromPtrToRValueReference { .. },
                ..
            }
            | TypeConversionPolicy::Pointer {
                cpp:
                    PointerCppConversion::FromPtrToMove
                    | PointerCppConversion::FromPointerToRValueReference,
                ..
            },
            _,
        ) => Some(Argument::Temporary),
        (
            TypeConversionPolicy::Whole {
                cpp:
                    WholeCppConversion::MoveOrCopy
                    | WholeCppConversion::FromPtrToValue
                    | WholeCppConversion::FromUniquePtrToValue,
                ty,
                ..
            },
            _,
        ) => move_or_copy(ty),
        _ => None,
    }
}

/// What a subclass's `_super` helper passes for `param`: its own parameter,
/// named, so an lvalue.
fn super_argument(param: &ArgumentAnalysis) -> Option<Argument> {
    match &param.passing {
        ParamPassing::Value(_) | ParamPassing::Reference(_, ReferenceKind::Mutable) => {
            Some(Argument::LValue)
        }
        ParamPassing::Reference(_, ReferenceKind::Const) => Some(Argument::ConstLValue),
        _ => None,
    }
}

/// The parameter of `this` at which `other` is as good a match for a call
/// passing `argument` of each parameter, if every other parameter is
/// identical. Both are of one overload set.
fn ambiguous_parameter(
    this: &Overload,
    other: &Overload,
    argument: &dyn Fn(&ArgumentAnalysis) -> Option<Argument>,
) -> Option<String> {
    if this.params.len() != other.params.len() {
        return None;
    }
    // Two instance members differing in constness are ranked on the object.
    if let (Some(a), Some(b)) = (this.receiver, other.receiver) {
        if a != b {
            return None;
        }
    }
    let mut ambiguous_at = None;
    for (mine, theirs) in this.params.iter().zip(other.params.iter()) {
        if mine.passing == theirs.passing {
            continue;
        }
        let one_by_value = matches!(mine.passing, ParamPassing::Value(_))
            != matches!(theirs.passing, ParamPassing::Value(_));
        let passed = argument(mine);
        if !(one_by_value
            && mine.passing.referent() == theirs.passing.referent()
            && mine.passing.binds(passed)
            && theirs.passing.binds(passed))
        {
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

/// A virtual method whose `_super` helper, which a Rust subclass's default
/// implementation calls, C++ cannot resolve.
#[derive(Clone, Debug)]
pub(crate) struct AmbiguousSuperCall {
    pub(crate) method: String,
    pub(crate) err: ConvertErrorFromCpp,
}

/// Refuses each wrapper whose call by name C++ cannot resolve to the function
/// it wraps, and reports by superclass each virtual method whose `_super`
/// helper call is equally unresolvable.
pub(crate) fn refuse_ambiguous_overloads(
    apis: ApiVec<FnPrePhase1>,
    items_found: &HashMap<QualifiedName, ItemsFound>,
) -> (
    ApiVec<FnPrePhase1>,
    HashMap<QualifiedName, AmbiguousSuperCall>,
) {
    // A function needing a type autocxx already gave up on is refused for that
    // later, which is the more specific reason.
    let ignored_types: HashSet<&QualifiedName> = apis
        .iter()
        .filter_map(|api| match api {
            Api::IgnoredItem { name, .. } => Some(&name.name),
            _ => None,
        })
        .collect();
    let deleted_moves: HashSet<QualifiedName> = apis
        .iter()
        .filter_map(|api| match api {
            Api::Function { fun, analysis, .. }
                if matches!(fun.special_member, Some(SpecialMemberKind::MoveConstructor))
                    && matches!(fun.is_deleted, Some(Explicitness::Deleted)) =>
            {
                match &analysis.kind {
                    FnKind::Method { impl_for, .. } | FnKind::TraitMethod { impl_for, .. } => {
                        Some(impl_for.clone())
                    }
                    FnKind::Function => None,
                }
            }
            _ => None,
        })
        .collect();
    let move_or_copy = |ty: &Type| move_or_copy_result(ty, items_found, &deleted_moves);
    let wrapper = |p: &ArgumentAnalysis| wrapper_argument(p, &move_or_copy);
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
    let ambiguous = |index: usize, argument: &dyn Fn(&ArgumentAnalysis) -> Option<Argument>| {
        let this = overloads[index].as_ref()?;
        sets[&this.key]
            .iter()
            .filter(|other| **other != index)
            .find_map(|other| ambiguous_parameter(this, overloads[*other].as_ref()?, argument))
    };
    let mut super_calls = HashMap::new();
    let refusals: Vec<Option<ConvertErrorWithContext>> = apis
        .iter()
        .enumerate()
        .map(|(index, api)| {
            let Api::Function { name, analysis, .. } = api else {
                return None;
            };
            if analysis.deps.iter().any(|dep| ignored_types.contains(dep)) {
                return None;
            }
            if let FnKind::Method {
                impl_for,
                method_kind: MethodKind::Virtual(_),
            } = &analysis.kind
            {
                if !super_calls.contains_key(impl_for) {
                    if let Some(parameter) = ambiguous(index, &super_argument) {
                        super_calls.insert(
                            impl_for.clone(),
                            AmbiguousSuperCall {
                                method: name.cpp_name().to_string_for_cpp_generation().to_string(),
                                err: ConvertErrorFromCpp::AmbiguousOverloadCall { parameter },
                            },
                        );
                    }
                }
            }
            if analysis.ignore_reason.is_err() || !calls_by_name(analysis) {
                return None;
            }
            Some(refusal(analysis, ambiguous(index, &wrapper)?))
        })
        .collect();
    let apis = apis
        .into_iter()
        .zip(refusals)
        .map(|(mut api, refusal)| {
            if let (Api::Function { analysis, .. }, Some(refusal)) = (&mut api, refusal) {
                analysis.ignore_reason = Err(refusal);
            }
            api
        })
        .collect();
    (apis, super_calls)
}
