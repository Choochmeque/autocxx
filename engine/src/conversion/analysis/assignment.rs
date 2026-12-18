// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! A method for each `operator=` a class declares, `operator_assign`.

use autocxx_parser::IncludeCppConfig;
use syn::parse_quote;

use crate::{
    conversion::{
        api::{
            Api, ApiName, CppVisibility, DeclaredAssignmentOperator, FuncToConvert, NestedCppNames,
            Provenance,
        },
        apivec::ApiVec,
        generated_names, CppOriginalName,
    },
    parse_callbacks::ASSIGNMENT_RUST_NAME,
    types::{make_ident, QualifiedName},
    vendored_bindgen::callbacks::MethodKind as CppMethodKind,
};

use super::{
    fun::function_wrapper::{CppFunctionBody, CppFunctionKind},
    pod::{PodAnalysis, PodPhase},
};

/// What the API carrying an assignment is filed under, after its class and
/// the method's name.
const ASSIGNMENT_ROLE: &str = "assignment";

/// Add a method for each public `operator=` of a class the directives name.
/// The function analysis decides it as any other method: a deleted one is
/// refused, as is one declared `= default`.
pub fn add_assignment_operators(
    mut apis: ApiVec<PodPhase>,
    config: &IncludeCppConfig,
) -> ApiVec<PodPhase> {
    let nested_cpp_names = NestedCppNames::new(config, apis.iter().map(Api::name_info));
    let mut assignments = ApiVec::new();
    for api in apis.iter() {
        let Api::Struct {
            name,
            details,
            analysis: PodAnalysis {
                num_generics: 0, ..
            },
        } = api
        else {
            continue;
        };
        // As for any method, a class generated only because something else
        // mentioned it gets none.
        if !nested_cpp_names.is_on_allowlist(&name.name) {
            continue;
        }
        let public = details
            .assignment_operators
            .iter()
            .filter(|operator| matches!(operator.visibility, CppVisibility::Public));
        for (index, operator) in public.enumerate() {
            assignments.push(assignment(&name.name, index, operator));
        }
    }
    apis.append(&mut assignments);
    apis
}

/// The `index`th public `operator=` of `class`, as a method whose shim calls
/// it through a pointer to member.
fn assignment(
    class: &QualifiedName,
    index: usize,
    operator: &DeclaredAssignmentOperator,
) -> Api<PodPhase> {
    let stem = generated_names::companion(
        &generated_names::member_item(class.get_final_item(), ASSIGNMENT_RUST_NAME),
        ASSIGNMENT_ROLE,
    );
    let api_ident = if index == 0 {
        make_ident(&stem)
    } else {
        make_ident(generated_names::numbered(&stem, index))
    };
    let api_name = QualifiedName::new(class.get_namespace(), api_ident.clone());
    let doc: syn::Attribute = parse_quote! {
        #[doc = "Assigns the argument to this object through the `operator=` C++ declares for its type."]
    };
    Api::Function {
        name: ApiName::new_from_qualified_name_and_cpp_name(
            api_name,
            Some(CppOriginalName::of_assignment()),
        ),
        fun: Box::new(FuncToConvert {
            provenance: Provenance::SynthesizedOther,
            ident: api_ident,
            doc_attrs: vec![doc.into()],
            inputs: operator.inputs.clone(),
            variadic: false,
            output: operator.output.clone(),
            vis: parse_quote! { pub },
            // The pointer to member dispatches as C++ would; no Rust subclass
            // overrides it.
            virtualness: None,
            cpp_vis: CppVisibility::Public,
            special_member: None,
            method_kind: Some(CppMethodKind::Normal),
            original_name: None,
            self_ty: Some(class.clone()),
            synthesized_this_type: None,
            add_to_trait: None,
            synthetic_cpp: Some((
                CppFunctionBody::Assignment {
                    class: class.clone(),
                    signature: None,
                },
                CppFunctionKind::Method,
            )),
            is_deleted: operator.explicitness,
            deprecation: None,
            ref_qualifier: operator.ref_qualifier,
            exception_specification: operator.exception_specification,
            explicit_object: operator.explicit_object,
            is_consteval: operator.is_consteval,
            is_volatile: operator.is_volatile,
            is_final: false,
            conversion_target: None,
            is_call_operator: false,
            operator: None,
            default_calling_convention: operator.default_calling_convention,
            defaulted_parameters: 0,
            omitted_argument_form_of: None,
            cpp_param_names: Vec::new(),
            function_type_params: Vec::new(),
            function_type_return: None,
        }),
        analysis: (),
    }
}
