// Copyright 2020 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

mod anonymous_namespaces;
mod extern_fun_signatures;
mod function_signatures;
mod identity;
mod opaque_constants;
mod parse_bindgen;
mod parse_foreign_mod;
mod ref_qualifier;
mod shadowed_types;
mod specializations;
mod static_members;
mod variable_names;

pub use anonymous_namespaces::{hoist_anonymous_namespaces, Hoisted, Unbound};
pub use function_signatures::{
    buried_restrict_part, closure_referent, is_scalar as is_signature_scalar,
    read_and_strip_function_signatures, uncarried_part, FunctionPointerKind, FunctionSignature,
    FunctionSignatures, ParamSignature, Passing, SignatureShape, SignatureTypeKind,
    UnsupportedSignature, UNCARRIED_REASON,
};
pub use identity::{identity_of, IdentityFacts, InstantiationIdentity, WrittenIdentities};
pub use opaque_constants::OpaqueTypedConstants;
pub(crate) use parse_bindgen::{bindgen_spelling, flattened_name_note, unescaped_keyword};
pub use parse_bindgen::{escaped_variable_spelling, ParseBindgen, ParsedItems};
pub use ref_qualifier::CppRefQualifier;
pub use shadowed_types::find_shadowed_types;
pub use specializations::{
    cpp_name_parts, items_for_analysis, marker_argument_type, strip_specialization_markers,
    TemplateFacts,
};
pub use static_members::{add_instantiation_static_members, member_setter_key};
pub use variable_names::name_variables;
