// Copyright 2021 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use indexmap::map::IndexMap as HashMap;

use crate::minisyn::Ident;

use crate::{
    conversion::{
        api::{AnalysisPhase, Api, ApiName, Provenance, SubclassName},
        apivec::ApiVec,
        error_reporter::convert_item_apis,
        generated_names,
        name_index::NameIndex,
        parse::unescaped_keyword,
        ConvertErrorFromCpp,
    },
    types::{
        validate_cpp_spelling_ok_for_cxx, validate_ident_ok_for_cxx, validate_str_ok_for_rust,
        InvalidIdentError, Namespace, NamespaceSpellings, QualifiedName,
    },
};

use super::bridge_type_names::{declares_bridge_type, fixed_bridge_names, BridgeTypeNames};
use super::fun::FnPhase;

/// Do some final checks that the names we've come up with can be represented
/// within cxx, and settle on the name each type will go by inside the bridge
/// mod, whose namespace is flat.
pub fn check_names(
    apis: ApiVec<FnPhase>,
    names: &mut NameIndex,
    namespace_spellings: &NamespaceSpellings,
    utilities: bool,
) -> (ApiVec<FnPhase>, BridgeTypeNames) {
    // If any items have names which can't be represented by cxx,
    // abort. This check should ideally be done at the times we fill in the
    // `name` field of each `api` in the first place, at parse time, though
    // as the `name` field of each API may change during various analysis phases,
    // currently it seems better to do it here to ensure we respect
    // the output of any such changes.
    let mut intermediate = ApiVec::new();
    convert_item_apis(apis, &mut intermediate, |api| {
        refuse_namespaces_reserved_for_bindings(api.name().get_namespace(), utilities)?;
        check_item_name(api, namespace_spellings, utilities)
    });
    finish_check_names(intermediate, names)
}

/// Refuses an item in a namespace whose Rust module would meet one of those
/// the bindings are built from, or a trait of the string utilities.
fn refuse_namespaces_reserved_for_bindings(
    ns: &Namespace,
    utilities: bool,
) -> Result<(), ConvertErrorFromCpp> {
    for (depth, segment) in ns.iter().enumerate() {
        if utilities && generated_names::STRING_UTILITY_TRAITS.contains(&segment) {
            return Err(ConvertErrorFromCpp::InvalidIdent(
                InvalidIdentError::ReservedForStringUtility(segment.to_string()),
            ));
        }
        if segment == "bindgen"
            || segment == "output"
            || segment.starts_with("cxxbridge")
            || (depth == 0 && segment == "root")
        {
            return Err(ConvertErrorFromCpp::InvalidIdent(
                InvalidIdentError::NamespaceReservedForBindings(segment.to_string()),
            ));
        }
    }
    Ok(())
}

fn check_item_name(
    api: Api<FnPhase>,
    namespace_spellings: &NamespaceSpellings,
    utilities: bool,
) -> Result<Box<dyn Iterator<Item = Api<FnPhase>>>, ConvertErrorFromCpp> {
    match api {
        Api::Typedef { ref name, .. }
        | Api::ForwardDeclaration { ref name, .. }
        | Api::OpaqueTypedef { ref name, .. }
        | Api::Enum { ref name, .. }
        | Api::Struct { ref name, .. } => {
            check_type_name(name, namespace_spellings)?;
            let id = name.name.get_final_item();
            if utilities && generated_names::STRING_UTILITY_TRAITS.contains(&id) {
                return Err(ConvertErrorFromCpp::InvalidIdent(
                    InvalidIdentError::ReservedForStringUtility(id.to_string()),
                ));
            }
            Ok(Box::new(std::iter::once(api)))
        }
        Api::Static { ref name, .. } | Api::Const { ref name, .. } => {
            check_value_name_ok_for_cxx(name, namespace_spellings)?;
            refuse_names_reserved_for_generated_ones(name)?;
            Ok(Box::new(std::iter::once(api)))
        }
        Api::Subclass {
            name: SubclassName(ref name),
            ref superclass,
            ..
        } => {
            check_name_ok_for_cxx(&name.name, namespace_spellings)?;
            check_name_ok_for_cxx(superclass, namespace_spellings)?;
            Ok(Box::new(std::iter::once(api)))
        }
        Api::Function {
            ref name, ref fun, ..
        } => {
            // we don't handle function names here because
            // the function analysis does an equivalent check. Instead of just rejecting
            // the function, it creates a wrapper function instead with a more
            // palatable name. That's preferable to rejecting the API entirely.
            check_value_name_ok_for_cxx(name, namespace_spellings)?;
            if matches!(fun.provenance, Provenance::Bindgen) {
                refuse_names_reserved_for_generated_ones(name)?;
            }
            Ok(Box::new(std::iter::once(api)))
        }
        Api::ConcreteType { .. }
        | Api::CType { .. }
        | Api::StringConstructor { .. }
        | Api::RustType { .. }
        | Api::RustSubclassFn { .. }
        | Api::RustFn { .. }
        | Api::SubclassTraitItem { .. }
        | Api::ExternCppType { .. }
        | Api::IgnoredItem { .. } => Ok(Box::new(std::iter::once(api))),
    }
}

