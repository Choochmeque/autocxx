// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use crate::conversion::refusal::Note;
use syn::{ItemConst, Type};

use autocxx_parser::IncludeCppConfig;

use crate::{
    conversion::{
        access::pass_over_non_public_data_member,
        analysis::{
            fun::instantiated_template,
            tdef::{instantiable_concrete_types, TypedefAnalysis},
        },
        api::{AnalysisPhase, Api, ApiName, StaticMember, UnanalyzedApi, VariableReach},
        apivec::ApiVec,
        convert_error::ErrorContext,
        generated_names, name_index,
        type_helpers::strip_const_markers,
        ConvertErrorFromCpp,
    },
    parse_callbacks::TemplateStaticDataMember,
    types::{make_ident, validate_str_ok_for_rust, AnonymousNamespaces, QualifiedName},
    ParseCallbackResults,
};

use super::function_signatures::contains_marker;
use super::parse_foreign_mod::{
    analyze_static, refuse_unrepresentable_variable, variable_is_mutable, StaticFacts,
};
use crate::conversion::analysis::field_accessors::{
    has_member, setter_name_clash, withheld_setter_text,
};

/// What the API presenting a static data member as part of its class is named
/// after: `<generated>_autocxx_static`.
const STATIC_MEMBER_ROLE: &str = "static";

/// The API which presents the static data member bindgen generated as
/// `generated` as part of its class, or `None` where `generated` is no static
/// data member, or one C++ code outside its class may not name.
///
/// bindgen generates a member beside its class under a name joining the two,
/// and the API made for that name stays as it is, answering a directive which
/// names it. This one answers to the class instead: an associated constant
/// where C++ fixed the value and `constant` carries it, accessors on the class
/// otherwise - see `analysis::statics` - or the refusal saying why there are
/// none, documented on the class. `refusal` is a reason found already.
/// `declared` says which keys other items of the namespace hold: see
/// [`member_key`].
pub fn static_member_api(
    generated: &QualifiedName,
    ty: &Type,
    constant: Option<&ItemConst>,
    refusal: Option<ConvertErrorFromCpp>,
    results: &ParseCallbackResults,
    declared: impl Fn(&str) -> bool,
) -> Option<UnanalyzedApi> {
    let facts = results.static_data_member(generated)?;
    // As a data member which is not public gets no accessor.
    if !facts.is_public {
        pass_over_non_public_data_member(&facts.class, &facts.cpp_name);
        return None;
    }
    let name = ApiName::new_from_qualified_name(QualifiedName::new(
        generated.get_namespace(),
        make_ident(member_key(generated.get_final_item(), declared)),
    ));
    let display = format!(
        "{}::{}",
        facts.class.to_cpp_name_for_diagnostics(),
        facts.cpp_name
    );
    // As a data member's: a member function of the setter's name keeps it.
    let withheld_setter = setter_name_clash(
        &facts.class,
        &generated_names::field_setter(&facts.cpp_name),
        results,
    )
    .map(|clash| withheld_setter_text(&facts.class, &clash));
    let member = Box::new(StaticMember {
        class: facts.class.clone(),
        cpp_name: facts.cpp_name.clone(),
        generated: generated.clone(),
        ty: Box::new(ty.clone().into()),
        mutable: variable_is_mutable(facts.is_const),
        withheld_setter,
        rust_name: member_rust_name(&facts.class, &facts.cpp_name, results),
        specializable: false,
    });
    let refuse = |err| UnanalyzedApi::IgnoredItem {
        name: name.clone(),
        err,
        note: Note::Stub(ErrorContext::new_for_method(
            member.class.get_final_ident(),
            make_ident(&member.cpp_name),
        )),
    };
    if let Some(err) = refusal {
        return Some(refuse(err));
    }
    // bindgen writes a constant only for a `const` member.
    if let Some(constant) = constant {
        return Some(UnanalyzedApi::Const {
            name,
            const_item: constant.clone().into(),
            written: false,
            member: Some(member),
        });
    }
    Some(
        match member_type(
            ty,
            facts.is_thread_local,
            variable_is_mutable(facts.is_const),
            &display,
            results.anonymous_namespaces(),
        ) {
            Ok((cpp_ty, reach)) => UnanalyzedApi::Static {
                name,
                cpp_ty,
                name_is_cpp_name: true,
                member: Some(member),
                reach,
            },
            Err(err) => refuse(err),
        },
    )
}

/// The key of the API presenting the static data member bindgen generated as
/// `generated`: the first form of `<generated>_autocxx_static` which, with
/// its setter's key [`member_setter_key`], no other item holds by `declared`.
pub fn member_key(generated: &str, declared: impl Fn(&str) -> bool) -> String {
    let stem = generated_names::companion(generated, STATIC_MEMBER_ROLE);
    name_index::first_free(&stem, 0, |candidate| {
        declared(candidate) || declared(&member_setter_key(candidate))
    })
    .0
}

/// The key of the API carrying the setter of the static data member whose
/// own API is filed under `member_key`.
pub fn member_setter_key(member_key: &str) -> String {
    format!("{member_key}_setter")
}

/// The Rust name of the associated constant or getter of `class`'s member
/// `cpp_name`: its own, or for a Rust keyword, the name with `_` appended as a
/// method's is, numbered where that is the name of another member of `class`.
fn member_rust_name(
    class: &QualifiedName,
    cpp_name: &str,
    results: &ParseCallbackResults,
) -> String {
    if validate_str_ok_for_rust(cpp_name).is_ok() {
        return cpp_name.to_string();
    }
    let escape = format!("{cpp_name}_");
    let mut name = escape.clone();
    let mut n = 0;
    while has_member(class, &name, results) {
        n += 1;
        name = format!("{escape}{n}");
    }
    name
}

