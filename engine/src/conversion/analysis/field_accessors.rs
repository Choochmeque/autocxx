// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use crate::attributes::AttributeFacts;
use crate::conversion::generated_names;
use crate::conversion::refusal::Note;
use crate::vendored_bindgen::callbacks::MethodKind as CppMethodKind;
use autocxx_parser::IncludeCppConfig;
use indexmap::map::IndexMap as HashMap;
use indexmap::set::IndexSet as HashSet;
use syn::{parse_quote, Field, Type};

use crate::{
    conversion::{
        access::pass_over_non_public_data_member,
        api::{
            Api, ApiName, FuncToConvert, FunctionFacts, NestedCppNames, Provenance, StructDetails,
            TypeKind,
        },
        apivec::ApiVec,
        class_graph::{Answer, ClassGraph, Inheritance},
        convert_error::{ErrorContext, UnrepresentableMember},
        name_index::{Entry, Kind, NameIndex, Phase},
        parse::FunctionSignatures,
        type_helpers::{
            is_pointer_like, nullptr_target, strip_const_markers, strip_layout_markers,
            strip_qualifier_markers,
        },
        using_index::DataMemberImport,
        ConvertErrorFromCpp, CppOriginalName,
    },
    known_types::known_types,
    minisyn::{Attribute, FnArg, ReturnType},
    parse_callbacks::DataMember,
    types::{make_ident, QualifiedName},
    vendored_bindgen::callbacks::Visibility,
    ParseCallbackResults,
};

use super::{
    cv_policy::{self, CvPosition, CvRefusal, CvShape, Decision, Object, RustForm},
    fun::function_wrapper::{CppFunctionBody, CppFunctionKind},
    pod::{pod_safe_types, FieldInfo, PodAnalysis, PodPhase},
    type_converter::{self, TypeConverter},
};

/// What we append to the name bindgen gave a field to name the API which
/// carries its accessor.
///
/// The accessor cannot be filed under the name bindgen would have given such a
/// method - `Bob_b` is already taken whenever C++ declares both a field `b` and
/// a method `b()`, and two APIs of one name destroy each other. Only this API
/// name carries the suffix; the method the user calls is named from the field,
/// and the overload machinery settles it if the class has a method of that name
/// too.
const ACCESSOR_ROLE: &str = "field";

/// As [`ACCESSOR_ROLE`], for the API carrying a member's setter.
const SETTER_ROLE: &str = "field_setter";

