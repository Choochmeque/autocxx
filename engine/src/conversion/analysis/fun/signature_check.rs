// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! A check, compiled with the generated C++, that each parameter and return of
//! a bound function which names a completed specialization has the type
//! autocxx bound it with.
//!
//! The expected side is autocxx's own typedef for the specialization. The
//! actual side is read off the compiler, `decltype(&ns::f)`, so it is the type
//! the declaration has rather than anything autocxx spelled. `&ns::f` has to
//! name exactly one function for that: C++ rejects it outright for an overload
//! set, so a check is made only where nothing else can be meant by the name,
//! and none is made wherever that is not established.

use std::collections::{HashMap, HashSet};

use syn::{GenericArgument, PathArguments, Type};

use crate::conversion::analysis::type_converter::{Annotated, TypeKind, UnwrittenVolatile};
use crate::conversion::api::{ApiName, FuncToConvert, Provenance};
use crate::conversion::type_helpers::extract_pinned_mutable_reference_type;
use crate::types::{Namespace, QualifiedName};
use crate::vendored_bindgen::callbacks::{Explicitness, Visibility as CppVisibility};

use super::{
    conversion_names, ArgumentAnalysis, FnAnalysis, FnAnalyzer, FnKind, Inheritance, MethodKind,
};
use crate::parse_callbacks::CALL_OPERATOR;

/// The checks for one function.
#[derive(Clone, Debug)]
pub struct SignatureCheck {
    pub(crate) target: SignatureCheckTarget,
    pub(crate) positions: Vec<CheckedPosition>,
}

/// What the check takes the address of.
#[derive(Clone, Debug)]
pub enum SignatureCheckTarget {
    /// `&ns::name`.
    Function { ns: Namespace, name: String },
    /// `&Class::name`, for a member function or a static one. Asked through a
    /// partial specialization which applies only where that expression is
    /// valid, because a member bindgen did not parse - one with hidden
    /// visibility, say - still makes the name an overload set.
    Method { class: QualifiedName, name: String },
}

#[derive(Clone, Debug)]
pub struct CheckedPosition {
    pub(crate) position: Position,
    pub(crate) declared: DeclaredType,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Position {
    /// The parameter at this index, not counting the receiver.
    Param(usize),
    Return,
}

/// A position's type as autocxx bound it, naming the specialization by the
/// typedef autocxx made for it. Converted, so `const T&` is `&T`, `T&` is
/// `Pin<&mut T>` and `T&&` is a pointer with [`Self::rvalue_reference`] set.
#[derive(Clone, Debug)]
pub struct DeclaredType {
    pub(crate) ty: Type,
    pub(crate) rvalue_reference: bool,
}

/// Where a declaration's name is declared, for counting the declarations of
/// one name.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum DeclarationScope {
    Namespace(Namespace),
    Class(QualifiedName),
}

/// The declared type of a position, where it names a specialization
/// `is_specialization` accepts in a shape the check spells exactly: the
/// specialization, or a `std::unique_ptr` or `std::shared_ptr` of it, by
/// value, by reference or through a pointer. `None` for anything else, and for
/// a type C++ qualified in a way the converted type no longer shows.
pub(super) fn declared_type(
    annotated: &Annotated<Box<Type>>,
    is_specialization: impl Fn(&QualifiedName) -> bool,
) -> Option<DeclaredType> {
    // `is_const` is the referent's constness for a reference, which the
    // converted type carries too. For a value or a pointer it is a qualifier
    // the converted type has dropped.
    let qualifier_dropped =
        annotated.is_const && matches!(annotated.kind, TypeKind::Regular | TypeKind::Pointer);
    if qualifier_dropped
        || annotated.has_volatile_pointee
        || annotated.unwritten_volatile != UnwrittenVolatile::Nowhere
        || annotated.is_std_array
    {
        return None;
    }
    let ty = annotated.ty.as_ref();
    let referent = match (&annotated.kind, ty) {
        (TypeKind::Regular, ty) => ty,
        (TypeKind::Reference, Type::Reference(r)) if r.mutability.is_none() => &r.elem,
        (TypeKind::MutableReference, Type::Path(p)) => extract_pinned_mutable_reference_type(p)?,
        (TypeKind::Pointer | TypeKind::RValueReference, Type::Ptr(p)) => &p.elem,
        _ => return None,
    };
    names_specialization(referent, &is_specialization).then(|| DeclaredType {
        ty: ty.clone(),
        rvalue_reference: matches!(annotated.kind, TypeKind::RValueReference),
    })
}

