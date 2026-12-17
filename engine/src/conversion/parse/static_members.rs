// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use syn::{ItemConst, Type};

use crate::{
    conversion::{
        api::{ApiName, StaticMember, UnanalyzedApi},
        convert_error::ErrorContext,
        generated_names,
        type_helpers::strip_const_markers,
        ConvertErrorFromCpp,
    },
    types::{make_ident, QualifiedName},
    ParseCallbackResults,
};

use super::parse_foreign_mod::{analyze_static, refuse_unrepresentable_variable};
use crate::conversion::analysis::field_accessors::{setter_name_clash, withheld_setter_text};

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
pub fn static_member_api(
    generated: &QualifiedName,
    ty: &Type,
    constant: Option<&ItemConst>,
    refusal: Option<ConvertErrorFromCpp>,
    results: &ParseCallbackResults,
) -> Option<UnanalyzedApi> {
    let facts = results.static_data_member(generated)?;
    // As a data member which is not public gets no accessor.
    if !facts.is_public {
        return None;
    }
    let name = ApiName::new_from_qualified_name(QualifiedName::new(
        generated.get_namespace(),
        make_ident(generated_names::companion(
            generated.get_final_item(),
            STATIC_MEMBER_ROLE,
        )),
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
        mutable: !facts.is_const,
        withheld_setter,
    });
    let refuse = |err| UnanalyzedApi::IgnoredItem {
        name: name.clone(),
        err,
        ctx: Some(ErrorContext::new_for_method(
            member.class.get_final_ident(),
            make_ident(&member.cpp_name),
        )),
    };
    if let Some(err) = refusal {
        return Some(refuse(err));
    }
    // bindgen writes a constant for any member whose initializer clang
    // evaluates, so `static inline int n = 3;` arrives as one too; only a
    // `const` member's value is fixed.
    if let Some(constant) = constant.filter(|_| facts.is_const) {
        return Some(UnanalyzedApi::Const {
            name,
            const_item: constant.clone().into(),
            written: false,
            member: Some(member),
        });
    }
    Some(match member_type(ty, facts.is_thread_local, &display) {
        Ok(cpp_ty) => UnanalyzedApi::Static {
            name,
            cpp_ty,
            name_is_cpp_name: true,
            member: Some(member),
        },
        Err(err) => refuse(err),
    })
}

/// The C++ type of a static data member reached through accessors, as
/// [`analyze_static`] answers it for a variable, or why there are none.
///
/// An accessor's C++ names the member, so neither its linkage nor a symbol
/// matters, and it returns a pointer the way any function does.
fn member_type(
    ty: &Type,
    thread_local: bool,
    display: &str,
) -> Result<Option<QualifiedName>, ConvertErrorFromCpp> {
    refuse_unrepresentable_variable(ty, display)?;
    match strip_const_markers(ty) {
        Type::Array(_) => Err(ConvertErrorFromCpp::StaticDataMemberOfArrayType(
            display.to_string(),
        )),
        Type::Ptr(_) if !thread_local => Ok(None),
        _ => analyze_static(None, thread_local, ty, display),
    }
}