/// Give every public data member of a generated non-POD type a getter, so that
/// Rust can read a field of a type it is not allowed to see the layout of.
///
/// A member C++ assigns by storing a value gets a setter `set_<member>` too,
/// unless the class already has something of that name; see [`setter_type`]
/// and [`setter_name_clash`].
///
/// A non-POD type reaches Rust as an opaque struct with private contents
/// (`codegen_rs::non_pod_struct`), deliberately: Rust must not be told offsets
/// C++ owns. That left no way at all to read a member, and the documented
/// workaround was to write the getter in C++ by hand - which is exactly what
/// this synthesizes, one per member, through the same wrapper machinery any
/// other method goes through. See google/autocxx#53.
///
/// POD types get nothing here for their own members: their fields are already
/// Rust fields. A class, POD or not, also gets accessors for each member of a
/// base which a public using-declaration makes public in it and which is not
/// public in the base; see [`imported_accessor_for`].
///
/// Two kinds of member are passed over rather than refused, because there is
/// nothing to hang a refusal on:
///
/// * a bitfield, which has no field of its own in the struct bindgen emitted
///   and no reported type either, so nothing says what a getter would return.
///   `denote_data_member` reports facts about it - its width, whether it is
///   `const` or `volatile` - but not a type, and the volatile case is answered
///   by refusing the class POD status rather than by a refusal here.
/// * a member of an anonymous union or struct, which bindgen neither names nor
///   generates a field for; the member is reported with no name at all.
///
/// A class template gets nothing either, refusals included: its methods are
/// turned down as a class (`MethodOfGenericType`), and a refusal filed against
/// one would put a documentation stub in an `impl` block for a type which
/// needs its arguments written out.
///
/// Two things C++ can say about a member are invisible here, because bindgen
/// reports neither and Rust has no way to write either.
///
/// A `mutable` member is one C++ may write through a `const` receiver, so a
/// borrowed accessor for one hands Rust a shared reference to something which
/// changes underneath it. That is the standing hazard of every reference
/// autocxx returns from C++, stated in the book, rather than a new one; it is
/// the reason a borrowed accessor is not to be assumed safer than a by-value
/// one.
///
/// A `volatile` member gets a by-value getter like any other, and that getter
/// is honest: its body is `obj.member`, and reading a `volatile` glvalue is a
/// volatile access in C++, so the read happens once per call in the generated
/// C++ and Rust receives the copy. Only the borrowed shape is refused
/// (`UnrepresentableMember::Volatile`), because it would leave the reading to
/// Rust - and because the `const T&` it returns will not bind to a
/// `const volatile T` anyway.
pub fn add_field_accessors(
    apis: ApiVec<PodPhase>,
    config: &IncludeCppConfig,
    parse_callback_results: &ParseCallbackResults,
    function_signatures: &FunctionSignatures,
    names: &mut NameIndex,
) -> ApiVec<PodPhase> {
    let nested_cpp_names = NestedCppNames::new(config, apis.iter().map(Api::name_info));
    let facts = AccessorFacts {
        types: TypeFacts {
            pod_safe: pod_safe_types(&apis),
            enums: apis
                .iter()
                .filter(|api| matches!(api, Api::Enum { .. }))
                .map(|api| api.name().clone())
                .collect(),
            nameable: nameable_types(&apis, &nested_cpp_names),
            alias_targets: TypeConverter::find_alias_targets(&apis),
        },
        function_signatures,
        parse_callback_results,
    };
    names.forget_items();
    names.note_items(apis.iter(), Phase::Accessors);
    let graph = ClassGraph::of(&apis);
    let structs: HashMap<&QualifiedName, (&StructDetails, &PodAnalysis)> = apis
        .iter()
        .filter_map(|api| match api {
            Api::Struct {
                name,
                details,
                analysis,
            } => Some((&name.name, (details.as_ref(), analysis))),
            _ => None,
        })
        .collect();
    let mut accessors = ApiVec::new();
    let mut push = |(getter, setter): (Api<PodPhase>, Option<Api<PodPhase>>)| {
        accessors.push(getter);
        if let Some(setter) = setter {
            accessors.push(setter);
        }
    };
    for api in apis.iter() {
        let Api::Struct {
            name,
            details,
            analysis: analysis @ PodAnalysis {
                num_generics: 0, ..
            },
        } = api
        else {
            continue;
        };
        // A type generated only because something else mentioned it gets no
        // methods at all (`MethodOfNonAllowlistedType`), so accessors for one
        // would be nothing but ignored-item stubs.
        if !nested_cpp_names.is_on_allowlist(&name.name) {
            continue;
        }
        // The members a using-declaration makes public here are fields of a
        // base, which Rust may not name where they are not public there.
        for import in parse_callback_results.usings().data_members_of(&name.name) {
            if let Some(accessors) =
                imported_accessor_for(&name.name, import, &structs, &graph, &facts, names)
            {
                push(accessors);
            }
        }
        if !matches!(analysis.kind, TypeKind::NonPod) {
            continue;
        }
        let own = MemberSite {
            class: &name.name,
            details,
            analysis,
        };
        for member in parse_callback_results
            .data_members(&name.name)
            .unwrap_or_default()
        {
            let Some(cpp_name) = &member.cpp_name else {
                continue;
            };
            if !member.is_public {
                pass_over_non_public_data_member(&name.name, cpp_name);
                continue;
            }
            if let Some(accessors) = accessor_for(&name.name, &own, member, &facts, names) {
                push(accessors);
            }
        }
    }
    // Appended after everything bindgen gave us, so that a field and a method
    // of the same name resolve the way a reader would expect: the real C++
    // method is analysed first and keeps the name, and the accessor takes the
    // overload suffix.
    let mut results = apis;
    results.append(&mut accessors);
    results
}

/// A class and what bindgen and the POD analysis made of it, where a data
/// member is declared.
struct MemberSite<'a> {
    class: &'a QualifiedName,
    details: &'a StructDetails,
    analysis: &'a PodAnalysis,
}