fn names_specialization(ty: &Type, is_specialization: &impl Fn(&QualifiedName) -> bool) -> bool {
    let Type::Path(p) = ty else {
        return false;
    };
    if p.qself.is_some() {
        return false;
    }
    let Some(last) = p.path.segments.last() else {
        return false;
    };
    let name = QualifiedName::from_type_path(p);
    match &last.arguments {
        PathArguments::None => is_specialization(&name),
        PathArguments::AngleBracketed(args) => {
            let holder = matches!(name.get_final_item(), "UniquePtr" | "SharedPtr")
                && name.ns_segment_iter().all(|segment| segment == "cxx");
            holder
                && args.args.len() == 1
                && matches!(
                    &args.args[0],
                    GenericArgument::Type(Type::Path(inner))
                        if inner.qself.is_none()
                            && inner.path.segments.last().is_some_and(|s| s.arguments.is_none())
                            && is_specialization(&QualifiedName::from_type_path(inner))
                )
        }
        PathArguments::Parenthesized(_) => false,
    }
}

/// Every name bindgen declared a function or method under, with how many
/// declarations it has, keyed by the C++ name.
pub(super) fn bindgen_declaration_counts<'a>(
    functions: impl Iterator<Item = (&'a ApiName, &'a FuncToConvert)>,
) -> HashMap<(DeclarationScope, String), usize> {
    let mut counts = HashMap::new();
    for (name, fun) in functions {
        if !matches!(fun.provenance, Provenance::Bindgen) {
            continue;
        }
        if name.cpp_name_if_present().is_none() {
            continue;
        }
        *counts
            .entry((declaration_scope(name, fun), member_key(name, fun)))
            .or_default() += 1;
    }
    counts
}

/// Each name in each namespace and class under which bindgen declared a
/// `consteval` function, keyed as [`bindgen_declaration_counts`] keys them.
pub(super) fn bindgen_consteval_declarations<'a>(
    functions: impl Iterator<Item = (&'a ApiName, &'a FuncToConvert)>,
) -> HashSet<(DeclarationScope, String)> {
    functions
        .filter(|(name, fun)| {
            matches!(fun.provenance, Provenance::Bindgen)
                && fun.facts.is_consteval
                && name.cpp_name_if_present().is_some()
        })
        .map(|(name, fun)| (declaration_scope(name, fun), member_key(name, fun)))
        .collect()
}

/// The C++ name a member is declared under, as counting, hiding and overload
/// sets go by it. bindgen names a call operator `operator_call` and every
/// conversion function `operator_conversion`, either of which a member may
/// really be called; this is `operator()`, and `operator` and the canonical
/// target type, instead.
pub(super) fn member_key(name: &ApiName, fun: &FuncToConvert) -> String {
    match (fun.facts.conversion_target(), fun.facts.operator()) {
        (Some(target), _) => format!("operator {}", conversion_names::compact(&target.canonical)),
        (None, _) if fun.facts.is_call_operator() => CALL_OPERATOR.to_string(),
        (None, Some(operator)) => operator.cpp_name().to_string(),
        (None, None) => name.cpp_name().to_string_for_cpp_generation().to_string(),
    }
}

/// The declared parameters of an analysed function, `None` where one did not
/// convert.
pub(super) fn declared_params<'a>(
    fun: &FuncToConvert,
    analysis: &'a FnAnalysis,
) -> Option<Vec<&'a ArgumentAnalysis>> {
    let params: Vec<&ArgumentAnalysis> = analysis
        .param_details
        .iter()
        .filter(|param| param.is_declared())
        .collect();
    (params.len() == fun.declared_parameters()).then_some(params)
}

/// Where `fun` is declared, as [`bindgen_declaration_counts`] keys it.
pub(super) fn declaration_scope(name: &ApiName, fun: &FuncToConvert) -> DeclarationScope {
    receiver_class(fun).map_or_else(
        || DeclarationScope::Namespace(name.name.get_namespace().clone()),
        DeclarationScope::Class,
    )
}

