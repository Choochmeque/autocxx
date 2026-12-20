// Copyright 2022 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use crate::conversion::calling_convention::CallingConvention;
use crate::conversion::generated_names;
use crate::minisyn::FnArg;
use quote::quote;
use syn::parse_quote;

use crate::{
    conversion::{
        api::{Api, ApiName, CastMutability, Provenance, TraitSynthesis},
        apivec::ApiVec,
        name_index::{Entry, Kind, NameIndex, Phase},
        parse::CppRefQualifier,
    },
    types::QualifiedName,
};

/// If A is a base of B, we might want to be able to cast from
/// &B to &A, or from Pin<&mut A> to &B, or from Pin<&mut A> to &B.
/// The first is OK; the others turn out to be hard due to all
/// the Pin stuff. For now therefore, we simply don't allow them.
/// But the related code may be useful in future so I'm keeping it around.
const SUPPORT_MUTABLE_CASTS: bool = false;

use super::{
    fun::function_wrapper::{CppFunctionBody, CppFunctionKind},
    pod::{PodAnalysis, PodPhase},
};
use crate::vendored_bindgen::callbacks::ExceptionSpecification;

/// Adds the casts from each class to its bases. Two bases may share a final
/// name, from different namespaces; the second cast to one is numbered.
pub fn add_casts(apis: ApiVec<PodPhase>, names: &mut NameIndex) -> ApiVec<PodPhase> {
    names.forget_items();
    names.note_items(apis.iter(), Phase::Casts);
    let mut results = ApiVec::new();
    for api in apis.into_iter() {
        if let Api::Struct {
            ref name,
            ref analysis,
            ..
        } = api
        {
            for (base, mutable) in create_casts(analysis) {
                results.push(create_cast(&name.name, base, mutable, names));
            }
        }
        results.push(api);
    }
    results
}

fn create_casts(
    analysis: &PodAnalysis,
) -> impl Iterator<Item = (&QualifiedName, CastMutability)> + '_ {
    // Create casts only to base classes which are on the allowlist
    // because otherwise we won't know for sure whether they're abstract or not.
    analysis
        .castable_bases
        .iter()
        .flat_map(|base| cast_types().map(move |mutable| (base, mutable)))
}

/// Iterate through the types of cast we should make.
fn cast_types() -> impl Iterator<Item = CastMutability> {
    if SUPPORT_MUTABLE_CASTS {
        vec![
            CastMutability::ConstToConst,
            CastMutability::MutToConst,
            CastMutability::MutToMut,
        ]
        .into_iter()
    } else {
        vec![CastMutability::ConstToConst].into_iter()
    }
}

fn create_cast(
    from: &QualifiedName,
    to: &QualifiedName,
    mutable: CastMutability,
    names: &mut NameIndex,
) -> Api<PodPhase> {
    let name = name_for_cast(from, to, mutable, names);
    let ident = name.get_final_ident();
    let from_typ = from.to_type_path();
    let to_typ = to.to_type_path();
    let return_mutability = match mutable {
        CastMutability::ConstToConst | CastMutability::MutToConst => quote! { const },
        CastMutability::MutToMut => quote! { mut },
    };
    let param_mutability = match mutable {
        CastMutability::ConstToConst => quote! { const },
        CastMutability::MutToConst | CastMutability::MutToMut => quote! { mut },
    };
    let fnarg: FnArg = parse_quote! {
        this: * #param_mutability #from_typ
    };
    Api::Function {
        name: ApiName::new_from_qualified_name(name),
        fun: Box::new(crate::conversion::api::FuncToConvert {
            ident,
            doc_attrs: Vec::new(),
            inputs: std::iter::once(fnarg).collect(),
            output: parse_quote! {
                -> __bindgen_marker_Reference < * #return_mutability #to_typ >
            },
            vis: parse_quote! { pub },
            virtualness: None,
            cpp_vis: crate::conversion::api::CppVisibility::Public,
            special_member: None,
            method_kind: None,
            original_name: None,
            self_ty: Some(from.clone()),
            synthesized_this_type: None,
            add_to_trait: Some(TraitSynthesis::Cast {
                to_type: to.clone(),
                mutable,
            }),
            synthetic_cpp: Some((CppFunctionBody::Cast, CppFunctionKind::Function)),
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
}

fn name_for_cast(
    from: &QualifiedName,
    to: &QualifiedName,
    mutable: CastMutability,
    names: &mut NameIndex,
) -> QualifiedName {
    let suffix = match mutable {
        CastMutability::ConstToConst => "",
        CastMutability::MutToConst => "_to_const",
        CastMutability::MutToMut => "_mut",
    };
    // Only the bridge declares a cast under this name, so a numbered one
    // needs no note.
    let stem = generated_names::cast(from.get_final_item(), to.get_final_item(), suffix);
    let entry = Entry::generated(Kind::Function, Phase::Casts);
    names.allocate_item(from.get_namespace(), &stem, entry)
}