/// The accessors of a data member a public using-declaration written in
/// `self_ty` brings in, which is not public where it is declared, or the
/// documented refusal where it gets none. `None` for any other import.
///
/// A public member is reached through its own class's accessors: see
/// `add_using_declaration_imports`. A static one is presented with the static
/// members: see `static_member_apis`. This one is public on `self_ty` alone,
/// so its accessors are `self_ty`'s, and they read and write it on a receiver
/// of that type.
fn imported_accessor_for(
    self_ty: &QualifiedName,
    import: &DataMemberImport,
    structs: &HashMap<&QualifiedName, (&StructDetails, &PodAnalysis)>,
    graph: &ClassGraph,
    facts: &AccessorFacts,
    names: &mut NameIndex,
) -> Option<(Api<PodPhase>, Option<Api<PodPhase>>)> {
    if import.member.is_static
        || import.member.is_public
        || !matches!(import.visibility, Visibility::Public)
    {
        return None;
    }
    let base = import.declared_in.to_cpp_name();
    // C++ reads the member in the one subobject of its class, which the class
    // has to be on the importer. The importer's own class is one.
    let once = if *self_ty == import.declared_in {
        Answer::Yes
    } else {
        graph
            .subobjects(self_ty, &import.declared_in, Inheritance::Any)
            .exactly_one()
    };
    let not_once = match once {
        Answer::Yes => None,
        Answer::No => {
            Some(ConvertErrorFromCpp::UsingDeclaredMemberOfRepeatedBase { base: base.clone() })
        }
        Answer::Unknown(unseen) => {
            Some(ConvertErrorFromCpp::UsingDeclaredMemberThroughUnseenBase {
                base: base.clone(),
                unseen: unseen.describe_from(self_ty),
            })
        }
    };
    if let Some(err) = not_once {
        let api_name = allocate_accessor_item(self_ty, &import.name, ACCESSOR_ROLE, names);
        return Some((refusal(self_ty, api_name, &import.name, err), None));
    }
    let declared = structs
        .get(&import.declared_in)
        .and_then(|(details, analysis)| {
            let member = facts
                .parse_callback_results
                .data_members(&import.declared_in)
                .unwrap_or_default()
                .iter()
                .find(|member| member.cpp_name.as_deref() == Some(import.name.as_str()))?;
            Some((
                MemberSite {
                    class: &import.declared_in,
                    details,
                    analysis,
                },
                member,
            ))
        });
    Some(
        declared
            .and_then(|(site, member)| accessor_for(self_ty, &site, member, facts, names))
            .unwrap_or_else(|| {
                let api_name = allocate_accessor_item(self_ty, &import.name, ACCESSOR_ROLE, names);
                (
                    refusal(
                        self_ty,
                        api_name,
                        &import.name,
                        ConvertErrorFromCpp::UsingDeclaredMemberWithoutField { base },
                    ),
                    None,
                )
            }),
    )
}

/// The API carrying the getter of `member`, declared at `site`, on `self_ty` -
/// the getter itself, or the documented refusal where the member is of a kind
/// we write no getter for - with the setter where the member has one, and
/// `None` where the member is one of the two we pass over entirely.
fn accessor_for(
    self_ty: &QualifiedName,
    site: &MemberSite,
    member: &DataMember,
    facts: &AccessorFacts,
    names: &mut NameIndex,
) -> Option<(Api<PodPhase>, Option<Api<PodPhase>>)> {
    let (name, cpp_name) = member.name.as_ref().zip(member.cpp_name.as_ref())?;
    let MemberSite {
        class: declared_in,
        details,
        analysis,
    } = site;
    if member.is_bitfield {
        return None;
    }
    // bindgen reports every member C++ laid out, including ones it generates
    // no field for - an opaque type keeps its members' facts and shows a blob.
    // No field means no type to write, so there is no accessor to be had.
    let field = details
        .item
        .fields
        .iter()
        .find(|field| field.ident.as_ref().is_some_and(|id| id == name))?;
    // Nor is there one for a member whose type the converter turned down. Such
    // a refusal is not fatal to a non-POD class - the class is opaque and the
    // field is never rendered, so the reason is dropped rather than reported -
    // and there is no type here to write a signature with. A member which is
    // unusable because its own type is unusable says nothing about itself.
    let field_info = analysis
        .field_info
        .iter()
        .find(|info| info.name.as_deref() == Some(name.as_str()))?;
    let api_name = allocate_accessor_item(self_ty, name, ACCESSOR_ROLE, names);
    if facts.function_signatures.is_data_member_pointer_field(
        declared_in.get_namespace(),
        declared_in.get_final_item(),
        name,
    ) {
        return Some((
            refusal(
                self_ty,
                api_name,
                name,
                ConvertErrorFromCpp::DataMemberPointer,
            ),
            None,
        ));
    }
    // Naming an accessor names the member.
    let attributes = facts
        .parse_callback_results
        .data_member_attributes(self_ty)
        .find(|(member, _)| member == name)
        .map(|(_, attributes)| attributes.clone())
        .unwrap_or_default();
    Some(match member_shape(field, field_info, &facts.types) {
        Ok(shape) => {
            let setter = setter_type(field, field_info, member, &shape, &facts.types)
                .map(|ty| setter_for(self_ty, name, cpp_name, &ty, &attributes, facts, names));
            let mut doc_attrs = accessor_doc(cpp_name);
            if let Some(Err(clash)) = &setter {
                doc_attrs.push(withheld_setter_doc(self_ty, clash));
            }
            let getter = Api::Function {
                name: ApiName::new_from_qualified_name_and_cpp_name(
                    api_name.clone(),
                    Some(CppOriginalName::from_data_member_name(cpp_name)),
                ),
                fun: Box::new(carrying(
                    FuncToConvert {
                        // A function pointer member is returned as a function
                        // pointer return is.
                        function_type_return: facts.function_signatures.at_field(
                            declared_in.get_namespace(),
                            declared_in.get_final_item(),
                            name,
                        ),
                        doc_attrs,
                        ..getter(self_ty, &api_name, field, cpp_name, &shape, &facts.types)
                    },
                    attributes,
                )),
                analysis: (),
            };
            (getter, setter.and_then(Result::ok))
        }
        // Refused where the accessor is built rather than left to the
        // machinery downstream, which would write C++ that does not compile.
        // The member is public, so a caller looking for it is entitled to be
        // told why it is missing; this becomes a documented stub in the output
        // mod, exactly as a method autocxx cannot generate does.
        Err(reason) => (
            refusal(
                self_ty,
                api_name,
                name,
                reason.into_error(self_ty.as_cpp_name().member(cpp_name).written()),
            ),
            None,
        ),
    })
}

