// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Withdraws the ability to *own* a C++ type which C++ won't let anyone
//! destroy.
//!
//! A C++ class may deliberately have a `private`, `protected` or `= delete`d
//! destructor while still being constructible - that's how you say "instances
//! of me are never destroyed by outsiders". autocxx used to generate the full
//! ownership surface for such types anyway:
//!
//! * a constructor (`ffi::A::new()`, yielding a `moveit::New`);
//! * `CopyNew`/`MoveNew` impls for the implicit copy/move constructors;
//! * a `MakeCppStorage` impl, whose C++ side allocates with `operator new`
//!   and frees with a bare `operator delete`.
//!
//! Nothing in that path ever mentions `~A()`, so C++ never diagnoses it, and
//! `ffi::A::new().within_box()` compiled with no `unsafe` at all - then freed
//! the storage on drop without running the destructor. See
//! <https://github.com/google/autocxx/issues/829>.
//!
//! We therefore remove exactly the APIs which hand ownership to Rust, and
//! leave everything else - methods, static factories, casts - alone, so that
//! the common `flatbuffers::Table`-style pattern of borrowing a pointer
//! handed out by C++ keeps working.
//!
//! The same withdrawal serves the other reason a compiler will not destroy
//! one: the class holds by value a template instantiation built on a type
//! nothing defines, and declares no destructor of its own, so destroying one
//! is where C++ writes the destructor which destroys that member. Each class
//! carries its own reason, because they read differently to whoever hits one.

use crate::conversion::refusal::{Note, Quiet};
use indexmap::map::IndexMap as HashMap;
use syn::Type;

use crate::{
    conversion::{
        analysis::fun::{
            copied_comparison_operands, function_wrapper::TypeConversionPolicy, FnAnalysis, FnKind,
            FnPrePhase3, MethodKind, PodAndConstructorAnalysis, TraitMethodKind,
        },
        api::{Api, HolderSurface, MapLookup},
        apivec::ApiVec,
        convert_error::{ConvertErrorWithContext, ErrorContext},
        ConvertErrorFromCpp,
    },
    types::{make_ident, QualifiedName},
};

