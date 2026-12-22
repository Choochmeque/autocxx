// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use crate::attributes::AttributeFacts;
use crate::conversion::cpp_name::Render;
use crate::conversion::generated_names;
use indexmap::map::IndexMap as HashMap;
use indexmap::set::IndexSet as HashSet;
use syn::parse_quote;

use crate::{
    conversion::{
        api::{
            Api, ApiName, ConcreteProvenance, FuncToConvert, FunctionFacts, HolderSurface,
            NullPhase, Provenance, StaticMember, TypeKind, VariableReach,
        },
        apivec::ApiVec,
        codegen_cpp::type_to_cpp::CppNameMap,
        convert_error::ErrorContext,
        error_reporter::convert_item_apis,
        name_index::{Entry, Kind, NameIndex, Phase},
        parse::{FunctionSignatures, ParamSignature, Passing},
        type_helpers::{find_in_paths, strip_const_markers},
        ConvertErrorFromCpp, CppOriginalName,
    },
    known_types::known_types,
    minisyn::Type,
    parse_callbacks::ParseCallbackResults,
    types::{make_ident, Namespace, NamespaceSpellings, QualifiedName},
};

use super::{
    fun::function_wrapper::{CppFunctionBody, CppFunctionKind, CppVariable},
    pod::{PodAnalysis, PodPhase},
    type_converter::TypeConverter,
};
use crate::vendored_bindgen::callbacks::{CppLinkage, MethodKind as CppMethodKind};