/// The documented stub standing for the getter of member `name`.
fn refusal(
    self_ty: &QualifiedName,
    api_name: QualifiedName,
    name: &str,
    err: ConvertErrorFromCpp,
) -> Api<PodPhase> {
    Api::IgnoredItem {
        name: ApiName::new_from_qualified_name(api_name),
        err,
        note: Note::Stub(ErrorContext::new_for_method(
            self_ty.get_final_ident(),
            make_ident(name),
        )),
    }
}

/// The type a setter for this member takes, or `None` where it gets none.
///
/// Only a member C++ assigns by storing a value gets one: a scalar, an
/// enumeration or a data pointer. Assigning a class calls its assignment
/// operator, which may be deleted or inaccessible and is not known here, and a
/// setter for one would take the value by reference, which is a shape of its
/// own. A `const` member cannot be assigned, a `std::nullptr_t` has one value,
/// and a function pointer's parameter would need the shape a callback has.
fn setter_type(
    field: &Field,
    field_info: &FieldInfo,
    member: &DataMember,
    shape: &Shape,
    types: &TypeFacts,
) -> Option<Type> {
    if !matches!(shape, Shape::ByValue)
        || cv_policy::decide(
            CvPosition::DataMember,
            CvShape::new(member.is_const || field_info.is_const, false, Object::Any),
        ) == Decision::Bind(RustForm::ReadOnly)
        || nullptr_target(&field.ty, |tn| types.alias_targets.get(tn)).is_some()
    {
        return None;
    }
    let assignable = match &field_info.ty {
        Type::Ptr(_) => true,
        // The scalars, which are what a `volatile` object can be copied out
        // of; a `volatile` one is written by a volatile store in the shim.
        Type::Path(typ) => {
            let tn = QualifiedName::from_type_path(typ);
            types.enums.contains(&tn) || known_types().copyable_from_volatile(&tn)
        }
        _ => false,
    };
    assignable.then(|| strip_qualifier_markers(&field.ty).clone())
}

/// The setter for a member whose setter takes `ty`, or why it gets none.
fn setter_for(
    self_ty: &QualifiedName,
    name: &str,
    cpp_name: &str,
    ty: &Type,
    attributes: &AttributeFacts,
    facts: &AccessorFacts,
    names: &mut NameIndex,
) -> Result<Api<PodPhase>, SetterClash> {
    let setter_name = generated_names::field_setter(cpp_name);
    if let Some(clash) = setter_name_clash(self_ty, &setter_name, facts.parse_callback_results) {
        return Err(clash);
    }
    let api_name = allocate_accessor_item(self_ty, name, SETTER_ROLE, names);
    Ok(setter(self_ty, &api_name, ty, cpp_name, attributes))
}

