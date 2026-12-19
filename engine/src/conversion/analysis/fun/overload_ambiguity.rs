// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Refuses an overload whose generated C++ call cannot select it.
//!
//! A wrapper which calls the function it wraps by name, as one for a
//! constructor or for an overload whose type autocxx cannot write exactly
//! does, leaves C++ overload resolution to pick the callee. Where a sibling
//! differs only in taking a parameter by value instead of by reference, and
//! both bind the argument passed, both bind it as an identity conversion and
//! no tie-breaker applies ([over.ics.rank]), so the call is ambiguous. So it
//! is where a sibling takes the same parameters followed by ones with default
//! arguments: the call matches both with the same conversions, and nothing
//! prefers the shorter. A private or deleted sibling counts: access and
//! deletion are checked after resolution.
//!
//! A refusal needs every fact below to be definite; any other input is
//! unknown and refuses nothing.
//!
//! | Fact | Definite when |
//! |---|---|
//! | the call is emitted by name | an externally callable function whose wrapper body is a placement new or a call by name; a `_super` helper the analysis made for a method not itself refused |
//! | same overload set | same namespace, owner and C++ name, or both constructors of one class, a using-declared import calling through its base resolving among the base's members; not an explicit object member function; same arity, or the sibling longer by parameters bindgen reports default arguments for; every declared parameter converted and none added |
//! | receivers do not rank the pair | no receiver (free function, constructor), or one side static and the instance side not `&&`-qualified, the object being an lvalue ([over.match.funcs], [over.call.func]); two instance members with the same `const` and `volatile` and a ref-qualifier binding an lvalue alike (none or `&`), and through a base class only for a default-argument tie with the same ref-qualifier too |
//! | parameter types are the same C++ type | equal converted spelling, with no `volatile` anywhere, any `std::array` marked and no `c_void`, which `void*` and `std::nullptr_t` share |
//! | value category of the argument passed | read from the conversion; `autocxx_move_or_copy` only where the class has a callable `T(T&&)` and no `T(const T&&)` |
//! | each side binds that argument | by value or `const&`: always; `&`, `&&`, `const&&`: only for a definite matching category |
//! | no hidden candidate is better | every identical position is by value or a reference handed exactly its own category |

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
                smart_pointer_bridged_by_value, ArgumentAnalysis, FnAnalysis, FnKind, FnPrePhase1,
                MethodKind, ReceiverMutability,
            },
            type_converter::{Annotated, TypeKind, UnwrittenVolatile},
        },
        api::{Api, ApiName, FuncToConvert},
        apivec::ApiVec,
        convert_error::{ConvertErrorWithContext, ErrorContext},
        parse::CppRefQualifier,
        type_helpers::{extract_pinned_mutable_reference_type, ptr_is_mut},
        ConvertErrorFromCpp,
    },
    types::{make_ident, Namespace, QualifiedName},
    vendored_bindgen::callbacks::SpecialMemberKind,
};