/// The part of [`check_names`] after each item's own name is checked.
fn finish_check_names(
    intermediate: ApiVec<FnPhase>,
    names: &mut NameIndex,
) -> (ApiVec<FnPhase>, BridgeTypeNames) {
    // Give each type its own name within the bridge mod, which has a flat
    // namespace - see google/autocxx#486.
    let (bridge_type_names, unnameable) = BridgeTypeNames::new(&intermediate, names);

    // Anything which still shares a bridge name with something else at this
    // point is beyond our renaming, and would make `cxx` fail with "the name
    // is defined multiple times". Say which items collided instead.
    let mut names_found: HashMap<Ident, Vec<String>> = HashMap::new();
    for api in intermediate.iter() {
        if let Some(name) = bridge_name(api, &bridge_type_names) {
            let e = names_found.entry(name).or_default();
            e.push(api.name_info().name.to_string());
        }
    }
    let mut results = ApiVec::new();
    convert_item_apis(intermediate, &mut results, |api| {
        if let Some(e) = unnameable.get(api.name()) {
            return Err(ConvertErrorFromCpp::InvalidIdent(e.clone()));
        }
        if let Some(name) = bridge_name(&api, &bridge_type_names) {
            let symbols_for_this_name = names_found.entry(name).or_default();
            if symbols_for_this_name.len() > 1usize {
                return Err(ConvertErrorFromCpp::DuplicateCxxBridgeName(
                    symbols_for_this_name.clone(),
                ));
            }
        }
        Ok(Box::new(std::iter::once(api)))
    });
    (results, bridge_type_names)
}

/// Whether cxx can represent the name of a type, as C++ and as Rust spell
/// it.
pub fn check_type_name(
    name: &ApiName,
    namespace_spellings: &NamespaceSpellings,
) -> Result<(), ConvertErrorFromCpp> {
    check_name_ok_for_cxx(&name.name, namespace_spellings)?;
    refuse_names_reserved_for_generated_ones(name)?;
    if let Some(cpp_name) = name.cpp_name_if_present() {
        // The C++ name might itself be outer_type::inner_type and thus may
        // have multiple segments.
        validate_all_segments_ok_for_cxx(cpp_name.to_qualified_name().segment_iter())?;
    }
    Ok(())
}

/// Refuses every item in a namespace C++ spells more than one way, whose C++
/// name could not be written. Done as soon as the items are parsed, while each
/// still goes by the name a directive gives it.
pub fn refuse_items_in_ambiguous_namespaces<P: AnalysisPhase + 'static>(
    apis: ApiVec<P>,
    namespace_spellings: &NamespaceSpellings,
) -> ApiVec<P> {
    let mut results = ApiVec::new();
    convert_item_apis(apis, &mut results, |api| {
        let ns = api.name().get_namespace();
        match namespace_spellings.ambiguous(ns) {
            Some(cpp_spellings) => Err(ConvertErrorFromCpp::InvalidIdent(
                InvalidIdentError::AmbiguousNamespace {
                    namespace: ns.to_cpp_path(),
                    cpp_spellings: cpp_spellings.to_vec(),
                },
            )),
            None => Ok(Box::new(std::iter::once(api))),
        }
    });
    results
}