/// What already has, or may be given, the name a setter would take.
pub enum SetterClash {
    /// A member of the class called `setter`.
    Member { setter: String },
    /// Members called `stem`, whose overloads are numbered into `setter`.
    NumberedOverload { setter: String, stem: String },
    /// A member called `setter` the class may inherit through `unseen`, a
    /// class whose bases autocxx does not see, described for a note.
    MaybeMember { setter: String, unseen: String },
}

/// What `name` would collide with as the name of a setter of `class`: a member
/// of that name, or members whose numbered overloads may take it. `set_x1`
/// is the second overload of a `set_x`, so it is withheld beside one. A setter
/// is autocxx's own name, so a member C++ declares keeps it, and so does one
/// the class may inherit where autocxx cannot see.
pub fn setter_name_clash(
    class: &QualifiedName,
    name: &str,
    parse_callback_results: &ParseCallbackResults,
) -> Option<SetterClash> {
    match member_named(class, name, parse_callback_results) {
        Answer::Yes => {
            return Some(SetterClash::Member {
                setter: name.to_string(),
            })
        }
        Answer::Unknown(unseen) => {
            return Some(SetterClash::MaybeMember {
                setter: name.to_string(),
                unseen: unseen.describe_from(class),
            })
        }
        Answer::No => {}
    }
    let mut stem = name;
    while let Some(shorter) = stem.strip_suffix(|c: char| c.is_ascii_digit()) {
        stem = shorter;
        if member_named(class, stem, parse_callback_results).is_yes() {
            return Some(SetterClash::NumberedOverload {
                setter: name.to_string(),
                stem: stem.to_string(),
            });
        }
    }
    None
}

/// Whether `class` has a member `name` which becomes or hides a Rust method of
/// that name: a member function, member function template or using-declaration
/// of its own, of a base or of a class template instantiation among its bases,
/// or a data member of its own, static or not, whose getter is one.
fn member_named(
    class: &QualifiedName,
    name: &str,
    parse_callback_results: &ParseCallbackResults,
) -> Answer {
    if has_data_member(class, name, parse_callback_results) {
        return Answer::Yes;
    }
    parse_callback_results
        .class_graph()
        .reported_member_in_ancestry(class, |current| {
            declares_method(current, name, parse_callback_results)
        })
}

/// As [`member_named`], of the class and the bases bindgen names only: what
/// an instantiation declares is bound on the class where an `instantiable!`
/// directive asks for it, so it does not rename a member which is bound
/// without one.
pub fn has_member(
    class: &QualifiedName,
    name: &str,
    parse_callback_results: &ParseCallbackResults,
) -> bool {
    let graph = parse_callback_results.class_graph();
    has_data_member(class, name, parse_callback_results)
        || ClassGraph::walk_up(class, |next| graph.bases(next))
            .into_iter()
            .any(|current| declares_method(current, name, parse_callback_results))
}

/// Whether `class` itself has a data member `name`, static or not.
fn has_data_member(
    class: &QualifiedName,
    name: &str,
    parse_callback_results: &ParseCallbackResults,
) -> bool {
    parse_callback_results.has_public_static_data_member(class, name)
        || parse_callback_results
            .data_members(class)
            .unwrap_or_default()
            .iter()
            .any(|member| {
                member.cpp_name.as_deref() == Some(name) || member.name.as_deref() == Some(name)
            })
}

/// Whether `class` itself declares a member `name` other than a data member
/// of its own: for a class template, that of its instantiations.
fn declares_method(
    class: &QualifiedName,
    name: &str,
    parse_callback_results: &ParseCallbackResults,
) -> bool {
    parse_callback_results
        .member_address_facts(class, name)
        .is_some()
        || parse_callback_results
            .member_function_templates(class)
            .iter()
            .any(|template| template.name == name)
        || parse_callback_results.usings().class_declares(class, name)
        || parse_callback_results
            .template_member_functions(class)
            .iter()
            .any(|function| function.name == name)
        || parse_callback_results
            .template_static_data_members(class)
            .iter()
            .any(|member| member.is_public && member.cpp_name == name)
}

