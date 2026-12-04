// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! What `iterable!` generates in one block: each range the probe found,
//! accepted or refused against what analysis made of it.

use autocxx_parser::{IncludeCppConfig, UnsafePolicy};
use indexmap::set::IndexSet as HashSet;
use syn::Type;

use super::{
    analysis::{bridge_type_names::BridgeTypeNames, fun::FnKind, fun::FnPhase},
    api::{Api, HolderSurface},
    apivec::ApiVec,
    convert_error::ErrorContextType,
    generated_names,
    iterable_probe::{Discovery, FoundRange},
    ConvertErrorFromCpp,
};
use crate::types::QualifiedName;

/// The integers autocxx gives its own newtypes, as the converted element
/// type names them.
const NEWTYPE_INTEGERS: &[&str] = &[
    "c_schar",
    "c_uchar",
    "c_short",
    "c_ushort",
    "c_int",
    "c_uint",
    "c_long",
    "c_ulong",
    "c_longlong",
    "c_ulonglong",
];

/// The Rust primitives an element may be.
const PRIMITIVES: &[&str] = &[
    "bool", "i8", "u8", "i16", "u16", "i32", "u32", "i64", "u64", "isize", "usize", "f32", "f64",
];

/// One range `iterable!` generates iteration for.
#[derive(Debug)]
pub(crate) struct IterableEntry {
    /// The first request which resolved to this range, as written.
    pub(crate) request: String,
    /// The range.
    pub(crate) range: QualifiedName,
    /// The element type, converted.
    pub(crate) item: Type,
    /// The C++ struct the shims walk the range with, the function starting a
    /// walk and the one taking a step: C++ names, and the bridge's.
    pub(crate) cursor: String,
    pub(crate) iter: String,
    pub(crate) next: String,
    /// The Rust iterator type, beside the range in its namespace's mod.
    pub(crate) iterator: String,
}

/// The ranges `iterable!` generates iteration for in one block, each once.
#[derive(Debug, Default)]
pub(crate) struct Iterables(Vec<IterableEntry>);

impl Iterables {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &IterableEntry> {
        self.0.iter()
    }

    /// The entry for `range`, if iteration is generated for it.
    pub(crate) fn for_range(&self, range: &QualifiedName) -> Option<&IterableEntry> {
        self.0.iter().find(|entry| &entry.range == range)
    }
}

/// A request whose iteration autocxx generates, between garbage collection
/// and [`settle`].
#[derive(Debug)]
struct Generated {
    range: QualifiedName,
    item: Type,
}

/// What became of each request once maps are settled.
#[derive(Debug)]
pub(crate) struct PendingIterables(Vec<(String, Result<Option<Generated>, ConvertErrorFromCpp>)>);

impl PendingIterables {
    /// What garbage collection keeps for these requests: each range autocxx
    /// generates iteration for, and its element.
    pub(crate) fn roots(&self) -> Vec<QualifiedName> {
        self.0
            .iter()
            .filter_map(|(_, outcome)| outcome.as_ref().ok().and_then(Option::as_ref))
            .flat_map(|generated| {
                std::iter::once(generated.range.clone()).chain(element_name(&generated.item))
            })
            .collect()
    }
}

fn element_name(item: &Type) -> Option<QualifiedName> {
    match item {
        Type::Path(typ) if typ.qself.is_none() => Some(QualifiedName::from_type_path(typ)),
        _ => None,
    }
}