/// How C++ declared a parameter, as far as telling two overloads apart goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParamPassing {
    Value(String),
    Reference(String, ReferenceKind),
    /// Anything else, compared by its whole spelling.
    Other(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReferenceKind {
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
        // `void*` and `std::nullptr_t` are both spelled with `c_void`.
        if spell(ty).contains("c_void") {
            return Self::Other(spell(ty));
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

    /// Whether a parameter declared like this binds `argument`, where that
    /// is known.
    fn binds(&self, argument: Option<Argument>) -> Option<bool> {
        match self {
            Self::Value(_) | Self::Reference(_, ReferenceKind::Const) => Some(true),
            Self::Reference(_, ReferenceKind::Mutable) => argument.map(|a| a == Argument::LValue),
            Self::Reference(_, ReferenceKind::RValue) => argument.map(|a| a == Argument::Temporary),
            Self::Reference(_, ReferenceKind::ConstRValue) => {
                argument.map(|a| matches!(a, Argument::Temporary | Argument::ConstTemporary))
            }
            Self::Other(_) => None,
        }
    }

    /// Whether no other declaration of this position could bind `argument`
    /// better: a value, or a reference handed exactly its own category.
    fn unbeatable(&self, argument: Option<Argument>) -> bool {
        match self {
            Self::Value(_) => true,
            Self::Reference(_, kind) => {
                argument
                    == Some(match kind {
                        ReferenceKind::Const => Argument::ConstLValue,
                        ReferenceKind::Mutable => Argument::LValue,
                        ReferenceKind::RValue => Argument::Temporary,
                        ReferenceKind::ConstRValue => Argument::ConstTemporary,
                    })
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
    /// A non-`const` rvalue.
    Temporary,
    ConstTemporary,
    ConstLValue,
    LValue,
}

/// What a member's implicit object takes part in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Receiver {
    /// A free function, a constructor or a static member.
    None,
    /// An instance member, whether it is `&&`-qualified, and the
    /// qualifiers of its implicit object.
    Instance {
        rvalue_only: bool,
        qualifiers: (Option<ReceiverMutability>, bool, CppRefQualifier),
    },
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
    /// The set a call by name on a base class resolves in, for a member a
    /// using-declaration imported and which calls it through that base.
    calls_into: Option<OverloadKey>,
    receiver: Receiver,
    params: Vec<&'a ArgumentAnalysis>,
    /// How many of `params`, counting back from the last, have a default
    /// argument.
    defaulted: usize,
    /// The name it is bound under.
    rust_name: &'a str,
}

fn overload<'a>(
    name: &ApiName,
    fun: &FuncToConvert,
    analysis: &'a FnAnalysis,
) -> Option<Overload<'a>> {
    let cpp_name = || Some(super::signature_check::member_key(name, fun));
    let (owner, cpp_name) = match &analysis.kind {
        FnKind::Function => (None, cpp_name()),
        FnKind::Method {
            impl_for,
            method_kind: MethodKind::Constructor { .. },
        } => (Some(impl_for.clone()), None),
        FnKind::Method { impl_for, .. } => (Some(impl_for.clone()), cpp_name()),
        FnKind::TraitMethod { .. } => return None,
    };
    // Its object is a parameter bindgen reports like any other.
    if fun.explicit_object {
        return None;
    }
    let calls_into = match analysis.cpp_wrapper.as_ref().map(|w| &w.payload) {
        Some(CppFunctionBody::BaseClassMethodCall { base, .. }) => Some(OverloadKey {
            namespace: base.get_namespace().clone(),
            owner: Some(base.clone()),
            name: cpp_name.clone(),
        }),
        _ => None,
    };
    let has_object = analysis.param_details.iter().any(|p| p.self_type.is_some());
    let receiver = if cpp_name.is_some() && has_object {
        Receiver::Instance {
            rvalue_only: matches!(fun.ref_qualifier, CppRefQualifier::RValue),
            qualifiers: (
                analysis
                    .param_details
                    .iter()
                    .find_map(|p| p.self_type.as_ref().map(|(_, mutability)| *mutability)),
                fun.is_volatile,
                fun.ref_qualifier,
            ),
        }
    } else {
        Receiver::None
    };
    // The parameters C++ declared, which the analysis may have dropped some
    // of, having failed to convert them, or added to, for a return.
    let params: Vec<&ArgumentAnalysis> = analysis
        .param_details
        .iter()
        .filter(|p| p.self_type.is_none() && !p.is_placement_return_destination)
        .collect();
    let declared = fun
        .inputs
        .iter()
        .filter(|arg| !matches!(&arg.0, syn::FnArg::Typed(pt) if matches!(&*pt.pat, syn::Pat::Ident(i) if i.ident == "this")))
        .count();
    if params.len() != declared {
        return None;
    }
    Some(Overload {
        key: OverloadKey {
            namespace: name.name.get_namespace().clone(),
            owner,
            name: cpp_name,
        },
        calls_into,
        receiver,
        params,
        defaulted: fun.defaulted_parameters,
        rust_name: &analysis.rust_name,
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

/// What `::autocxx_move_or_copy` hands over for a `T` stored by Rust, where
/// that is known: `T&&` whenever `T` has a callable `T(T&&)` and declares no
/// `T(const T&&)`. Nothing else binds a `T` rvalue better, and a constructor
/// template binding it as well loses to the non-template
/// ([over.match.best]). A cv-qualified move constructor does not have that
/// edge over a forwarding template, and the fallbacks turn on constructors
/// bindgen does not report, so neither is predicted.
fn move_or_copy_result(
    ty: &Type,
    items_found: &HashMap<QualifiedName, ItemsFound>,
    plain_moves: &HashSet<QualifiedName>,
) -> Option<Argument> {
    let Type::Path(path) = ty else {
        return None;
    };
    let name = QualifiedName::from_type_path(path);
    let found = items_found.get(&name)?;
    let plain = found.move_constructor.exists_implicit() || plain_moves.contains(&name);
    (plain && found.move_constructor.callable_any() && found.const_move_constructor.is_none())
        .then_some(Argument::Temporary)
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
                    | WholeCppConversion::FromPtrToRValueReference { is_const: false },
                ..
            },
            _,
        ) => Some(Argument::Temporary),
        (
            TypeConversionPolicy::Whole {
                cpp: WholeCppConversion::FromPtrToRValueReference { is_const: true },
                ..
            },
            _,
        ) => Some(Argument::ConstTemporary),
        (
            TypeConversionPolicy::Whole {
                cpp: WholeCppConversion::FromRustBytesToStringView { by_reference: true },
                ..
            },
            _,
        ) => Some(Argument::ConstLValue),
        (
            TypeConversionPolicy::Pointer {
                cpp:
                    PointerCppConversion::FromPtrToMove
                    | PointerCppConversion::FromPtrToVolatileMove
                    | PointerCppConversion::FromPointerToRValueReference,
                pointer,
                ..
            },
            _,
        ) => Some(if pointer.is_mut() {
            Argument::Temporary
        } else {
            Argument::ConstTemporary
        }),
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
/// named, so an lvalue; moved from where it stands for a smart pointer the
/// method takes by rvalue reference.
fn super_argument(param: &ArgumentAnalysis) -> Option<Argument> {
    match (&param.passing, &param.conversion) {
        (
            ParamPassing::Reference(_, kind @ (ReferenceKind::RValue | ReferenceKind::ConstRValue)),
            TypeConversionPolicy::Whole {
                cpp: WholeCppConversion::FromPtrToRValueReference { .. },
                ty,
                ..
            },
        ) if smart_pointer_bridged_by_value(ty) => Some(match kind {
            ReferenceKind::ConstRValue => Argument::ConstTemporary,
            _ => Argument::Temporary,
        }),
        (ParamPassing::Value(_) | ParamPassing::Reference(_, ReferenceKind::Mutable), _) => {
            Some(Argument::LValue)
        }
        (ParamPassing::Reference(_, ReferenceKind::Const), _) => Some(Argument::ConstLValue),
        _ => None,
    }
}

/// Why a call by name passing every parameter of one overload cannot select
/// it from another.
enum Tie {
    /// The two take the parameter named by value and by reference.
    ValueOrReference(String),
    /// The other, bound under the name given, takes the same parameters
    /// followed by this many with default arguments.
    DefaultArguments { other: String, defaulted: usize },
}

/// How `other` ties with `this` for a call passing `argument` of each
/// parameter of `this`, where that is proven. Both are of one overload set.
///
/// `other` may be longer, where every parameter past those of `this` has a
/// default argument: the call then matches `other` too, with the same
/// conversions, and no tie-breaker prefers the shorter.
fn ambiguous_parameter(
    this: &Overload,
    other: &Overload,
    argument: &dyn Fn(&ArgumentAnalysis) -> Option<Argument>,
    through_base: bool,
) -> Option<Tie> {
    let omitted = other.params.len().checked_sub(this.params.len())?;
    if omitted > other.defaulted {
        return None;
    }
    // Every generated call is made on an lvalue, if on an object at all.
    let receivers_tie = match (this.receiver, other.receiver) {
        (
            Receiver::Instance {
                rvalue_only: true, ..
            },
            _,
        ) => false,
        (Receiver::None | Receiver::Instance { .. }, Receiver::None) => true,
        (Receiver::None, Receiver::Instance { rvalue_only, .. }) => !rvalue_only,
        // Identically qualified, the implicit objects bind the lvalue alike;
        // `&` changes nothing for one. Converted from a derived class, as by
        // a `_super` helper, they may lose to an explicit object parameter
        // deducing that class: only the default-argument tie of identical
        // qualifiers is asked there.
        (
            Receiver::Instance {
                qualifiers: (mutability, volatile, ref_qualifier),
                ..
            },
            Receiver::Instance {
                qualifiers: (other_mutability, other_volatile, other_ref_qualifier),
                ..
            },
        ) => {
            let lvalue =
                |q: CppRefQualifier| matches!(q, CppRefQualifier::None | CppRefQualifier::LValue);
            (omitted > 0 || !through_base)
                && mutability == other_mutability
                && volatile == other_volatile
                && (ref_qualifier == other_ref_qualifier
                    || !through_base && lvalue(ref_qualifier) && lvalue(other_ref_qualifier))
        }
    };
    if !receivers_tie {
        return None;
    }
    let mut ambiguous_at = None;
    for (mine, theirs) in this.params.iter().zip(other.params.iter()) {
        let passed = argument(mine);
        if mine.passing == theirs.passing {
            if !mine.passing.unbeatable(passed) {
                return None;
            }
            continue;
        }
        let one_by_value = matches!(mine.passing, ParamPassing::Value(_))
            != matches!(theirs.passing, ParamPassing::Value(_));
        if !(one_by_value
            && mine.passing.referent() == theirs.passing.referent()
            && mine.passing.binds(passed) == Some(true)
            && theirs.passing.binds(passed) == Some(true))
        {
            return None;
        }
        ambiguous_at.get_or_insert_with(|| mine.name.to_token_stream().to_string());
    }
    match ambiguous_at {
        _ if omitted > 0 => Some(Tie::DefaultArguments {
            other: other.rust_name.to_string(),
            defaulted: omitted,
        }),
        Some(parameter) => Some(Tie::ValueOrReference(parameter)),
        None => None,
    }
}

/// Whether some position of the set is declared by value in one member and
/// by reference to the same type in another, which every tie needs.
fn may_tie(members: &[&Overload]) -> bool {
    let mut seen: HashMap<(usize, &str), (bool, bool)> = HashMap::new();
    for member in members {
        for (index, param) in member.params.iter().enumerate() {
            let Some(referent) = param.passing.referent() else {
                continue;
            };
            let entry = seen.entry((index, referent)).or_default();
            match param.passing {
                ParamPassing::Value(_) => entry.0 = true,
                _ => entry.1 = true,
            }
        }
    }
    seen.values().any(|(value, reference)| *value && *reference)
}

/// Whether some member of the set has a default argument a call passing
/// fewer parameters than it declares could leave out for another member.
fn may_tie_through_defaults(members: &[&Overload]) -> bool {
    members.iter().any(|member| {
        member.defaulted > 0
            && members.iter().any(|other| {
                other.params.len() < member.params.len()
                    && member.params.len() - other.params.len() <= member.defaulted
            })
    })
}

/// The refusal of `analysis`, which `ambiguous_parameter` cannot select.
fn refusal(analysis: &FnAnalysis, tie: Tie) -> ConvertErrorWithContext {
    let rust_name = make_ident(&analysis.rust_name);
    let (constructor_err, call_err) = match tie {
        Tie::ValueOrReference(parameter) => (
            ConvertErrorFromCpp::AmbiguousConstructorOverload {
                parameter: parameter.clone(),
            },
            ConvertErrorFromCpp::AmbiguousOverloadCall { parameter },
        ),
        Tie::DefaultArguments { other, defaulted } => (
            ConvertErrorFromCpp::AmbiguousConstructorDefaultArguments {
                other: other.clone(),
                defaulted,
            },
            ConvertErrorFromCpp::AmbiguousCallDefaultArguments { other, defaulted },
        ),
    };
    match &analysis.kind {
        FnKind::Method {
            impl_for,
            method_kind: MethodKind::Constructor { .. },
        } => ConvertErrorWithContext(
            constructor_err,
            Some(ErrorContext::new_for_method(
                impl_for.get_final_ident(),
                rust_name,
            )),
        ),
        FnKind::Method { impl_for, .. } => ConvertErrorWithContext(
            call_err,
            Some(ErrorContext::new_for_method(
                impl_for.get_final_ident(),
                rust_name,
            )),
        ),
        _ => ConvertErrorWithContext(call_err, Some(ErrorContext::new_for_item(rust_name))),
    }
}

/// A virtual method whose `_super` helper, which a Rust subclass's default
/// implementation calls, C++ cannot resolve.
#[derive(Clone, Debug)]
pub struct AmbiguousSuperCall {
    pub(crate) method: String,
    pub(crate) err: ConvertErrorFromCpp,
}

/// Refuses each wrapper whose call by name C++ cannot resolve to the function
/// it wraps, and reports by superclass each virtual method whose `_super`
/// helper call is equally unresolvable.
///
/// Linear in the parameters of all the functions, plus the square of the size
/// of each overload set which mixes a value and a reference at one position.
pub fn refuse_ambiguous_overloads(
    apis: ApiVec<FnPrePhase1>,
    items_found: &HashMap<QualifiedName, ItemsFound>,
    super_helpers: &HashMap<QualifiedName, Vec<(QualifiedName, QualifiedName)>>,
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
    // Classes declaring a move constructor which takes exactly `T&&`.
    let plain_moves: HashSet<QualifiedName> = apis
        .iter()
        .filter_map(|api| match api {
            Api::Function { fun, analysis, .. }
                if matches!(fun.special_member, Some(SpecialMemberKind::MoveConstructor))
                    && analysis.param_details.iter().any(|p| {
                        p.self_type.is_none()
                            && matches!(
                                p.passing,
                                ParamPassing::Reference(_, ReferenceKind::RValue)
                            )
                    }) =>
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
    let emitted: HashSet<&QualifiedName> = apis
        .iter()
        .filter_map(|api| match api {
            Api::Function { name, analysis, .. } if analysis.ignore_reason.is_ok() => {
                Some(&name.name)
            }
            _ => None,
        })
        .collect();
    let move_or_copy = |ty: &Type| move_or_copy_result(ty, items_found, &plain_moves);
    let wrapper = |p: &ArgumentAnalysis| wrapper_argument(p, &move_or_copy);
    let overloads: Vec<Option<Overload>> = apis
        .iter()
        .map(|api| match api {
            Api::Function {
                name,
                fun,
                analysis,
            } => overload(name, fun, analysis),
            _ => None,
        })
        .collect();
    let mut sets: HashMap<&OverloadKey, Vec<usize>> = HashMap::new();
    for (index, overload) in overloads.iter().enumerate() {
        if let Some(overload) = overload {
            sets.entry(&overload.key).or_default().push(index);
            if let Some(calls_into) = &overload.calls_into {
                sets.entry(calls_into).or_default().push(index);
            }
        }
    }
    sets.retain(|_, members| {
        let members: Vec<&Overload> = members
            .iter()
            .filter_map(|i| overloads[*i].as_ref())
            .collect();
        members.len() > 1 && (may_tie(&members) || may_tie_through_defaults(&members))
    });
    let ambiguous = |index: usize,
                     argument: &dyn Fn(&ArgumentAnalysis) -> Option<Argument>,
                     through_base: bool| {
        let this = overloads[index].as_ref()?;
        sets.get(this.calls_into.as_ref().unwrap_or(&this.key))?
            .iter()
            .filter(|other| **other != index)
            .find_map(|other| {
                ambiguous_parameter(
                    this,
                    overloads[*other].as_ref()?,
                    argument,
                    through_base || this.calls_into.is_some(),
                )
            })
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
            // Asked before the method's own refusal: its `_super` helper calls
            // it by name even where it has no binding, as an inherited method
            // of a base nothing generates has not. Keyed by the superclass
            // whose peer calls the helper, which for an inherited method is
            // not the class declaring it.
            let superclasses = super_helpers
                .get(&name.name)
                .into_iter()
                .flatten()
                .filter(|(_, helper)| emitted.contains(helper))
                .map(|(superclass, _)| superclass);
            for superclass in superclasses {
                if !super_calls.contains_key(superclass) {
                    if let Some(tie) = ambiguous(index, &super_argument, true) {
                        let err = match tie {
                            Tie::ValueOrReference(parameter) => {
                                ConvertErrorFromCpp::AmbiguousOverloadCall { parameter }
                            }
                            Tie::DefaultArguments { other, defaulted } => {
                                ConvertErrorFromCpp::AmbiguousCallDefaultArguments {
                                    other,
                                    defaulted,
                                }
                            }
                        };
                        super_calls.insert(
                            superclass.clone(),
                            AmbiguousSuperCall {
                                method: name.cpp_name().to_string_for_cpp_generation().to_string(),
                                err,
                            },
                        );
                    }
                }
            }
            if analysis.ignore_reason.is_err() {
                return None;
            }
            // A member nothing outside its class may call gets no wrapper.
            if !analysis.externally_callable || !calls_by_name(analysis) {
                return None;
            }
            Some(refusal(analysis, ambiguous(index, &wrapper, false)?))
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