/// The class a method is declared in: its `this`, or for a static method the
/// type bindgen said it belongs to.
pub(super) fn receiver_class(fun: &FuncToConvert) -> Option<QualifiedName> {
    fun.self_ty.clone().or_else(|| {
        fun.inputs.iter().find_map(|arg| match &arg.0 {
            syn::FnArg::Typed(pt) => match (pt.pat.as_ref(), pt.ty.as_ref()) {
                (syn::Pat::Ident(pat), Type::Ptr(ptr)) if pat.ident == "this" => match &*ptr.elem {
                    Type::Path(class) => Some(QualifiedName::from_type_path(class)),
                    _ => None,
                },
                _ => None,
            },
            syn::FnArg::Receiver(_) => None,
        })
    })
}

/// Whether `name` can be spelled after `&ns::` as a plain identifier.
///
/// Operators are excluded by [`is_operator`], not by spelling: bindgen gives
/// them identifiers a C++ function may also have.
fn is_plain_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Whether bindgen generated `fun` for an operator, under an identifier of its
/// own choosing rather than the operator's spelling.
const fn is_operator(fun: &FuncToConvert) -> bool {
    fun.facts.operator().is_some()
        || fun.facts.conversion_target().is_some()
        || fun.facts.is_call_operator()
}

/// The attributes, by the name bindgen reads off them, a function or its
/// parameters may carry and still be checked: each was compiled, in every
/// spelling it has, into the C++ the check is, with clang and GCC at
/// `-Wall -Wextra -Werror`, and the ones only Windows has with clang for its
/// MSVC and MinGW targets, without a diagnostic. Any other may break the
/// build - clang refuses `&f` for a `pass_object_size` parameter or an
/// `enable_if`, naming a `deprecated` function warns - and an empty name, or a
/// macro's, says nothing about what the attribute is.
const ATTRIBUTES_THE_CHECK_COMPILES_BESIDE: &[&str] = &[
    "always_inline",
    "cold",
    "const",
    "dllexport",
    "dllimport",
    "final",
    "flatten",
    "format",
    "hot",
    "malloc",
    "maybe_unused",
    "nodiscard",
    "noinline",
    "nonnull",
    "noreturn",
    "nothrow",
    "override",
    "pure",
    "returns_nonnull",
    "unused",
    "used",
    "visibility",
    "warn_unused_result",
];

/// Whether an attribute is one of [`ATTRIBUTES_THE_CHECK_COMPILES_BESIDE`],
/// in either of the spellings GCC accepts for its own, `x` and `__x__`.
fn leaves_the_address_alone(attribute: &str) -> bool {
    let attribute = attribute.trim_start_matches("__").trim_end_matches("__");
    ATTRIBUTES_THE_CHECK_COMPILES_BESIDE.contains(&attribute)
}