/// Expose each [`Api::Static`] - a C++ variable with static storage duration -
/// in the shape its type allows.
///
/// A variable is re-exported by simply `use`ing `bindgen`'s declaration of it,
/// so the type the user ends up seeing is `bindgen`'s. That's only the same
/// type as the one we expose in our output mod when the type is POD; for
/// anything else our output mod holds an opaque wrapper instead, and
/// re-exporting `bindgen`'s raw struct would both leak our internals and let
/// safe Rust read a type it has no business reading. An enum variable is
/// re-exported as well, `bindgen`'s enum being the type our output mod holds.
/// That keeps the types in step but does not make reading one sound: a C++
/// enum object may hold a value no enumerator names, which a Rust enum may
/// not.
///
/// Such a variable is reached through a generated getter instead, which hands
/// back an opaque holder standing for a `const` reference to it. Nothing is
/// copied: the variable's type need not be copy-constructible, and what the
/// caller reads is the object itself rather than a snapshot of it taken when
/// the getter ran. See google/autocxx#94.
///
/// The holder is `const` whether or not C++ wrote `const` on the variable.
/// Writing to a C++ global from Rust would need a shape of its own - a
/// `Pin<&mut>` receiver, and an answer to what makes that sound for an object
/// any thread may be touching - and #94 asks for neither, so a mutable global
/// is exposed for reading like every other one.
///
/// A static data member presented as part of its class gets accessors on the
/// class instead, whatever its type; see [`member_accessors`].
pub fn expose_statics(
    apis: ApiVec<PodPhase>,
    namespace_spellings: &NamespaceSpellings,
    names: &mut NameIndex,
    parse_callback_results: &ParseCallbackResults,
) -> ApiVec<PodPhase> {
    let representable = representable_static_types(&apis);
    let name_map =
        CppNameMap::new_for_analysis(&apis).with_namespace_spellings(namespace_spellings.clone());
    // Every concrete type autocxx already has, so that two variables of one
    // type share a holder, and so do a holder of ours and one the type
    // converter goes on to want for the same C++ type.
    let mut existing: HashMap<String, Option<QualifiedName>> = apis
        .iter()
        .filter_map(|api| match api {
            // `None` for one whose surface is not ours: it is the same C++
            // type, so a second holder for it would be a second typedef of one
            // thing, and it has no `get` for a getter to hand over.
            Api::ConcreteType {
                cpp_definition,
                holder_surface,
                ..
            } => Some((
                cpp_definition.clone(),
                matches!(holder_surface, Some(HolderSurface::ConstRef { .. }))
                    .then(|| api.name().clone()),
            )),
            _ => None,
        })
        .collect();
    names.forget_items();
    names.note_items(apis.iter(), Phase::Statics);
    let holdable = holdable_static_types(&apis);
    let member_types = MemberTypes {
        representable: &representable,
        enums: apis
            .iter()
            .filter(|api| matches!(api, Api::Enum { .. }))
            .map(|api| api.name().clone())
            .collect(),
        holdable: &holdable,
        alias_targets: TypeConverter::find_alias_targets(&apis),
    };
    let mut new_holders = ApiVec::new();
    let mut holders = Holders {
        name_map: &name_map,
        holdable: &holdable,
        holders: &mut existing,
        names,
        new_holders: &mut new_holders,
    };
    let mut results = ApiVec::new();
    convert_item_apis(apis, &mut results, |api| {
        let (name, cpp_ty) = match api {
            Api::Static {
                name,
                name_is_cpp_name,
                member,
                reach:
                    VariableReach::PerThread {
                        ty,
                        mutable,
                        internal,
                    },
                ..
            } => {
                let attributes = member.as_deref().map_or_else(
                    || {
                        parse_callback_results.value_attributes(
                            &name.name,
                            name.cpp_name_if_present()
                                .map(|cpp_name| cpp_name.for_validation()),
                        )
                    },
                    |member| parse_callback_results.value_attributes(&member.generated, None),
                );
                let hidden_elsewhere = member.as_deref().is_some_and(|member| {
                    parse_callback_results.variable_hidden_elsewhere(&member.generated)
                });
                let accessor =
                    per_thread_accessor(name, member.as_deref(), &ty, mutable, name_is_cpp_name)?;
                let accessor = if internal {
                    reading_internal(accessor)
                } else {
                    accessor
                };
                return Ok(Box::new(std::iter::once(linked_elsewhere(
                    naming_the_variable(accessor, &attributes),
                    hidden_elsewhere,
                ))));
            }
            Api::Static {
                name,
                cpp_ty,
                member: Some(member),
                ..
            } => {
                let shape = cpp_ty.map_or(MemberShape::Copied { class: false }, |cpp_ty| {
                    member_types.shape(cpp_ty)
                });
                let attributes = parse_callback_results.value_attributes(&member.generated, None);
                let hidden_elsewhere =
                    parse_callback_results.variable_hidden_elsewhere(&member.generated);
                let accessors = member_accessors(name, shape, &member, &mut holders);
                return Ok(Box::new(accessors.into_iter().map(move |accessor| {
                    linked_elsewhere(naming_the_variable(accessor, &attributes), hidden_elsewhere)
                })));
            }
            Api::Static {
                name,
                cpp_ty,
                name_is_cpp_name,
                member: None,
                reach: VariableReach::FileCopy { ty },
            } => {
                if !name_is_cpp_name {
                    return Err(ConvertErrorFromCpp::StaticDataWithUnknownCppName(name.name));
                }
                let shape = cpp_ty.map_or(MemberShape::Copied { class: false }, |cpp_ty| {
                    member_types.shape(cpp_ty)
                });
                let attributes = parse_callback_results.value_attributes(
                    &name.name,
                    name.cpp_name_if_present()
                        .map(|cpp_name| cpp_name.for_validation()),
                );
                let getter = file_copy_getter(name, shape, &ty, &mut holders)?;
                return Ok(Box::new(std::iter::once(naming_the_variable(
                    getter,
                    &attributes,
                ))));
            }
            Api::Static {
                name,
                cpp_ty: Some(cpp_ty),
                name_is_cpp_name,
                member: None,
                reach: VariableReach::Symbol,
            } if !representable.contains(&cpp_ty) && !member_types.reexportable(&cpp_ty) => {
                if !name_is_cpp_name {
                    return Err(ConvertErrorFromCpp::StaticDataWithUnknownCppName(name.name));
                }
                (name, cpp_ty)
            }
            api => return Ok(Box::new(std::iter::once(api))),
        };
        let holder = holders.holder(&cpp_ty)?;
        let variable = CppVariable::Namespaced(name.name.clone());
        let attributes = parse_callback_results.value_attributes(
            &name.name,
            name.cpp_name_if_present()
                .map(|cpp_name| cpp_name.for_validation()),
        );
        Ok(Box::new(std::iter::once(naming_the_variable(
            holder_getter(name, variable, None, &holder),
            &attributes,
        ))))
    });
    results.append(&mut new_holders);
    results
}

/// The C++ types which our output mod exposes exactly as `bindgen` declared
/// them, and which are therefore safe to use as the type of a re-exported
/// static.
fn representable_static_types(apis: &ApiVec<PodPhase>) -> HashSet<QualifiedName> {
    apis.iter()
        .filter_map(|api| match api {
            Api::Struct {
                name,
                analysis:
                    PodAnalysis {
                        kind: TypeKind::Pod,
                        ..
                    },
                ..
            }
            | Api::Enum { name, .. } => Some(name.name.clone()),
            _ => None,
        })
        .collect()
}

