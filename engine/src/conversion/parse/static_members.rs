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
    types::{make_ident, validate_str_ok_for_rust, QualifiedName},
    vendored_bindgen::callbacks::Visibility,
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
/// after: `<stem>_autocxx_static`.
const STATIC_MEMBER_ROLE: &str = "static";

/// What a member a using-declaration brings into a class is named after:
/// `<class>_autocxx_using_<member>`.
const USING_ROLE: &str = "using";

/// The APIs which present the static data member bindgen generated as
/// `generated` as part of its class and of each class a public
/// using-declaration brings it into. Empty where `generated` is no static data
/// member.
///
/// bindgen generates a member beside its class under a name joining the two,
/// and the API made for that name stays as it is, answering a directive which
/// names it. These answer to the classes instead: an associated constant where
/// C++ fixed the value and `constant` carries it, accessors on the class
/// otherwise - see `analysis::statics` - or the refusal saying why there are
/// none, documented on the class. `refusal` is a reason found already.
///
/// The class's own API is made only for a public member, as C++ code outside
/// the class may name no other. A using-declaration gives the member the access
/// of the section it is written in, whatever the member's access where it is
/// declared, and the importer's accessors name it through the importer.
/// `declared` says which keys other items hold, in any namespace: see
/// [`member_key`].
pub fn static_member_apis(
    generated: &QualifiedName,
    ty: &Type,
    constant: Option<&ItemConst>,
    refusal: Option<&ConvertErrorFromCpp>,
    results: &ParseCallbackResults,
    declared: impl Fn(&QualifiedName) -> bool,
) -> Vec<UnanalyzedApi> {
    let Some(facts) = results.static_data_member(generated) else {
        return Vec::new();
    };
    let member_facts = StaticMemberFacts {
        generated,
        ty,
        constant,
        refusal,
        is_const: facts.is_const,
        is_thread_local: facts.is_thread_local,
    };
    let mut apis = Vec::new();
    if facts.is_public {
        apis.push(member_facts.api_on(
            &facts.class,
            generated,
            &facts.cpp_name,
            results,
            &declared,
        ));
    } else {
        // As a data member which is not public gets no accessor.
        pass_over_non_public_data_member(&facts.class, &facts.cpp_name);
    }
    for (importer, import) in results
        .usings()
        .data_member_importers(&facts.class, &facts.cpp_name)
    {
        if !matches!(import.visibility, Visibility::Public) {
            pass_over_non_public_data_member(importer, &facts.cpp_name);
            continue;
        }
        // Not joined as bindgen joins a class's own: `D_x` importing `m` and
        // `D` importing `x_m` would share a name.
        let stem = QualifiedName::new(
            importer.get_namespace(),
            make_ident(generated_names::companion(
                importer.get_final_item(),
                &format!("{USING_ROLE}_{}", facts.cpp_name),
            )),
        );
        apis.push(member_facts.api_on(importer, &stem, &facts.cpp_name, results, &declared));
    }
    apis
}

/// What bindgen and C++ say of one static data member, whichever class it is
/// presented on.
struct StaticMemberFacts<'a> {
    generated: &'a QualifiedName,
    ty: &'a Type,
    constant: Option<&'a ItemConst>,
    refusal: Option<&'a ConvertErrorFromCpp>,
    is_const: bool,
    is_thread_local: bool,
}

impl StaticMemberFacts<'_> {
    /// The API presenting the member `cpp_name` on `class`, filed under the
    /// [`member_key`] of `stem`.
    fn api_on(
        &self,
        class: &QualifiedName,
        stem: &QualifiedName,
        cpp_name: &str,
        results: &ParseCallbackResults,
        declared: &impl Fn(&QualifiedName) -> bool,
    ) -> UnanalyzedApi {
        let ns = stem.get_namespace();
        let name = ApiName::new_from_qualified_name(QualifiedName::new(
            ns,
            make_ident(member_key(stem.get_final_item(), |candidate| {
                declared(&QualifiedName::new(ns, make_ident(candidate)))
            })),
        ));
        let display = format!("{}::{cpp_name}", class.to_cpp_name());
        // As a data member's: a member function of the setter's name keeps it.
        let withheld_setter =
            setter_name_clash(class, &generated_names::field_setter(cpp_name), results)
                .map(|clash| withheld_setter_text(class, &clash));
        let member = Box::new(StaticMember {
            class: class.clone(),
            cpp_name: cpp_name.to_string(),
            generated: self.generated.clone(),
            ty: Box::new(self.ty.clone().into()),
            mutable: variable_is_mutable(self.is_const),
            withheld_setter,
            rust_name: member_rust_name(class, cpp_name, results),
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
        if let Some(err) = self.refusal {
            return refuse(err.clone());
        }
        // bindgen writes a constant only for a `const` member.
        if let Some(constant) = self.constant {
            return UnanalyzedApi::Const {
                name,
                const_item: constant.clone().into(),
                written: false,
                member: Some(member),
            };
        }
        match member_type(
            self.ty,
            self.is_thread_local,
            variable_is_mutable(self.is_const),
            &display,
        ) {
            Ok((cpp_ty, reach)) => UnanalyzedApi::Static {
                name,
                cpp_ty,
                name_is_cpp_name: true,
                member: Some(member),
                reach,
            },
            Err(err) => refuse(err),
        }
    }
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
) -> Result<(Option<QualifiedName>, VariableReach), ConvertErrorFromCpp> {
    refuse_unrepresentable_variable(ty, display)?;
    let facts = StaticFacts {
        thread_local,
        mutable,
        hidden_elsewhere: false,
    };
    match strip_const_markers(ty) {
        Type::Array(_) => Err(ConvertErrorFromCpp::StaticDataMemberOfArrayType(
            display.to_string(),
        )),
        Type::Ptr(_) if !thread_local => Ok((None, VariableReach::Symbol)),
        _ => analyze_static(None, facts, ty, display),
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
    let display = format!("{}::{}", class.to_cpp_name(), member.cpp_name);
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
