// Copyright 2022 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Code to create functions to alloc and free while unitialized.

use crate::conversion::calling_convention::CallingConvention;
use crate::conversion::generated_names;
use autocxx_parser::IncludeCppConfig;
use syn::{parse_quote, punctuated::Punctuated, token::Comma, FnArg, ReturnType};

use crate::{
    conversion::{
        api::{Api, ApiName, CppVisibility, FuncToConvert, Provenance, TraitSynthesis},
        apivec::ApiVec,
        parse::CppRefQualifier,
    },
    minisyn::minisynize_punctuated,
    types::{make_ident, QualifiedName},
};

use super::{
    fun::function_wrapper::{CppFunctionBody, CppFunctionKind},
    pod::PodPhase,
    tdef::instantiable_concrete_types,
};
use crate::vendored_bindgen::callbacks::ExceptionSpecification;

pub fn create_alloc_and_frees(
    apis: ApiVec<PodPhase>,
    config: &IncludeCppConfig,
) -> ApiVec<PodPhase> {
    let instantiable = instantiable_concrete_types(&apis, config);
    apis.into_iter()
        .flat_map(|api| -> Box<dyn Iterator<Item = Api<PodPhase>>> {
            match &api {
                Api::Struct { name, .. } => {
                    Box::new(create_alloc_and_free(&name.name).chain(std::iter::once(api)))
                }
                Api::Subclass { name, .. } => {
                    Box::new(create_alloc_and_free(&name.cpp()).chain(std::iter::once(api)))
                }
                // A concrete template instantiation the user declared
                // `instantiable!` is an ordinary C++ class which autocxx has
                // given a name of its own, so C++ can allocate and free one.
                // See google/autocxx#723 and `instantiable_concrete_types`,
                // which is where the directive is required and why.
                Api::ConcreteType { name, .. } if instantiable.contains(&name.name) => {
                    Box::new(create_alloc_and_free(&name.name).chain(std::iter::once(api)))
                }
                _ => Box::new(std::iter::once(api)),
            }
        })
        .collect()
}

fn create_alloc_and_free(ty_name: &QualifiedName) -> impl Iterator<Item = Api<PodPhase>> {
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
            get_alloc_name(ty_name),
            Punctuated::new(),
            alloc_return,
            CppFunctionBody::AllocUninitialized(ty_name.clone()),
        ),
        (
            TraitSynthesis::FreeUninitialized(ty_name.clone()),
            get_free_name(ty_name),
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
                    virtualness: None,
                    cpp_vis: CppVisibility::Public,
                    special_member: None,
                    method_kind: None,
                    original_name: None,
                    self_ty: None,
                    synthesized_this_type: None,
                    synthetic_cpp: Some((cpp_function_body, CppFunctionKind::Function)),
                    add_to_trait: Some(synthesis),
                    is_deleted: None,
                    deprecation: None,
                    provenance: Provenance::SynthesizedOther,
                    variadic: false,
                    ref_qualifier: CppRefQualifier::None,
                    exception_specification: ExceptionSpecification::None,
                    explicit_object: false,
                    is_consteval: false,
                    is_volatile: false,
                    is_final: false,
                    conversion_target: None,
                    is_call_operator: false,
                    operator: None,
                    calling_convention: CallingConvention::Default,
                    defaulted_parameters: 0,
                    omitted_argument_form_of: None,
                    cpp_param_names: Vec::new(),
                    function_type_params: Vec::new(),
                    function_type_return: None,
                }),
                analysis: (),
            }
        },
    )
}

pub fn get_alloc_name(ty_name: &QualifiedName) -> QualifiedName {
    get_name(ty_name, "alloc")
}

pub fn get_free_name(ty_name: &QualifiedName) -> QualifiedName {
    get_name(ty_name, "free")
}

fn get_name(ty_name: &QualifiedName, label: &str) -> QualifiedName {
    let name = generated_names::companion(ty_name.get_final_item(), label);
    let name_id = make_ident(name);
    QualifiedName::new(ty_name.get_namespace(), name_id)
}