/// The name this API will go by inside the bridge mod, if it declares anything
/// there at all.
fn bridge_name(api: &Api<FnPhase>, bridge_type_names: &BridgeTypeNames) -> Option<Ident> {
    if declares_bridge_type(api) {
        return Some(bridge_type_names.get(api.name()));
    }
    fixed_bridge_names(api)
        .first()
        .map(crate::types::make_ident)
}

/// Refuses an item from C++ named where autocxx names the companions it
/// generates beside a holder, so the two can never meet.
fn refuse_names_reserved_for_generated_ones(name: &ApiName) -> Result<(), ConvertErrorFromCpp> {
    let spelled = name.cpp_name_if_present().map_or_else(
        || name.name.get_final_item(),
        |cpp_name| cpp_name.for_validation(),
    );
    let last = spelled.rsplit("::").next().unwrap_or(spelled);
    if generated_names::is_reserved_for_holder_companions(last) {
        return Err(ConvertErrorFromCpp::InvalidIdent(
            InvalidIdentError::ReservedForGeneratedName(last.to_string()),
        ));
    }
    if generated_names::is_reserved_for_closures(last) {
        return Err(ConvertErrorFromCpp::InvalidIdent(
            InvalidIdentError::ReservedForClosureGlue(last.to_string()),
        ));
    }
    Ok(())
}

/// Whether cxx can represent `name`: its namespace as
/// [`check_namespace_ok_for_cxx`] asks, and its own name as Rust and C++
/// spell it alike in the bridge.
fn check_name_ok_for_cxx(
    name: &QualifiedName,
    namespace_spellings: &NamespaceSpellings,
) -> Result<(), ConvertErrorFromCpp> {
    check_namespace_ok_for_cxx(name.get_namespace(), namespace_spellings)?;
    validate_ident_ok_for_cxx(name.get_final_item()).map_err(ConvertErrorFromCpp::InvalidIdent)
}

/// Whether cxx can represent a function, variable or constant, none of which
/// cxx is given under the Rust name bindgen escaped: a function enters the
/// bridge under a name of autocxx's choosing, if at all, and a variable or
/// constant reaches C++ alone.
fn check_value_name_ok_for_cxx(
    name: &ApiName,
    namespace_spellings: &NamespaceSpellings,
) -> Result<(), ConvertErrorFromCpp> {
    check_namespace_ok_for_cxx(name.name.get_namespace(), namespace_spellings)?;
    check_escaped_spelling_ok_for_cxx(name.name.get_final_item())
}

/// Whether a namespace can be represented: each Rust module as bindgen names
/// it, and each segment of the path cxx is given as C++ writes it. That path is
/// the recorded one, since bindgen has one module name for `_` and `__`.
fn check_namespace_ok_for_cxx(
    ns: &Namespace,
    namespace_spellings: &NamespaceSpellings,
) -> Result<(), ConvertErrorFromCpp> {
    ns.iter()
        .try_for_each(validate_str_ok_for_rust)
        .and_then(|()| {
            namespace_spellings
                .cpp_path(ns)
                .split("::")
                .try_for_each(validate_cpp_spelling_ok_for_cxx)
        })
        .map_err(ConvertErrorFromCpp::InvalidIdent)
}

/// Whether `rust_name` is a name Rust can write and the C++ name bindgen
/// escaped into it one cxx accepts. bindgen's escapes are read back by their
/// rule, which takes `__` for C++'s `_`. A function C++ itself calls `__` is
/// refused with its bridge name.
fn check_escaped_spelling_ok_for_cxx(rust_name: &str) -> Result<(), ConvertErrorFromCpp> {
    validate_str_ok_for_rust(rust_name)
        .and_then(|()| {
            validate_cpp_spelling_ok_for_cxx(
                &unescaped_keyword(rust_name).unwrap_or_else(|| rust_name.to_string()),
            )
        })
        .map_err(ConvertErrorFromCpp::InvalidIdent)
}

fn validate_all_segments_ok_for_cxx<'a>(
    items: impl Iterator<Item = &'a str>,
) -> Result<(), ConvertErrorFromCpp> {
    for seg in items {
        validate_ident_ok_for_cxx(seg).map_err(ConvertErrorFromCpp::InvalidIdent)?;
    }
    Ok(())
}