/// The C++ types a holder can be built over: the ones the `cxx::bridge` goes
/// on to declare, and which its `get` can therefore hand a pointer to.
///
/// A variable's type reaches us as the [`QualifiedName`] `bindgen` wrote in
/// the declaration and nothing more, so what is *not* here matters as much as
/// what is. A name with template arguments arrives without them - a
/// `Box<int>` variable is recorded as `Box` - and an alias arrives as itself,
/// where the bridge declares the type it aliases. Both would name something
/// the bridge has not declared, so both are turned down rather than lowered.
fn holdable_static_types(apis: &ApiVec<PodPhase>) -> HashSet<QualifiedName> {
    apis.iter()
        .filter_map(|api| match api {
            Api::Struct {
                name,
                analysis: PodAnalysis {
                    num_generics: 0, ..
                },
                ..
            } => Some(name.name.clone()),
            _ => None,
        })
        // Every name autocxx knows a C++ type by, POD-safe or not: a
        // `std::string` variable is exactly what this is for, and the bridge
        // declares such a type whether or not Rust may hold one by value.
        .chain(known_types().get_pod_safe_types().map(|(tn, _)| tn))
        .collect()
}

/// What making the holders of variables' getters needs, gathered once for
/// every variable.
struct Holders<'a> {
    name_map: &'a CppNameMap,
    holdable: &'a HashSet<QualifiedName>,
    holders: &'a mut HashMap<String, Option<QualifiedName>>,
    names: &'a mut NameIndex,
    new_holders: &'a mut ApiVec<PodPhase>,
}

impl Holders<'_> {
    /// The holder a getter of a variable of type `cpp_ty` returns, or why
    /// there is none.
    fn holder(&mut self, cpp_ty: &QualifiedName) -> Result<QualifiedName, ConvertErrorFromCpp> {
        // Asked before `holdable`, which answers yes for every known type: a
        // holder over a `std::string_view` would have accessors naming a Rust
        // type there is none of, and the reason is the one the view's own
        // diagnostic gives rather than anything about holders.
        if known_types().is_string_view(cpp_ty) {
            return Err(ConvertErrorFromCpp::StringViewOutOfCpp);
        }
        if !self.holdable.contains(cpp_ty) {
            return Err(ConvertErrorFromCpp::StaticDataOfUnholdableType(
                cpp_ty.clone(),
            ));
        }
        holder_for(
            cpp_ty,
            self.name_map,
            self.holders,
            self.names,
            self.new_holders,
        )
    }
}

/// How a static data member reaches Rust.
enum MemberShape {
    /// Through a holder over this type, which Rust cannot be handed by value.
    Held(QualifiedName),
    /// As a copy. `class` says it is a copy of a class, which C++ may write a
    /// `mutable` member of however `const` the member is, and which is assigned
    /// through an operator that may be deleted.
    Copied { class: bool },
    /// Not at all: the type is an array, through a typedef.
    Array,
}

/// What deciding a static data member's [`MemberShape`] needs to know about
/// every type.
struct MemberTypes<'a> {
    representable: &'a HashSet<QualifiedName>,
    enums: HashSet<QualifiedName>,
    holdable: &'a HashSet<QualifiedName>,
    alias_targets: HashMap<QualifiedName, syn::Type>,
}

impl MemberTypes<'_> {
    /// The shape of a member of type `cpp_ty`, seen through aliases. One whose
    /// type is none of the kinds here is held, which refuses it.
    fn shape(&self, cpp_ty: QualifiedName) -> MemberShape {
        let mut ty = cpp_ty.clone();
        // An alias chain longer than this is a cycle bindgen left behind.
        for _ in 0..32 {
            if self.enums.contains(&ty) || known_types().copyable_from_volatile(&ty) {
                return MemberShape::Copied { class: false };
            }
            if self.representable.contains(&ty) {
                return MemberShape::Copied { class: true };
            }
            if self.holdable.contains(&ty) {
                return MemberShape::Held(ty);
            }
            match self.alias_targets.get(&ty).map(strip_const_markers) {
                // A name with template arguments loses them in a `QualifiedName`.
                Some(syn::Type::Path(target))
                    if target.qself.is_none()
                        && target
                            .path
                            .segments
                            .iter()
                            .all(|seg| seg.arguments.is_empty()) =>
                {
                    ty = QualifiedName::from_type_path(target);
                }
                Some(syn::Type::Ptr(_)) => return MemberShape::Copied { class: false },
                Some(syn::Type::Array(_)) => return MemberShape::Array,
                _ => break,
            }
        }
        MemberShape::Held(cpp_ty)
    }

    /// Whether a variable at namespace scope of type `cpp_ty`, a typedef, can
    /// be re-exported as bindgen declares it: the typedef names a scalar, an
    /// enumeration, a POD class or a pointer to none of bindgen's types,
    /// which Rust would see in place of ours.
    fn reexportable(&self, cpp_ty: &QualifiedName) -> bool {
        let mut ty = cpp_ty.clone();
        // An alias chain longer than this is a cycle bindgen left behind.
        for _ in 0..32 {
            if self.enums.contains(&ty)
                || self.representable.contains(&ty)
                || known_types().copyable_from_volatile(&ty)
            {
                return true;
            }
            match self.alias_targets.get(&ty).map(strip_const_markers) {
                Some(syn::Type::Path(target)) if target.qself.is_none() => {
                    ty = QualifiedName::from_type_path(target);
                }
                Some(syn::Type::Ptr(ptr)) => {
                    return find_in_paths(&ptr.elem, &mut |path| {
                        path.path
                            .segments
                            .first()
                            .is_some_and(|seg| seg.ident == "root")
                            .then_some(())
                    })
                    .is_none();
                }
                _ => return false,
            }
        }
        false
    }
}