/// The synthesized setter, written as bindgen writes a non-`const` method so
/// that the ordinary function analysis makes a method of it taking
/// `Pin<&mut Self>`.
fn setter(
    self_ty: &QualifiedName,
    api_name: &QualifiedName,
    ty: &Type,
    cpp_name: &str,
    attributes: &AttributeFacts,
) -> Api<PodPhase> {
    let self_ty_path = self_ty.to_type_path();
    let this: FnArg = parse_quote! { this: *mut #self_ty_path };
    let value: FnArg = parse_quote! { value: #ty };
    let doc = format!(
        "Writes the C++ data member `{cpp_name}`. autocxx generated this accessor because \
         this type reaches Rust as an opaque one, whose fields Rust may not name."
    );
    let doc: syn::Attribute = parse_quote! { #[doc = #doc] };
    Api::Function {
        name: ApiName::new_from_qualified_name_and_cpp_name(
            api_name.clone(),
            Some(CppOriginalName::of_data_member_setter(cpp_name)),
        ),
        fun: Box::new(carrying(
            synthesized_method(
                api_name.get_final_ident(),
                vec![doc.into()],
                vec![this, value],
                parse_quote! {},
                CppFunctionBody::FieldWrite(cpp_name.to_string()),
            ),
            attributes.clone(),
        )),
        analysis: (),
    }
}

/// `fun`, carrying what C++ wrote on the member it accesses.
fn carrying(mut fun: FuncToConvert, attributes: AttributeFacts) -> FuncToConvert {
    fun.facts.attributes = attributes;
    fun
}

fn withheld_setter_doc(self_ty: &QualifiedName, clash: &SetterClash) -> Attribute {
    let doc = withheld_setter_text(self_ty, clash);
    let attr: syn::Attribute = parse_quote! { #[doc = #doc] };
    attr.into()
}

/// Why `self_ty` has no setter where `clash` took its name.
pub fn withheld_setter_text(self_ty: &QualifiedName, clash: &SetterClash) -> String {
    let class_name = self_ty.to_cpp_name();
    match clash {
        SetterClash::Member { setter } => {
            format!("autocxx generated no setter: `{class_name}` already has a member called `{setter}`.")
        }
        SetterClash::NumberedOverload { setter, stem } => format!(
            "autocxx generated no setter: `{setter}` could be the name of a numbered overload of `{}`.",
            self_ty.as_cpp_name().member(stem).written()
        ),
        SetterClash::MaybeMember { setter, unseen } => format!(
            "autocxx generated no setter: `{class_name}` may have a member called `{setter}`, \
             and autocxx cannot tell: {unseen}."
        ),
    }
}

/// Every type an accessor may name: one the user asked for, and one autocxx
/// manufactured for itself.
///
/// A type autocxx generates only because something else mentioned it gets no
/// methods of its own (`MethodOfNonAllowlistedType`), and an accessor handing
/// out a reference to one would be the only thing keeping it in the output -
/// which is how a C++ name bindgen reported wrongly gets written out for the
/// first time. `test_colliding_names_from_template_members` is that case: a
/// member class of a template specialization is reported as a member of the
/// class which happens to use it, and no such type exists in C++. So an
/// accessor is written only where the type is already the user's business,
/// and where it is not, the refusal says which directive would change that.
///
/// A concrete type is included because its C++ name is autocxx's own - a
/// typedef we emit beside it - so nothing bindgen said can be wrong about it.
fn nameable_types<T: crate::conversion::api::AnalysisPhase>(
    apis: &ApiVec<T>,
    nested_cpp_names: &NestedCppNames,
) -> HashSet<QualifiedName> {
    apis.iter()
        .map(Api::name)
        .filter(|name| nested_cpp_names.is_on_allowlist(name))
        .chain(apis.iter().filter_map(|api| match api {
            Api::ConcreteType { .. } => Some(api.name()),
            _ => None,
        }))
        .cloned()
        .collect()
}

/// The synthesized function itself, written the way bindgen writes a method so
/// that the ordinary function analysis makes a method of it: a `this` pointer,
/// a C++ name taken from the member, and a body which reads the field.
fn getter(
    self_ty: &QualifiedName,
    api_name: &QualifiedName,
    field: &Field,
    cpp_name: &str,
    shape: &Shape,
    types: &TypeFacts,
) -> FuncToConvert {
    let self_ty_path = self_ty.to_type_path();
    let this: FnArg = parse_quote! { this: *const #self_ty_path };
    // The `const` marker is peeled off whichever shape we take. It says C++
    // qualified the member's own type, which is not something either shape
    // needs to repeat: the copy a by-value getter returns is not bound by it,
    // and leaving it on would make the wrapper return a `const` value - the
    // very thing google/autocxx#1191 works around elsewhere - while a
    // reference to it is `const` already, being taken from a `const` receiver.
    //
    // A `std::nullptr_t` member is returned as the `const void*` it converts
    // to, which is a pointer's bytes rather than a signature naming the type.
    let ty = nullptr_target(&field.ty, |tn| types.alias_targets.get(tn))
        .unwrap_or_else(|| strip_const_markers(&field.ty));
    let output: ReturnType = match shape {
        Shape::ByValue => parse_quote! { -> #ty },
        Shape::ByReference => parse_quote! { -> __bindgen_marker_Reference < *const #ty > },
    };
    synthesized_method(
        api_name.get_final_ident(),
        accessor_doc(cpp_name),
        vec![this],
        output,
        CppFunctionBody::FieldRead(cpp_name.to_string()),
    )
}

/// An accessor, as a public, non-virtual, ordinary method with no C++
/// declaration of its own, whose shim's body is `body`.
fn synthesized_method(
    ident: crate::minisyn::Ident,
    doc_attrs: Vec<Attribute>,
    inputs: Vec<FnArg>,
    output: ReturnType,
    body: CppFunctionBody,
) -> FuncToConvert {
    FuncToConvert {
        provenance: Provenance::SynthesizedOther,
        ident,
        doc_attrs,
        inputs: inputs.into_iter().collect(),
        variadic: false,
        output,
        vis: parse_quote! { pub },
        original_name: None,
        self_ty: None,
        synthesized_this_type: None,
        add_to_trait: None,
        synthetic_cpp: Some((body, CppFunctionKind::Method)),
        omitted_argument_form_of: None,
        function_type_params: Vec::new(),
        function_type_return: None,
        facts: FunctionFacts {
            // Said outright, because the name is C++'s and not ours: C++ lets a
            // class have a data member of its own name, and `Bob::Bob` read as a
            // name is exactly what a constructor is called. See
            // `constructor_with_suffix`.
            method_kind: Some(CppMethodKind::Normal),
            ..FunctionFacts::default()
        },
    }
}

/// What deciding one member's accessors needs beyond the member and its class.
struct AccessorFacts<'a> {
    types: TypeFacts,
    function_signatures: &'a FunctionSignatures,
    parse_callback_results: &'a ParseCallbackResults,
}

/// What deciding one member's accessor needs to know about every other type,
/// gathered once for the whole set of APIs.
struct TypeFacts {
    /// The types Rust may hold by value.
    pod_safe: HashSet<QualifiedName>,
    /// The enumerations, which are copyable whatever else they are.
    enums: HashSet<QualifiedName>,
    /// The types an accessor may name; see [`nameable_types`].
    nameable: HashSet<QualifiedName>,
    /// Every alias's target as bindgen wrote it, to see a `std::nullptr_t`
    /// through the standard library's alias for it.
    alias_targets: HashMap<QualifiedName, Type>,
}

/// How a member of a given type comes back to Rust.
enum Shape {
    /// C++ hands a scalar, a pointer or a POD back by value, and so do we: a
    /// `&u32` accessor would be worse in every way.
    ByValue,
    /// Everything else is borrowed rather than copied. `self.member` by value
    /// would demand a copy constructor the member may not have, and would hand
    /// back a copy of something the caller asked to read; the reference
    /// borrows the receiver and needs neither.
    ByReference,
}

/// Why a member gets no accessor.
enum Refusal {
    /// Nothing autocxx could write would be a getter for a member of this
    /// kind.
    Kind(UnrepresentableMember),
    /// The member's type is one autocxx would not otherwise put in the output.
    NotNameable(QualifiedName),
}

impl Refusal {
    fn into_error(self, member: String) -> ConvertErrorFromCpp {
        match self {
            Self::Kind(kind) => ConvertErrorFromCpp::UnrepresentableDataMember(member, kind),
            Self::NotNameable(ty) => {
                ConvertErrorFromCpp::DataMemberOfNonAllowlistedType(member, ty)
            }
        }
    }
}

/// Which of the two shapes a member gets, or why it gets no accessor.
///
/// Decided on the *converted* type rather than on what bindgen wrote, because
/// the two disagree wherever an alias stands in the way: `using Ref = const
/// int&` reaches the field as a path, and only the conversion says it is a
/// reference. The unconverted type is still what the accessor's return type is
/// written from, and both shapes are built to survive the same conversion the
/// field's own type went through.
fn member_shape(
    field: &Field,
    field_info: &FieldInfo,
    types: &TypeFacts,
) -> Result<Shape, Refusal> {
    if matches!(
        field_info.type_kind,
        type_converter::TypeKind::Reference
            | type_converter::TypeKind::MutableReference
            | type_converter::TypeKind::RValueReference
    ) {
        return Err(Refusal::Kind(UnrepresentableMember::Reference));
    }
    if matches!(strip_layout_markers(&field.ty), Type::Array(_))
        || matches!(&field_info.ty, Type::Array(_))
    {
        return Err(Refusal::Kind(UnrepresentableMember::Array));
    }
    // A pointer member is handed over as the pointer it is - always copyable,
    // whatever it points at - and the type converter has already had its say
    // about what may be pointed at. A `volatile` pointee is answered by the
    // function analysis, as for any return and parameter: the getter returns
    // a scalar's as an `autocxx::VolatilePtr` and is refused for any other,
    // and the setter takes the address.
    if is_pointer_like(&field_info.ty) {
        return Ok(Shape::ByValue);
    }
    let Type::Path(typ) = &field_info.ty else {
        // Nothing else is a shape a return type can be written around. The
        // converter makes a field's type a path, a pointer, an array or a
        // reference, and the three which are not this have been answered
        // above.
        return Err(Refusal::Kind(UnrepresentableMember::Unrepresentable));
    };
    let tn = QualifiedName::from_type_path(typ);
    if !known_types().is_known_type(&tn) && !types.nameable.contains(&tn) {
        return Err(Refusal::NotNameable(tn));
    }
    // A by-value getter copies the member out of a `const` object, which needs
    // a copy constructor C++ has not deleted - a different question from
    // whether Rust may hold the type by value. A `std::unique_ptr` member is
    // POD-safe and uncopyable; so is a POD struct whose class declared a move
    // constructor, which deletes the implicit copy one and stays trivially
    // relocatable. Neither of those has anything here to be asked, so the
    // by-value shape is kept to the types which are copyable by construction:
    // the built-ins, whose Rust and C++ spellings are the same object, and
    // enumerations, which have no special members at all.
    let copyable_by_construction = types.enums.contains(&tn)
        || (known_types().is_known_type(&tn) && !known_types().lacks_copy_constructor(&tn));
    let by_value = copyable_by_construction && types.pod_safe.contains(&tn);
    // Asked of what bindgen reported as well as of the field it wrote: a
    // member which gets the qualifier from an alias has no marker on its field.
    if field_info.is_volatile {
        // A `volatile` member is readable by value, and only by value: the
        // getter's body is `obj.member`, and reading a `volatile` glvalue is a
        // volatile access in C++, so the read happens in the generated C++,
        // once per call, and what crosses to Rust is the copy it produced.
        //
        // Only for a scalar, though - a built-in, an enumeration or a
        // pointer. Copying a class calls a constructor, and an implicitly
        // declared copy constructor takes `const T&` or `T&`, neither of which
        // a `volatile T` binds to, so `obj.member` does not compile for one
        // however copyable it otherwise is. The borrowed shape does not work
        // either: it would leave Rust to do the reading, as an ordinary load,
        // and its `const T&` return will not bind to a `const volatile T`.
        // One Rust holds by reference is a class to the policy.
        let object = if !by_value {
            Object::Class
        } else if known_types().copyable_from_volatile(&tn) {
            Object::Scalar
        } else if types.enums.contains(&tn) {
            Object::Enum
        } else {
            Object::Class
        };
        return match cv_policy::decide(CvPosition::DataMember, CvShape::volatile(object)) {
            Decision::Refuse(CvRefusal::VolatileMember) => {
                Err(Refusal::Kind(UnrepresentableMember::Volatile))
            }
            _ => Ok(Shape::ByValue),
        };
    }
    if by_value {
        Ok(Shape::ByValue)
    } else {
        Ok(Shape::ByReference)
    }
}

/// The key of the API carrying one of a member's accessors, in `role`, which
/// nothing else has taken.
fn allocate_accessor_item(
    self_ty: &QualifiedName,
    field_name: &str,
    role: &str,
    names: &mut NameIndex,
) -> QualifiedName {
    let stem = generated_names::companion(
        &generated_names::member_item(self_ty.get_final_item(), field_name),
        role,
    );
    let entry = Entry::generated(Kind::Accessor, Phase::Accessors);
    names.allocate_item(self_ty.get_namespace(), &stem, entry)
}

fn accessor_doc(cpp_name: &str) -> Vec<Attribute> {
    let doc = format!(
        "Reads the C++ data member `{cpp_name}`. autocxx generated this accessor because \
         this type reaches Rust as an opaque one, whose fields Rust may not name."
    );
    let attr: syn::Attribute = parse_quote! { #[doc = #doc] };
    vec![attr.into()]
}