/// Decides, before garbage collection, which requests name a type whose own
/// binding already iterates: a `cxx::CxxVector`, an array or a bound map
/// whose `iter` is generated. Those generate nothing and their element is not
/// checked. A map whose `iter` is withheld is refused, saying why.
pub(crate) fn settle_native(
    discoveries: Vec<Discovery>,
    apis: &ApiVec<FnPhase>,
    policy: &UnsafePolicy,
) -> PendingIterables {
    PendingIterables(
        discoveries
            .into_iter()
            .map(|discovery| {
                let request = discovery.request;
                let outcome = match discovery.range {
                    Err(err) => Err(err),
                    Ok(FoundRange::Native) => Ok(None),
                    Ok(FoundRange::Named(range)) => {
                        let map = apis.iter().find_map(|api| match api {
                            Api::ConcreteType {
                                holder_surface: Some(HolderSurface::Map { lookup, .. }),
                                ..
                            } if api.name() == &range => Some(lookup),
                            _ => None,
                        });
                        match map {
                            Some(lookup) => match lookup.operations(policy).1 {
                                Ok(_) => Ok(None),
                                Err(refusal) => {
                                    Err(ConvertErrorFromCpp::IterableNativeIteratorRefused(
                                        request.clone(),
                                        refusal.to_string(),
                                    ))
                                }
                            },
                            None => discovery.item.map(|item| Some(Generated { range, item })),
                        }
                    }
                };
                (request, outcome)
            })
            .collect(),
    )
}

/// Each request, resolved against what survived analysis and garbage
/// collection. A request refused for any reason is an error; two requests
/// resolving to one range generate its iteration once.
pub(crate) fn settle(
    pending: PendingIterables,
    config: &IncludeCppConfig,
    apis: &ApiVec<FnPhase>,
    bridge_type_names: &BridgeTypeNames,
) -> Result<Iterables, ConvertErrorFromCpp> {
    let mut entries: Vec<IterableEntry> = Vec::new();
    for (request, outcome) in pending.0 {
        let Some(Generated { range, item }) = outcome? else {
            continue;
        };
        if entries.iter().any(|entry| entry.range == range) {
            continue;
        }
        if matches!(
            config.unsafe_policy,
            UnsafePolicy::ReferencesWrappedAllFunctionsSafe
        ) {
            return Err(ConvertErrorFromCpp::IterableWrappedReferences(request));
        }
        check_range(&request, &range, apis)?;
        check_element(&request, &item, apis)?;
        check_iter_is_free(&request, &range, apis)?;
        let iterator = generated_names::iterable_companion(range.get_final_item(), "iterator");
        let iterator_name =
            QualifiedName::new(range.get_namespace(), crate::types::make_ident(&iterator));
        if apis.iter().any(|api| api.name() == &iterator_name) {
            return Err(ConvertErrorFromCpp::IterableIteratorNameClash(
                request, iterator,
            ));
        }
        let bridge = bridge_type_names.get(&range).to_string();
        let shim = |role: &str| {
            generated_names::per_bridge(config, &generated_names::iterable_companion(&bridge, role))
        };
        entries.push(IterableEntry {
            cursor: shim("cursor"),
            iter: shim("iter"),
            next: shim("next"),
            iterator,
            request,
            range,
            item,
        });
    }
    Ok(Iterables(entries))
}

fn check_range(
    request: &str,
    range: &QualifiedName,
    apis: &ApiVec<FnPhase>,
) -> Result<(), ConvertErrorFromCpp> {
    match apis.iter().find(|api| api.name() == range) {
        Some(Api::Struct { .. } | Api::OpaqueTypedef { .. } | Api::ConcreteType { .. }) => Ok(()),
        Some(Api::IgnoredItem { err, .. }) => {
            if matches!(err, ConvertErrorFromCpp::NonPublicNestedType) {
                Err(ConvertErrorFromCpp::IterableNonPublic(
                    request.to_string(),
                    "range",
                ))
            } else {
                Err(ConvertErrorFromCpp::IterableRangeNotGenerated(
                    request.to_string(),
                    Box::new(err.clone()),
                ))
            }
        }
        Some(Api::ExternCppType { .. }) => Err(ConvertErrorFromCpp::IterableRangeFromAnotherBlock(
            request.to_string(),
        )),
        Some(Api::ForwardDeclaration { .. }) => Err(ConvertErrorFromCpp::IterableRangeUnsupported(
            request.to_string(),
            "is declared but not defined by the headers this block includes".into(),
        )),
        Some(_) => Err(ConvertErrorFromCpp::IterableRangeUnsupported(
            request.to_string(),
            "is not a class, a typedef of one or a standard library container".into(),
        )),
        None => Err(ConvertErrorFromCpp::IterableNotFound(request.to_string())),
    }
}