/// The getter of a constant with internal linkage, which reads the generated
/// C++ file's copy of it: a copy of a scalar, an enumeration, a pointer or a
/// POD class, as a static data member of one is read, and a holder referring
/// to the constant for any other type.
fn file_copy_getter(
    name: ApiName,
    shape: MemberShape,
    ty: &crate::minisyn::Type,
    holders: &mut Holders,
) -> Result<Api<PodPhase>, ConvertErrorFromCpp> {
    let variable = CppVariable::Namespaced(name.name.clone());
    let copies_class = match shape {
        MemberShape::Held(cpp_ty) => {
            let holder = holders.holder(&cpp_ty)?;
            return Ok(reading_internal(holder_getter(
                name, variable, None, &holder,
            )));
        }
        MemberShape::Copied { class } => class,
        MemberShape::Array => return Err(ConvertErrorFromCpp::StaticDataOfUnsupportedType),
    };
    let ty = strip_const_markers(ty);
    let doc = format!(
        "Reads the C++ constant `{}`. It has internal linkage, so every C++ file \
         including the header has a copy of its own; this is the copy in the \
         C++ file autocxx generates.",
        variable.to_cpp_name_for_diagnostics()
    );
    let fun = variable_accessor(
        name.name.get_final_ident(),
        &doc,
        parse_quote! {},
        parse_quote! { -> #ty },
        // C++ may write a `mutable` member of a class however `const` the
        // constant is.
        CppFunctionBody::VariableRead {
            name: variable,
            unsynchronized: copies_class,
        },
        Vec::new(),
        None,
    );
    Ok(reading_internal(Api::Function {
        fun: Box::new(fun),
        name,
        analysis: (),
    }))
}

/// The accessor of a `thread_local` variable or static data member, which
/// returns a pointer to the calling thread's object: `*const` where C++ may
/// not write it. Nothing about the pointer may cross threads, and a raw
/// pointer is neither `Send` nor `Sync`.
fn per_thread_accessor(
    name: ApiName,
    member: Option<&StaticMember>,
    ty: &crate::minisyn::Type,
    mutable: bool,
    name_is_cpp_name: bool,
) -> Result<Api<PodPhase>, ConvertErrorFromCpp> {
    let variable = match member {
        Some(member) => CppVariable::Member {
            class: member.class.clone(),
            name: member.cpp_name.clone(),
        },
        None if name_is_cpp_name => CppVariable::Namespaced(name.name.clone()),
        None => return Err(ConvertErrorFromCpp::StaticDataWithUnknownCppName(name.name)),
    };
    let ty = strip_const_markers(ty);
    let output: syn::ReturnType = if mutable {
        parse_quote! { -> *mut #ty }
    } else {
        parse_quote! { -> *const #ty }
    };
    let doc = format!(
        "Returns a pointer to the calling thread's object of the C++ \
         `thread_local` variable `{}`. It is valid on the calling thread until \
         that thread exits.",
        variable.to_cpp_name_for_diagnostics()
    );
    let fun = variable_accessor(
        name.name.get_final_ident(),
        &doc,
        parse_quote! {},
        output,
        CppFunctionBody::VariableAddress(variable),
        Vec::new(),
        None,
    );
    let (fun, name) = match member {
        Some(member) => (
            fun.member_of(&member.class),
            ApiName::new_from_qualified_name_and_cpp_name(
                name.name,
                Some(CppOriginalName::from_data_member_name(&member.rust_name)),
            ),
        ),
        None => (fun, name),
    };
    Ok(Api::Function {
        fun: Box::new(fun),
        name,
        analysis: (),
    })
}

/// `getter`, recorded as naming a variable with internal linkage, so that its
/// C++ is `static` as the variable is.
fn reading_internal<P: crate::conversion::api::AnalysisPhase>(getter: Api<P>) -> Api<P> {
    match getter {
        Api::Function {
            mut fun,
            name,
            analysis,
        } => {
            fun.facts.linkage = Some(CppLinkage::Internal);
            Api::Function {
                fun,
                name,
                analysis,
            }
        }
        other => other,
    }
}

/// The accessors of a static data member, as associated functions of its
/// class, or the refusal documented on the class where there are none.
///
/// A member Rust cannot be handed by value is read through a getter returning
/// a holder, as a variable is, and has no setter. Any other is read as a copy
/// and, where C++ may assign to it and it is no class, assigned by
/// `set_<member>`. Both are `unsafe` where C++ may write the member: nothing
/// orders them against C++ on another thread.
fn member_accessors(
    name: ApiName,
    shape: MemberShape,
    member: &StaticMember,
    holders: &mut Holders,
) -> Vec<Api<PodPhase>> {
    let variable = CppVariable::Member {
        class: member.class.clone(),
        name: member.cpp_name.clone(),
    };
    let copies_class = match shape {
        MemberShape::Held(cpp_ty) => {
            return vec![match holders.holder(&cpp_ty) {
                Ok(holder) => holder_getter(name, variable, Some(member), &holder),
                Err(err) => member_refusal(name, member, err),
            }];
        }
        MemberShape::Copied { class } => class,
        MemberShape::Array => {
            let display = format!(
                "{}::{}",
                member.class.to_cpp_name_for_diagnostics(),
                member.cpp_name
            );
            return vec![member_refusal(
                name,
                member,
                ConvertErrorFromCpp::StaticDataMemberOfArrayType(display),
            )];
        }
    };
    let ty = strip_const_markers(&member.ty);
    let cpp_name = format!(
        "{}::{}",
        member.class.to_cpp_name_for_diagnostics(),
        member.cpp_name
    );
    let read = getter_doc(
        format!("Reads the C++ static data member `{cpp_name}`."),
        member,
    );
    let mut accessors = vec![Api::Function {
        fun: Box::new(
            variable_accessor(
                name.name.get_final_ident(),
                &read,
                parse_quote! {},
                parse_quote! { -> #ty },
                CppFunctionBody::VariableRead {
                    name: variable.clone(),
                    unsynchronized: member.mutable || member.specializable || copies_class,
                },
                Vec::new(),
                None,
            )
            .member_of(&member.class),
        ),
        name: ApiName::new_from_qualified_name_and_cpp_name(
            name.name,
            Some(CppOriginalName::from_data_member_name(&member.rust_name)),
        ),
        analysis: (),
    }];
    if member.mutable && member.withheld_setter.is_none() && !copies_class {
        let setter = member_setter_name(member);
        let write = format!("Writes the C++ static data member `{cpp_name}`.");
        accessors.push(Api::Function {
            fun: Box::new(
                variable_accessor(
                    setter.get_final_ident(),
                    &write,
                    parse_quote! { value: #ty },
                    parse_quote! {},
                    CppFunctionBody::VariableWrite(variable),
                    Vec::new(),
                    None,
                )
                .member_of(&member.class),
            ),
            name: ApiName::new_from_qualified_name_and_cpp_name(
                setter,
                Some(CppOriginalName::of_data_member_setter(&member.cpp_name)),
            ),
            analysis: (),
        });
    }
    accessors
}

/// What the API carrying a static data member's setter is named after:
/// `<generated>_autocxx_static_setter`.
const STATIC_SETTER_ROLE: &str = "static_setter";

/// The stub documenting on its class why a static data member has no
/// accessors.
fn member_refusal<P: crate::conversion::api::AnalysisPhase>(
    name: ApiName,
    member: &StaticMember,
    err: ConvertErrorFromCpp,
) -> Api<P> {
    Api::IgnoredItem {
        name,
        err,
        ctx: Some(ErrorContext::new_for_method(
            member.class.get_final_ident(),
            make_ident(&member.cpp_name),
        )),
    }
}

/// The opaque holder standing for a `const` reference to a variable of type
/// `cpp_ty`, made if this is the first variable of that type and found if it is
/// not.
///
/// The C++ definition is written the way `bindgen` writes a template
/// instantiation rather than as a string, so that the C++ codegen renders it
/// with the nesting and the unshadowing aliases it knows about and this phase
/// does not - and so that the string it does derive here is the same hash key
/// the type converter would derive for the same instantiation.
fn holder_for(
    cpp_ty: &QualifiedName,
    name_map: &CppNameMap,
    holders: &mut HashMap<String, Option<QualifiedName>>,
    names: &mut NameIndex,
    new_holders: &mut ApiVec<PodPhase>,
) -> Result<QualifiedName, ConvertErrorFromCpp> {
    let payload = cpp_ty.to_type_path();
    let rs_definition: Type = parse_quote! {
        std::reference_wrapper < __bindgen_marker_Const < #payload > >
    };
    let cpp_definition = name_map.spell_type(&rs_definition, Render::Written)?;
    // Only a holder which already carries this surface can be reused: a
    // concrete type for the same C++ specialization made by the type converter
    // - which a header can ask for by writing the specialization out - carries
    // no accessors, and handing that one back would produce a getter whose
    // result has no `get`.
    if let Some(existing) = holders.get(&cpp_definition) {
        return existing
            .clone()
            .ok_or_else(|| ConvertErrorFromCpp::StaticDataHolderAlreadyTaken(cpp_ty.clone()));
    }
    let stem = generated_names::concrete_type(&cpp_definition);
    let name = names.allocate_item(
        &Namespace::new(),
        &stem,
        Entry::generated(Kind::Holder, Phase::Statics),
    );
    holders.insert(cpp_definition.clone(), Some(name.clone()));
    new_holders.push(Api::ConcreteType {
        name: ApiName::new_from_qualified_name(name.clone()),
        rs_definition: Some(Box::new(rs_definition)),
        cpp_definition,
        holder_surface: Some(HolderSurface::ConstRef {
            payload: Box::new(syn::Type::Path(payload).into()),
            deps: std::iter::once(cpp_ty.clone()).collect(),
        }),
        // Filled in by `decorate_types_with_constructor_deps`, as for every
        // other concrete type.
        constructor_and_allocator_deps: Vec::new(),
        // The payload of a `const T&` holder is a type which was itself
        // converted, so an incomplete one was turned down before we got here.
        incomplete_argument: None,
        provenance: ConcreteProvenance::Written,
        std_container: None,
    });
    Ok(name)
}

/// The getter of a variable whose type reaches Rust as an opaque one, which
/// hands back the holder referring to it.
///
/// A variable's getter takes the variable's `ApiName`, so a `generate!`
/// directive naming the variable is answered by this and the user writes
/// `ffi::BOB()` where a POD variable would have been `ffi::BOB`. A static data
/// member's is an associated function of its class instead, `Anna::BOB()`.
fn holder_getter(
    name: ApiName,
    variable: CppVariable,
    member: Option<&StaticMember>,
    holder: &QualifiedName,
) -> Api<PodPhase> {
    let holder_path = holder.to_type_path();
    let doc = format!(
        "Reads the C++ variable `{}`. autocxx generated this getter because \
         the variable's type reaches Rust as an opaque one, which Rust cannot \
         be handed by value; what comes back refers to the variable rather \
         than copying it.",
        variable.to_cpp_name_for_diagnostics()
    );
    let fun = variable_accessor(
        name.name.get_final_ident(),
        &doc,
        parse_quote! {},
        parse_quote! { -> #holder_path },
        CppFunctionBody::VariableRead {
            name: variable,
            unsynchronized: false,
        },
        Vec::new(),
        None,
    );
    let fun = match member {
        Some(member) => fun.member_of(&member.class),
        None => fun,
    };
    let name = match member {
        Some(member) => ApiName::new_from_qualified_name_and_cpp_name(
            name.name,
            Some(CppOriginalName::from_data_member_name(&member.rust_name)),
        ),
        None => name,
    };
    Api::Function {
        fun: Box::new(fun),
        name,
        analysis: (),
    }
}

/// Each variable of function pointer type becomes a getter under the
/// variable's own name, returning the `Option<unsafe extern "C" fn(..)>` a
/// returned function pointer is, and, where C++ may write to the variable, an
/// `unsafe` setter `set_<name>` taking one as a parameter's `_fn` entry point
/// does. Reading a variable C++ may write is `unsafe` too, as reading any
/// other pointer variable is: nothing orders it against a write on another
/// thread. Of a `thread_local` variable, both reach the calling thread's.
pub fn function_pointer_variables(
    apis: ApiVec<NullPhase>,
    signatures: &FunctionSignatures,
    parse_callback_results: &ParseCallbackResults,
) -> ApiVec<NullPhase> {
    let mut results = ApiVec::new();
    for api in apis.into_iter() {
        let Api::Static {
            name,
            cpp_ty,
            name_is_cpp_name,
            member,
            reach,
        } = api
        else {
            results.push(api);
            continue;
        };
        // A static data member's signature is recorded under the name bindgen
        // generated it as.
        let generated = member
            .as_ref()
            .map_or(&name.name, |member| &member.generated);
        let Some((signature, mutable)) =
            signatures.at_static(generated.get_namespace(), generated.get_final_item())
        else {
            results.push(Api::Static {
                name,
                cpp_ty,
                name_is_cpp_name,
                member,
                reach,
            });
            continue;
        };
        if !name_is_cpp_name {
            let err = ConvertErrorFromCpp::StaticDataWithUnknownCppName(name.name.clone());
            let ctx = Some(ErrorContext::new_for_item(name.name.get_final_ident()));
            results.push(Api::IgnoredItem { name, err, ctx });
            continue;
        }
        let function_type = ParamSignature {
            signature: signature.clone(),
            passing: Passing::Value,
            function_value: false,
            non_null: false,
        };
        let attributes = parse_callback_results.value_attributes(
            generated,
            name.cpp_name_if_present()
                .map(|cpp_name| cpp_name.for_validation()),
        );
        let accessors = match member {
            Some(member) => member_function_pointer_accessors(name, &member, &function_type),
            None => variable_function_pointer_accessors(name, mutable, &function_type),
        };
        for accessor in accessors {
            let accessor = match reach {
                VariableReach::FileCopy { .. }
                | VariableReach::PerThread { internal: true, .. } => reading_internal(accessor),
                VariableReach::Symbol
                | VariableReach::PerThread {
                    internal: false, ..
                } => accessor,
            };
            results.push(naming_the_variable(accessor, &attributes));
        }
    }
    results
}

/// The getter and, where C++ may write it, the setter of a variable of
/// function pointer type at namespace scope.
fn variable_function_pointer_accessors(
    name: ApiName,
    mutable: bool,
    function_type: &ParamSignature,
) -> Vec<Api<NullPhase>> {
    let ns = name.name.get_namespace().clone();
    let variable = name.name.clone();
    let read = format!(
        "Reads the C++ variable `{}`, a function pointer.",
        variable.to_cpp_name()
    );
    let mut accessors = vec![Api::Function {
        fun: Box::new(variable_accessor(
            variable.get_final_ident(),
            &read,
            parse_quote! {},
            parse_quote! { -> *mut ::std::os::raw::c_void },
            CppFunctionBody::VariableRead {
                name: CppVariable::Namespaced(variable.clone()),
                unsynchronized: mutable,
            },
            Vec::new(),
            Some(function_type.clone()),
        )),
        name,
        analysis: (),
    }];
    if mutable {
        let setter = make_ident(generated_names::field_setter(variable.get_final_item()));
        let write = format!(
            "Writes the C++ variable `{}`, a function pointer.",
            variable.to_cpp_name()
        );
        accessors.push(Api::Function {
            name: ApiName::new(&ns, setter.clone()),
            fun: Box::new(
                variable_accessor(
                    setter,
                    &write,
                    parse_quote! { value: *mut ::std::os::raw::c_void },
                    parse_quote! {},
                    CppFunctionBody::VariableWrite(CppVariable::Namespaced(variable.clone())),
                    vec![Some(ParamSignature {
                        function_value: true,
                        ..function_type.clone()
                    })],
                    None,
                )
                .answering_to(&variable),
            ),
            analysis: (),
        });
    }
    accessors
}

/// The same for a static data member of function pointer type, as associated
/// functions of its class.
fn member_function_pointer_accessors(
    name: ApiName,
    member: &StaticMember,
    function_type: &ParamSignature,
) -> Vec<Api<NullPhase>> {
    let variable = CppVariable::Member {
        class: member.class.clone(),
        name: member.cpp_name.clone(),
    };
    let read = getter_doc(
        format!(
            "Reads the C++ static data member `{}`, a function pointer.",
            variable.to_cpp_name_for_diagnostics()
        ),
        member,
    );
    let mut accessors = vec![Api::Function {
        fun: Box::new(
            variable_accessor(
                name.name.get_final_ident(),
                &read,
                parse_quote! {},
                parse_quote! { -> *mut ::std::os::raw::c_void },
                CppFunctionBody::VariableRead {
                    name: variable.clone(),
                    unsynchronized: member.mutable,
                },
                Vec::new(),
                Some(function_type.clone()),
            )
            .member_of(&member.class),
        ),
        name: ApiName::new_from_qualified_name_and_cpp_name(
            name.name,
            Some(CppOriginalName::from_data_member_name(&member.rust_name)),
        ),
        analysis: (),
    }];
    if member.mutable && member.withheld_setter.is_none() {
        let setter = member_setter_name(member);
        let write = format!(
            "Writes the C++ static data member `{}`, a function pointer.",
            variable.to_cpp_name_for_diagnostics()
        );
        accessors.push(Api::Function {
            fun: Box::new(
                variable_accessor(
                    setter.get_final_ident(),
                    &write,
                    parse_quote! { value: *mut ::std::os::raw::c_void },
                    parse_quote! {},
                    CppFunctionBody::VariableWrite(variable),
                    vec![Some(ParamSignature {
                        function_value: true,
                        ..function_type.clone()
                    })],
                    None,
                )
                .member_of(&member.class),
            ),
            name: ApiName::new_from_qualified_name_and_cpp_name(
                setter,
                Some(CppOriginalName::of_data_member_setter(&member.cpp_name)),
            ),
            analysis: (),
        });
    }
    accessors
}

/// `read`, and why there is no setter where one is withheld.
fn getter_doc(read: String, member: &StaticMember) -> String {
    match &member.withheld_setter {
        Some(withheld) if member.mutable => format!("{read}\n\n{withheld}"),
        _ => read,
    }
}

/// The name of the API carrying a static data member's setter.
fn member_setter_name(member: &StaticMember) -> QualifiedName {
    QualifiedName::new(
        member.generated.get_namespace(),
        make_ident(generated_names::companion(
            member.generated.get_final_item(),
            STATIC_SETTER_ROLE,
        )),
    )
}

/// `accessor`, carrying what C++ wrote on the variable it reads or writes:
/// naming the accessor names the variable.
fn naming_the_variable<P: crate::conversion::api::AnalysisPhase>(
    mut accessor: Api<P>,
    attributes: &AttributeFacts,
) -> Api<P> {
    if let Api::Function { fun, .. } = &mut accessor {
        fun.facts.attributes = attributes.clone();
    }
    accessor
}

/// `accessor`, naming a static data member whose symbol has hidden visibility
/// and no definition in the translation unit where `hidden_elsewhere` says so:
/// the function analysis refuses it, as it would a function so declared.
fn linked_elsewhere<P: crate::conversion::api::AnalysisPhase>(
    mut accessor: Api<P>,
    hidden_elsewhere: bool,
) -> Api<P> {
    if let Api::Function { fun, .. } = &mut accessor {
        fun.facts.hidden_elsewhere = hidden_elsewhere;
    }
    accessor
}

trait AnswersTo {
    /// This accessor, kept by a directive naming `variable`.
    fn answering_to(self, variable: &QualifiedName) -> Self;

    /// This accessor, as a static member function of `class`.
    fn member_of(self, class: &QualifiedName) -> Self;
}

impl AnswersTo for FuncToConvert {
    fn answering_to(mut self, variable: &QualifiedName) -> Self {
        self.original_name = Some(CppOriginalName::from_data_member_name(
            variable.get_final_item(),
        ));
        self
    }

    fn member_of(mut self, class: &QualifiedName) -> Self {
        self.self_ty = Some(class.clone());
        self.facts.method_kind = Some(CppMethodKind::Static);
        self
    }
}

fn variable_accessor(
    ident: crate::minisyn::Ident,
    doc: &str,
    inputs: syn::punctuated::Punctuated<syn::FnArg, syn::token::Comma>,
    output: syn::ReturnType,
    body: CppFunctionBody,
    function_type_params: Vec<Option<ParamSignature>>,
    function_type_return: Option<ParamSignature>,
) -> FuncToConvert {
    let doc: syn::Attribute = parse_quote! { #[doc = #doc] };
    FuncToConvert {
        provenance: Provenance::SynthesizedOther,
        ident,
        doc_attrs: vec![doc.into()],
        inputs: crate::minisyn::minisynize_punctuated(inputs),
        variadic: false,
        output: output.into(),
        vis: parse_quote! { pub },
        original_name: None,
        self_ty: None,
        synthesized_this_type: None,
        add_to_trait: None,
        synthetic_cpp: Some((body, CppFunctionKind::Function)),
        omitted_argument_form_of: None,
        function_type_params,
        function_type_return,
        facts: FunctionFacts::default(),
    }
}