impl FnAnalyzer<'_> {
    /// The check for a function autocxx bound, or `None` where no position
    /// names a specialization or the function cannot be named unambiguously.
    pub(super) fn signature_check(
        &self,
        name: &ApiName,
        fun: &FuncToConvert,
        kind: &FnKind,
        param_details: &[ArgumentAnalysis],
        declared_return: Option<&DeclaredType>,
    ) -> Option<SignatureCheck> {
        let positions: Vec<CheckedPosition> = param_details
            .iter()
            .filter(|param| param.is_declared())
            .enumerate()
            .filter_map(|(index, param)| {
                Some(CheckedPosition {
                    position: Position::Param(index),
                    declared: param.declared.clone()?,
                })
            })
            .chain(declared_return.map(|declared| CheckedPosition {
                position: Position::Return,
                declared: declared.clone(),
            }))
            .collect();
        if positions.is_empty() {
            return None;
        }
        // A function C++ declared, as C++ declared it. Taking the address of a
        // deprecated one warns, which a `-Werror` build cannot have.
        if !matches!(fun.provenance, Provenance::Bindgen)
            || fun.facts.deprecation.is_some()
            || fun.synthetic_cpp.is_some()
            || fun.synthesized_this_type.is_some()
            || fun.add_to_trait.is_some()
            || fun.facts.special_member.is_some()
            || fun.variadic
            || fun.facts.object.explicit_object
            || fun.facts.object.is_volatile
            || matches!(fun.facts.is_deleted, Some(Explicitness::Deleted))
            || !matches!(fun.facts.cpp_vis, CppVisibility::Public)
        {
            return None;
        }
        let cpp_name = name.cpp_name_if_present()?.for_validation();
        if is_operator(fun) || !is_plain_name(cpp_name) {
            return None;
        }
        let target = match kind {
            FnKind::Function => {
                let ns = name.name.get_namespace();
                if ns.is_within_anonymous_namespace()
                    || self.bindgen_declarations.get(&(
                        DeclarationScope::Namespace(ns.clone()),
                        cpp_name.to_string(),
                    )) != Some(&1)
                {
                    return None;
                }
                let found = self
                    .parse_callback_results
                    .namespace_scope_name(ns, cpp_name);
                if found.declarations != 1
                    || found.has_other_than_functions
                    || found.in_unnamed_namespace
                    || !self.namespace_function_address_may_be_taken(ns, cpp_name)
                {
                    return None;
                }
                SignatureCheckTarget::Function {
                    ns: ns.clone(),
                    name: cpp_name.to_string(),
                }
            }
            FnKind::Method {
                impl_for,
                method_kind:
                    MethodKind::Normal
                    | MethodKind::Static
                    | MethodKind::Virtual(_)
                    | MethodKind::PureVirtual(_),
            } => {
                if impl_for.is_in_anonymous_namespace()
                    || self.types_in_anonymous_namespace.contains(impl_for)
                    || self.is_generic_type(impl_for)
                    || receiver_class(fun).as_ref() != Some(impl_for)
                    || self.bindgen_declarations.get(&(
                        DeclarationScope::Class(impl_for.clone()),
                        cpp_name.to_string(),
                    )) != Some(&1)
                    || self.class_shares_member_name(impl_for, cpp_name)
                {
                    return None;
                }
                SignatureCheckTarget::Method {
                    class: impl_for.clone(),
                    name: cpp_name.to_string(),
                }
            }
            _ => return None,
        };
        Some(SignatureCheck { target, positions })
    }

    /// Whether C++ lets every function named `name` in `ns` have its address
    /// taken, as far as `consteval` and the attributes on them and their
    /// parameters say.
    pub(super) fn namespace_function_address_may_be_taken(
        &self,
        ns: &Namespace,
        name: &str,
    ) -> bool {
        let found = self.parse_callback_results.namespace_scope_name(ns, name);
        !found.has_consteval
            && !self
                .consteval_declarations
                .contains(&(DeclarationScope::Namespace(ns.clone()), name.to_string()))
            && found
                .attributes
                .iter()
                .all(|attribute| leaves_the_address_alone(attribute))
    }

    /// Whether C++ lets every member function `class` declares under `name`
    /// have its address taken, as far as `consteval` and the attributes on
    /// them and their parameters say.
    pub(super) fn member_function_address_may_be_taken(
        &self,
        class: &QualifiedName,
        name: &str,
    ) -> bool {
        !self
            .consteval_declarations
            .contains(&(DeclarationScope::Class(class.clone()), name.to_string()))
            && self
                .parse_callback_results
                .member_address_facts(class, name)
                .is_none_or(|facts| {
                    !facts.has_consteval
                        && facts
                            .attributes
                            .iter()
                            .all(|attribute| leaves_the_address_alone(attribute))
                })
    }

    /// Whether `class`, or any class it derives from, has a member function
    /// template called `name` or a using-declaration of it. Also `true` where
    /// a base is one bindgen could not name, which may declare anything.
    pub(super) fn class_shares_member_name(&self, class: &QualifiedName, name: &str) -> bool {
        let mut pending = vec![class.clone()];
        let mut seen = std::collections::HashSet::new();
        while let Some(class) = pending.pop() {
            if !seen.insert(class.clone()) {
                continue;
            }
            if self
                .parse_callback_results
                .member_function_templates(&class)
                .iter()
                .any(|t| t.name == name)
                || self
                    .parse_callback_results
                    .using_declarations(&class)
                    .iter()
                    .any(|using| using.name == name)
            {
                return true;
            }
            if let Some(ancestry) = self.ancestry.get(&class) {
                if ancestry.has_unnamed_base {
                    return true;
                }
                pending.extend(ancestry.bases(Inheritance::Any).iter().cloned());
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::{
        declared_type, is_plain_name, leaves_the_address_alone,
        ATTRIBUTES_THE_CHECK_COMPILES_BESIDE,
    };
    use crate::conversion::analysis::type_converter::{Annotated, TypeKind};
    use crate::types::QualifiedName;
    use syn::{parse_quote, Type};

    fn declared(ty: Type, kind: TypeKind) -> Option<Type> {
        declared_qualified(ty, kind, false)
    }

    fn declared_qualified(ty: Type, kind: TypeKind, is_const: bool) -> Option<Type> {
        let mut annotated = Annotated::for_test(Box::new(ty), kind);
        annotated.is_const = is_const;
        declared_type(&annotated, |name: &QualifiedName| {
            name.get_final_item() == "Map_AutocxxConcrete"
        })
        .map(|declared| declared.ty)
    }

    #[test]
    fn the_shapes_a_check_spells() {
        for (ty, kind) in [
            (parse_quote! { Map_AutocxxConcrete }, TypeKind::Regular),
            (parse_quote! { &Map_AutocxxConcrete }, TypeKind::Reference),
            (
                parse_quote! { ::std::pin::Pin<&mut Map_AutocxxConcrete> },
                TypeKind::MutableReference,
            ),
            (
                parse_quote! { *const Map_AutocxxConcrete },
                TypeKind::Pointer,
            ),
            (
                parse_quote! { *mut Map_AutocxxConcrete },
                TypeKind::RValueReference,
            ),
            (
                parse_quote! { cxx::UniquePtr<Map_AutocxxConcrete> },
                TypeKind::Regular,
            ),
            (
                parse_quote! { &cxx::SharedPtr<Map_AutocxxConcrete> },
                TypeKind::Reference,
            ),
        ] {
            assert!(declared(ty, kind).is_some());
        }
    }

    #[test]
    fn the_shapes_no_check_is_made_for() {
        for (ty, kind) in [
            (parse_quote! { Other }, TypeKind::Regular),
            (parse_quote! { &Other }, TypeKind::Reference),
            (
                parse_quote! { cxx::CxxVector<Map_AutocxxConcrete> },
                TypeKind::Regular,
            ),
            (
                parse_quote! { cxx::UniquePtr<cxx::UniquePtr<Map_AutocxxConcrete>> },
                TypeKind::Regular,
            ),
            (
                parse_quote! { *const *const Map_AutocxxConcrete },
                TypeKind::Pointer,
            ),
            (parse_quote! { &Map_AutocxxConcrete }, TypeKind::Regular),
        ] {
            assert!(declared(ty, kind).is_none());
        }
    }

    #[test]
    fn constness_the_converted_type_dropped_is_not_checked() {
        assert!(declared_qualified(
            parse_quote! { &Map_AutocxxConcrete },
            TypeKind::Reference,
            true
        )
        .is_some());
        assert!(declared_qualified(
            parse_quote! { Map_AutocxxConcrete },
            TypeKind::Regular,
            true
        )
        .is_none());
        assert!(declared_qualified(
            parse_quote! { cxx::UniquePtr<Map_AutocxxConcrete> },
            TypeKind::Regular,
            true
        )
        .is_none());
        assert!(declared_qualified(
            parse_quote! { *mut Map_AutocxxConcrete },
            TypeKind::Pointer,
            true
        )
        .is_none());
    }

    #[test]
    fn attributes_which_may_restrict_the_address_are_not_checked() {
        assert_eq!(
            ATTRIBUTES_THE_CHECK_COMPILES_BESIDE,
            [
                "always_inline",
                "cold",
                "const",
                "dllexport",
                "dllimport",
                "final",
                "flatten",
                "format",
                "hot",
                "malloc",
                "maybe_unused",
                "nodiscard",
                "noinline",
                "nonnull",
                "noreturn",
                "nothrow",
                "override",
                "pure",
                "returns_nonnull",
                "unused",
                "used",
                "visibility",
                "warn_unused_result",
            ]
        );
        for harmless in ["warn_unused_result", "__visibility__", "nonnull"] {
            assert!(leaves_the_address_alone(harmless), "{harmless}");
        }
        for restricting in [
            "pass_object_size",
            "enable_if",
            "deprecated",
            "warn_unused",
            "",
            "OBJECT_SIZE",
            "overloadable",
        ] {
            assert!(!leaves_the_address_alone(restricting), "{restricting}");
        }
    }

    #[test]
    fn names_which_are_not_plain_identifiers_are_not_checked() {
        assert!(is_plain_name("count"));
        assert!(!is_plain_name("operator=="));
        assert!(is_plain_name("operator_thing"));
        assert!(is_plain_name("operatorCount"));
        assert!(!is_plain_name(""));
        assert!(!is_plain_name("~Map"));
    }
}