/// Removes the APIs by which Rust could come to own a C++ object whose
/// destructor nobody here may run.
///
/// This runs after [`super::fun::FnAnalyzer::analyze_functions`], because
/// that's where `ItemsFound::destructor` - the C++ rules for which special
/// member functions exist and who may call them - is worked out. In
/// particular it can't be done back in [`super::allocators`], which
/// synthesizes the `MakeCppStorage` alloc/free pair before any of that is
/// known.
pub fn remove_ownership_of_non_destructible_types(
    apis: ApiVec<FnPrePhase3>,
) -> ApiVec<FnPrePhase3> {
    let non_destructible: HashMap<QualifiedName, ConvertErrorFromCpp> = apis
        .iter()
        .filter_map(|api| match api {
            Api::Struct {
                name,
                analysis:
                    PodAndConstructorAnalysis {
                        constructors: fun_constructors,
                        ..
                    },
                ..
            } => {
                if fun_constructors.destructor_inaccessible {
                    Some((
                        name.name.clone(),
                        ConvertErrorFromCpp::DestructorInaccessible,
                    ))
                } else {
                    // The other reason nobody may destroy one: C++ would have
                    // to write this class's destructor here, and writing it
                    // destroys a member it may not.
                    fun_constructors
                        .undestroyable_member
                        .as_ref()
                        .map(|member| {
                            (
                                name.name.clone(),
                                ConvertErrorFromCpp::MemberOfInstantiationOnIncompleteType {
                                    class: name.name.clone(),
                                    held: member.held.clone(),
                                    argument: member.argument.clone(),
                                },
                            )
                        })
                }
            }
            _ => None,
        })
        .collect();
    if non_destructible.is_empty() {
        return apis;
    }
    // A container may be a friend of a class whose destructor is merely
    // private, so only a deleted one, or one C++ cannot write, is known to
    // stop a container's destructor compiling.
    let never_destroyed: HashMap<QualifiedName, ConvertErrorFromCpp> = apis
        .iter()
        .filter_map(|api| match api {
            Api::Struct {
                name,
                analysis: PodAndConstructorAnalysis { constructors, .. },
                ..
            } if constructors.destructor_deleted || constructors.undestroyable_member.is_some() => {
                non_destructible
                    .get(&name.name)
                    .map(|why| (name.name.clone(), why.clone()))
            }
            _ => None,
        })
        .collect();
    let holders = undestroyable_holders(&apis, &never_destroyed);
    log::info!("Types Rust may not own, and why: {non_destructible:?}");

    apis.into_iter()
        .map(|mut api| {
            // A Rust subclass's override, and its trait item, would receive or
            // hand back such a value in C++ which may not destroy it. A pure
            // virtual one so withdrawn refuses the subclass, as any other
            // discarded override of one does.
            let callback = match &api {
                Api::RustSubclassFn { details, .. } => undestroyable_value(
                    details.cpp_impl.return_conversion.iter(),
                    details.cpp_impl.argument_conversion.iter(),
                    std::iter::empty(),
                    &non_destructible,
                    &holders,
                ),
                Api::SubclassTraitItem { details, .. } => undestroyable_value(
                    details.ret_conversion.iter(),
                    details.param_conversions.iter(),
                    std::iter::empty(),
                    &non_destructible,
                    &holders,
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
            if let Api::Function { fun, analysis, .. } = &mut api {
                // Anything already rejected for some other reason keeps that
                // reason: it's more specific than ours, and clobbering it
                // would hide why the item really went away.
                if analysis.ignore_reason.is_err() {
                    return api;
                }
                match &analysis.kind {
                    // The constructors are the part of this the user actually
                    // writes (`ffi::A::new()`), so this is where we leave a
                    // diagnostic rather than silently dropping the API. The
                    // resulting `Api::IgnoredItem` becomes a documented stub
                    // in the `impl` block, naming the reason. Note we keep the
                    // type itself, complete with its methods, so an explicit
                    // `generate!` for it is still obeyed - a type you may only
                    // borrow is still useful.
                    FnKind::Method {
                        impl_for,
                        method_kind: MethodKind::Constructor { .. },
                        ..
                    } if non_destructible.contains_key(impl_for) => {
                        let ctx = ErrorContext::new_for_method(
                            impl_for.get_final_ident(),
                            make_ident(&analysis.rust_name),
                        );
                        analysis.ignore_reason = Err(ConvertErrorWithContext(
                            non_destructible.get(impl_for).unwrap().clone(),
                            Some(ctx),
                        ));
                    }
                    // These, by contrast, are trait impls which we synthesized
                    // ourselves (`CopyNew`, `MoveNew`, `MakeCppStorage`); they
                    // have no name the user could have asked for, so a stub
                    // would be noise. An `ignore_reason` with no
                    // [`ErrorContext`] makes them disappear without one. The
                    // constructor stub above, and the note attached to the
                    // type itself in `codegen_rs`, carry the explanation.
                    FnKind::TraitMethod {
                        kind:
                            TraitMethodKind::CopyConstructor
                            | TraitMethodKind::MoveConstructor
                            | TraitMethodKind::Alloc
                            | TraitMethodKind::Dealloc
                            // The destructor autocxx synthesizes for a class
                            // C++ never declared one for. Its C++ body names
                            // `~T()`, which is the very thing a compiler
                            // cannot write here. A class whose destructor is
                            // merely inaccessible never had one synthesized.
                            | TraitMethodKind::Destructor,
                        impl_for,
                        ..
                    } if non_destructible.contains_key(impl_for) => {
                        analysis.ignore_reason = Err(ConvertErrorWithContext(
                            non_destructible.get(impl_for).unwrap().clone(),
                            None,
                        ));
                    }
                    // The call in the wrapper is where C++ would destroy the
                    // value, so the wrapper does not compile.
                    FnKind::Function | FnKind::Method { .. } => {
                        let copied: Vec<QualifiedName> =
                            copied_comparison_operands(fun, analysis).cloned().collect();
                        if let Some(err) = undestroyable_value(
                            analysis.ret_conversion.iter(),
                            analysis.param_details.iter().map(|param| &param.conversion),
                            copied.iter(),
                            &non_destructible,
                            &holders,
                        ) {
                            let ctx = function_error_context(analysis);
                            analysis.ignore_reason = Err(ConvertErrorWithContext(err, Some(ctx)));
                        }
                    }
                    FnKind::TraitMethod { .. } => {}
                }
            }
            api
        })
        .collect()
}

/// Where the note on a function turned down after analysis goes: beside its
/// class's other methods, or on its own.
pub fn function_error_context(analysis: &FnAnalysis) -> ErrorContext {
    match &analysis.kind {
        FnKind::Method { impl_for, .. } => ErrorContext::new_for_method(
            impl_for.get_final_ident(),
            make_ident(&analysis.rust_name),
        ),
        _ => ErrorContext::new_for_item(make_ident(&analysis.rust_name)),
    }
}

/// Why a function returning one of `returned`, or taking one of `passed` or
/// a copy of one of `copied`, cannot be called from the code autocxx
/// generates: one of them holds by value a class `non_destructible` names, or
/// a pair, standard container or map `holders` names, which C++ destroys
/// where the call is made.
fn undestroyable_value<'a>(
    mut returned: impl Iterator<Item = &'a TypeConversionPolicy>,
    mut passed: impl Iterator<Item = &'a TypeConversionPolicy>,
    mut copied: impl Iterator<Item = &'a QualifiedName>,
    non_destructible: &HashMap<QualifiedName, ConvertErrorFromCpp>,
    holders: &HashMap<QualifiedName, UndestroyableHolder>,
) -> Option<ConvertErrorFromCpp> {
    let undestroyable =
        |ty: &QualifiedName| non_destructible.contains_key(ty) || holders.contains_key(ty);
    let held = |conversion: &TypeConversionPolicy| match conversion.value_held() {
        Some(Type::Path(path)) => {
            Some(QualifiedName::from_type_path(path)).filter(|ty| undestroyable(ty))
        }
        _ => None,
    };
    let (ty, returned) = returned.find_map(held).map(|ty| (ty, true)).or_else(|| {
        passed
            .find_map(held)
            .or_else(|| copied.find(|ty| undestroyable(ty)).cloned())
            .map(|ty| (ty, false))
    })?;
    if let Some(holder) = holders.get(&ty) {
        return Some(ConvertErrorFromCpp::ValueHoldingUndestroyable {
            ty: holder.cpp.clone(),
            part: holder.part.clone(),
            returned,
        });
    }
    Some(match &non_destructible[&ty] {
        ConvertErrorFromCpp::DestructorInaccessible => ConvertErrorFromCpp::ValueOfUndestroyable {
            ty: ty.to_cpp_name(),
            returned,
        },
        other => other.clone(),
    })
}

/// A pair, standard container or map holding by value a class C++ gives no
/// destructor anyone may call.
struct UndestroyableHolder {
    /// Its C++ spelling.
    cpp: String,
    /// The C++ spelling of the class it holds which C++ may not destroy.
    part: String,
}

/// A holder's name, its C++ spelling and each class it holds by value with
/// that class's C++ spelling.
type HeldParts = (QualifiedName, String, Vec<(QualifiedName, String)>);

/// Each pair, standard container and map which holds by value, directly or
/// through another of them, a class `never_destroyed` names: what the
/// element, member, key and mapped class analyses found it holds. Nothing is
/// inferred for any other template from its arguments.
fn undestroyable_holders(
    apis: &ApiVec<FnPrePhase3>,
    never_destroyed: &HashMap<QualifiedName, ConvertErrorFromCpp>,
) -> HashMap<QualifiedName, UndestroyableHolder> {
    let held: Vec<HeldParts> = apis
        .iter()
        .filter_map(|api| match api {
            Api::ConcreteType {
                name,
                cpp_definition,
                std_container,
                holder_surface,
                ..
            } => {
                let mut parts: Vec<(QualifiedName, String)> = std_container
                    .iter()
                    .flat_map(|facts| facts.parts.iter())
                    .filter_map(|part| part.as_ref().ok())
                    .filter_map(|part| match &**part.ty {
                        Type::Path(path) if path.qself.is_none() => {
                            Some((QualifiedName::from_type_path(path), part.cpp.clone()))
                        }
                        _ => None,
                    })
                    .collect();
                if let Some(HolderSurface::Map { lookup, .. }) = holder_surface {
                    let mut lookup = lookup;
                    if let MapLookup::KeyUnsettled {
                        key,
                        key_cpp,
                        lookup: typed,
                        ..
                    } = lookup
                    {
                        parts.push((key.clone(), key_cpp.clone()));
                        lookup = typed;
                    }
                    if let MapLookup::Typed {
                        value_class: Some(class),
                        value_cpp,
                        ..
                    } = lookup
                    {
                        parts.push((class.clone(), value_cpp.clone()));
                    }
                }
                Some((name.name.clone(), cpp_definition.clone(), parts))
            }
            _ => None,
        })
        .collect();
    let mut holders: HashMap<QualifiedName, UndestroyableHolder> = HashMap::new();
    // To a fixed point: a holder of a holder is one too.
    loop {
        let found: Vec<_> = held
            .iter()
            .filter(|(name, ..)| !holders.contains_key(name))
            .filter_map(|(name, cpp, parts)| {
                parts
                    .iter()
                    .find(|(part, _)| {
                        never_destroyed.contains_key(part) || holders.contains_key(part)
                    })
                    .map(|(part, part_cpp)| {
                        let part = holders
                            .get(part)
                            .map_or_else(|| part_cpp.clone(), |holder| holder.part.clone());
                        (
                            name.clone(),
                            UndestroyableHolder {
                                cpp: cpp.clone(),
                                part,
                            },
                        )
                    })
            })
            .collect();
        if found.is_empty() {
            return holders;
        }
        holders.extend(found);
    }
}