/// The C++ type of a static data member reached through accessors, as
/// [`analyze_static`] answers it for a variable, or why there are none.
///
/// An accessor's C++ names the member, so neither its linkage nor a symbol
/// matters, and it returns a pointer the way any function does.
fn member_type(
    ty: &Type,
    thread_local: bool,
    mutable: bool,
    display: &str,
    anonymous: &AnonymousNamespaces,
) -> Result<(Option<QualifiedName>, VariableReach), ConvertErrorFromCpp> {
    refuse_unrepresentable_variable(ty, display, anonymous)?;
    let facts = StaticFacts {
        thread_local,
        mutable,
        in_anonymous_namespace: false,
        hidden_elsewhere: false,
    };
    match strip_const_markers(ty) {
        Type::Array(_) => Err(ConvertErrorFromCpp::StaticDataMemberOfArrayType(
            display.to_string(),
        )),
        Type::Ptr(_) if !thread_local => Ok((None, VariableReach::Symbol)),
        _ => analyze_static(None, facts, ty, display, anonymous),
    }
}

/// Add the static data members of the class template each `instantiable!`
/// instantiation instantiates, as members of the instantiation: bindgen
/// generates none of them, there being one variable for each instantiation.
///
/// They are the primary template's, on the terms the instantiation's member
/// functions are: the directive is the user's word that the instantiation has
/// them, and the C++ naming one it lacks does not compile.
pub fn add_instantiation_static_members<P: AnalysisPhase<TypedefAnalysis = TypedefAnalysis>>(
    mut apis: ApiVec<P>,
    config: &IncludeCppConfig,
    results: &ParseCallbackResults,
) -> ApiVec<P> {
    let instantiable = instantiable_concrete_types(&apis, config);
    let mut added = ApiVec::new();
    for api in apis.iter() {
        let Api::ConcreteType {
            name,
            rs_definition,
            cpp_definition,
            holder_surface: None,
            ..
        } = api
        else {
            continue;
        };
        if !instantiable.contains(&name.name) {
            continue;
        }
        let Some(template) = instantiated_template(rs_definition.as_deref(), cpp_definition) else {
            continue;
        };
        for member in results.template_static_data_members(&template) {
            if !member.is_public {
                pass_over_non_public_data_member(&name.name, &member.cpp_name);
                continue;
            }
            let declared = |key: &QualifiedName| apis.iter().any(|api| api.name() == key);
            added.push(instantiation_static_member(
                &name.name, &template, member, results, &declared,
            ));
        }
    }
    apis.append(&mut added);
    apis
}

/// The API presenting one static data member of `template` as a member of
/// its instantiation `class`, or the refusal saying why there is none.
fn instantiation_static_member<P: AnalysisPhase>(
    class: &QualifiedName,
    template: &QualifiedName,
    member: &TemplateStaticDataMember,
    results: &ParseCallbackResults,
    declared: &dyn Fn(&QualifiedName) -> bool,
) -> Api<P> {
    // Named as bindgen would have named a member of a class of the
    // instantiation's name.
    let generated = QualifiedName::new(
        class.get_namespace(),
        make_ident(format!("{}_{}", class.get_final_item(), member.cpp_name)),
    );
    let name = ApiName::new_from_qualified_name(QualifiedName::new(
        class.get_namespace(),
        make_ident(member_key(generated.get_final_item(), |candidate| {
            declared(&QualifiedName::new(
                class.get_namespace(),
                make_ident(candidate),
            ))
        })),
    ));
    let display = format!(
        "{}::{}",
        class.to_cpp_name_for_diagnostics(),
        member.cpp_name
    );
    let result = member
        .ty
        .as_ref()
        .ok_or_else(|| {
            ConvertErrorFromCpp::TemplateStaticDataMemberOfDependentType(display.clone())
        })
        .and_then(|ty| {
            if contains_marker(ty) {
                Err(
                    ConvertErrorFromCpp::TemplateStaticDataMemberOfFunctionPointerType(
                        display.clone(),
                    ),
                )
            } else {
                Ok(ty)
            }
        })
        .and_then(|ty| {
            Ok((
                ty,
                member_type(
                    ty,
                    member.is_thread_local,
                    variable_is_mutable(member.is_const),
                    &display,
                    results.anonymous_namespaces(),
                )?,
            ))
        });
    match result {
        Ok((ty, (cpp_ty, reach))) => Api::Static {
            name,
            cpp_ty,
            name_is_cpp_name: true,
            reach,
            member: Some(Box::new(StaticMember {
                class: class.clone(),
                cpp_name: member.cpp_name.clone(),
                generated,
                ty: Box::new(ty.clone().into()),
                mutable: variable_is_mutable(member.is_const),
                // The template's members are the instantiation's.
                withheld_setter: setter_name_clash(
                    template,
                    &generated_names::field_setter(&member.cpp_name),
                    results,
                )
                .map(|clash| withheld_setter_text(class, &clash)),
                rust_name: member_rust_name(template, &member.cpp_name, results),
                specializable: true,
            })),
        },
        Err(err) => Api::IgnoredItem {
            name,
            err,
            note: Note::Stub(ErrorContext::new_for_method(
                class.get_final_ident(),
                make_ident(&member.cpp_name),
            )),
        },
    }
}
