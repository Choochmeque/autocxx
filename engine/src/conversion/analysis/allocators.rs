// Copyright 2022 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Code to create functions to alloc and free while unitialized.

use crate::conversion::generated_names;
use autocxx_parser::IncludeCppConfig;
use syn::{parse_quote, punctuated::Punctuated, token::Comma, FnArg, ReturnType};

use crate::{
    conversion::{
        api::{Api, ApiName, FuncToConvert, FunctionFacts, Provenance, TraitSynthesis},
        apivec::ApiVec,
        name_index::{Entry, Kind, NameIndex, Phase},
    },
    minisyn::minisynize_punctuated,
    types::QualifiedName,
};

use super::{
    fun::function_wrapper::{CppFunctionBody, CppFunctionKind},
    pod::PodPhase,
    tdef::instantiable_concrete_types,
};

/// Adds the functions allocating and freeing storage for each type C++ can
/// make one of. Each is filed under `<type>_autocxx_alloc` or
/// `<type>_autocxx_free`, or the first numbered form no other item holds.
pub fn create_alloc_and_frees(
    apis: ApiVec<PodPhase>,
    config: &IncludeCppConfig,
    names: &mut NameIndex,
) -> ApiVec<PodPhase> {
    let instantiable = instantiable_concrete_types(&apis, config);
    names.forget_items();
    names.note_items(apis.iter(), Phase::Allocators);
    apis.into_iter()
        .flat_map(|api| -> Box<dyn Iterator<Item = Api<PodPhase>>> {
            match &api {
                Api::Struct { name, .. } => {
                    Box::new(create_alloc_and_free(&name.name, names).chain(std::iter::once(api)))
                }
                Api::Subclass { name, .. } => {
                    Box::new(create_alloc_and_free(&name.cpp(), names).chain(std::iter::once(api)))
                }
                // A concrete template instantiation the user declared
                // `instantiable!` is an ordinary C++ class which autocxx has
                // given a name of its own, so C++ can allocate and free one.
                // See google/autocxx#723 and `instantiable_concrete_types`,
                // which is where the directive is required and why.
                Api::ConcreteType { name, .. } if instantiable.contains(&name.name) => {
                    Box::new(create_alloc_and_free(&name.name, names).chain(std::iter::once(api)))
                }
                _ => Box::new(std::iter::once(api)),
            }
        })
        .collect()
}

fn create_alloc_and_free(
    ty_name: &QualifiedName,
    names: &mut NameIndex,
) -> impl Iterator<Item = Api<PodPhase>> {
    let typ = ty_name.to_type_path();
    let free_inputs: Punctuated<FnArg, Comma> = parse_quote! {
        arg0: *mut #typ
    };
    let alloc_return: ReturnType = parse_quote! {
        -> *mut #typ
    };
    [
        (
            TraitSynthesis::AllocUninitialized(ty_name.clone()),
            storage_function_name(ty_name, "alloc", names),
            Punctuated::new(),
            alloc_return,
            CppFunctionBody::AllocUninitialized(ty_name.clone()),
        ),
        (
            TraitSynthesis::FreeUninitialized(ty_name.clone()),
            storage_function_name(ty_name, "free", names),
            free_inputs,
            ReturnType::Default,
            CppFunctionBody::FreeUninitialized(ty_name.clone()),
        ),
    ]
    .into_iter()
    .map(
        move |(synthesis, name, inputs, output, cpp_function_body)| {
            let ident = name.get_final_ident();
            let api_name = ApiName::new_from_qualified_name(name);
            Api::Function {
                name: api_name,
                fun: Box::new(FuncToConvert {
                    ident,
                    doc_attrs: Vec::new(),
                    inputs: minisynize_punctuated(inputs),
                    output: output.into(),
                    vis: parse_quote! { pub },
                    original_name: None,
                    self_ty: None,
                    synthesized_this_type: None,
                    synthetic_cpp: Some((cpp_function_body, CppFunctionKind::Function)),
                    add_to_trait: Some(synthesis),
                    provenance: Provenance::SynthesizedOther,
                    variadic: false,
                    omitted_argument_form_of: None,
                    function_type_params: Vec::new(),
                    function_type_return: None,
                    facts: FunctionFacts::default(),
                }),
                analysis: (),
            }
        },
    )
}

/// The key of the function allocating (`label` `alloc`) or freeing (`free`)
/// storage for `ty_name`.
fn storage_function_name(
    ty_name: &QualifiedName,
    label: &str,
    names: &mut NameIndex,
) -> QualifiedName {
    let stem = generated_names::companion(ty_name.get_final_item(), label);
    names.allocate_item(
        ty_name.get_namespace(),
        &stem,
        Entry::generated(Kind::Function, Phase::Allocators),
    )
}