/// Whether the element is one a `const T&` handed to Rust may refer to: a
/// class or typedef autocxx binds, `std::string`, `bool`, an integer or a
/// floating-point type.
fn check_element(
    request: &str,
    item: &Type,
    apis: &ApiVec<FnPhase>,
) -> Result<(), ConvertErrorFromCpp> {
    let unsupported = |what: String| {
        Err(ConvertErrorFromCpp::IterableElementUnsupported(
            request.to_string(),
            what,
        ))
    };
    let Some(name) = element_name(item) else {
        return unsupported(match item {
            Type::Ptr(_) => "pointers".into(),
            Type::Array(_) => "arrays".into(),
            _ => quote::ToTokens::to_token_stream(item).to_string(),
        });
    };
    if let Some(api) = apis.iter().find(|api| api.name() == &name) {
        return match api {
            Api::Struct { .. }
            | Api::OpaqueTypedef { .. }
            | Api::ConcreteType { .. }
            | Api::ExternCppType { .. }
            | Api::ForwardDeclaration { .. } => Ok(()),
            Api::Enum { .. } => Err(ConvertErrorFromCpp::IterableElementEnum(
                request.to_string(),
                name.to_cpp_name(),
            )),
            Api::IgnoredItem { err, .. } => {
                if matches!(err, ConvertErrorFromCpp::NonPublicNestedType) {
                    Err(ConvertErrorFromCpp::IterableNonPublic(
                        request.to_string(),
                        "element",
                    ))
                } else {
                    Err(ConvertErrorFromCpp::IterableElementNotGenerated(
                        request.to_string(),
                        Box::new(err.clone()),
                    ))
                }
            }
            _ => unsupported(name.to_cpp_name()),
        };
    }
    let segments: Vec<&str> = name.segment_iter().collect();
    match segments.as_slice() {
        [primitive] if PRIMITIVES.contains(primitive) => Ok(()),
        ["autocxx", newtype] if NEWTYPE_INTEGERS.contains(newtype) => Ok(()),
        ["cxx", "CxxString"] => Ok(()),
        [.., "c_char" | "c_char16_t" | "c_char32_t" | "c_char8_t" | "c_wchar_t"] => {
            unsupported("character types".into())
        }
        _ => unsupported(name.to_cpp_name()),
    }
}

/// Whether the range's Rust binding already has something called `iter`: a
/// method, or the stub standing for one autocxx could not generate.
fn check_iter_is_free(
    request: &str,
    range: &QualifiedName,
    apis: &ApiVec<FnPhase>,
) -> Result<(), ConvertErrorFromCpp> {
    let clashes = apis.iter().any(|api| match api {
        Api::Function { analysis, .. } => {
            matches!(&analysis.kind, FnKind::Method { impl_for, .. } if impl_for == range)
                && analysis.rust_name == "iter"
        }
        Api::IgnoredItem {
            name,
            ctx: Some(ctx),
            ..
        } => {
            name.name.get_namespace() == range.get_namespace()
                && matches!(ctx.get_type(), ErrorContextType::Method { self_ty, method }
                    if self_ty == range.get_final_item() && method == "iter")
        }
        _ => false,
    });
    if clashes {
        Err(ConvertErrorFromCpp::IterableMethodClash(
            request.to_string(),
        ))
    } else {
        Ok(())
    }
}

/// Every element type the generated iteration names, for the C types the
/// generated C++ has to declare.
pub(crate) fn element_names(iterables: &PendingIterables) -> HashSet<QualifiedName> {
    iterables
        .0
        .iter()
        .filter_map(|(_, outcome)| outcome.as_ref().ok().and_then(Option::as_ref))
        .filter_map(|generated| element_name(&generated.item))
        .collect()
}
