// Copyright 2020 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use super::is_base_field_name;
use crate::conversion::analysis::cv_policy::{self, CvPosition, CvShape, Decision, Object};
use crate::conversion::apivec::ApiVec;
use crate::{conversion::ConvertErrorFromCpp, known_types::known_types};
use crate::{
    conversion::{
        analysis::tdef::TypedefPhase,
        api::{Api, TypedefKind},
        type_helpers::{
            is_pointer_like, strip_layout_markers, unqualified_array_element_type, unwrap_bitfield,
            unwrap_function_pointer, unwrap_has_opaque,
        },
    },
    types::{AnonymousNamespaces, Namespace, QualifiedName},
    ParseCallbackResults,
};
use autocxx_parser::IncludeCppConfig;
use std::collections::{HashMap, HashSet};
use syn::{ItemStruct, Type};

#[derive(Clone)]
enum PodState {
    UnsafeToBePod(String),
    SafeToBePod,
    IsPod,
    IsAlias(QualifiedName),
}

#[derive(Clone)]
struct StructDetails {
    state: PodState,
    dependent_structs: Vec<QualifiedName>,
}

/// A type some struct's POD-ness depends on, together with the field bindgen
/// wrote it for.
///
/// The field name is carried because the type sometimes is not one C++ ever
/// spelled: bindgen writes a marker newtype where it could not name the real
/// type, and a refusal which names the marker sends the reader looking for a
/// type that is in nobody's headers. The field is what they can find.
struct FieldDependency {
    /// bindgen's name for the field, where it wrote one.
    field: Option<String>,
    ty: QualifiedName,
}

impl StructDetails {
    const fn new(state: PodState) -> Self {
        Self {
            state,
            dependent_structs: Vec::new(),
        }
    }
}

/// Type which is able to check whether it's safe to make a type
/// fully representable by cxx. For instance if it is a struct containing
/// a struct containing a `std::string`, the answer is no, because that
/// `std::string` contains a self-referential pointer.
/// It is possible that this is duplicative of the information stored
/// elsewhere in the `Api` list and could possibly be removed or simplified.
/// In general this is one of the oldest parts of autocxx and
/// the code here could quite possibly be simplified by reusing code
/// elsewhere.
pub struct ByValueChecker {
    // Mapping from type name to whether it is safe to be POD
    results: HashMap<QualifiedName, StructDetails>,
    /// Types which inherit at least one base virtually. Such a type's layout
    /// is not the layout of the fields bindgen shows: the virtual base sits at
    /// an offset the object carries at runtime, and bindgen writes no field for
    /// the base. It writes one for the pointer which finds it only where the
    /// class needs a vtable pointer of its own - which `has_vtable` below
    /// already refuses on - and where the pointer comes from a base instead,
    /// all that is left is anonymous padding.
    virtually_inherited: HashSet<QualifiedName>,
    /// Types bindgen reported a base class for. Read together with the field
    /// bindgen writes in place of the base fields, so that a C++ member which
    /// happens to be spelled like that field cannot be mistaken for one.
    has_bases: HashSet<QualifiedName>,
    /// Types with a `volatile` bitfield. A bitfield has no field of its own -
    /// a run of them shares one allocation unit - so nothing in the struct
    /// bindgen emitted says the qualifier is there, and the walk over field
    /// types below cannot see it. bindgen reports it per member instead.
    volatile_bitfields: HashSet<QualifiedName>,
    /// Types with a `volatile` member which is not a bitfield, as bindgen
    /// reported it. The field such a member gets carries bindgen's marker only
    /// where the qualifier is written on the member: `typedef volatile
    /// uint32_t Reg; Reg status;` puts it on the alias's target, the field is
    /// emitted as the alias, and the walk over field types below resolves that
    /// to a plain `u32`. The report reads the member's type through its
    /// aliases, so it is what says the qualifier is there.
    volatile_members: HashSet<QualifiedName>,
    /// A member C++ may overlap with others, of each class which has one.
    overlapping_members: HashMap<QualifiedName, String>,
    /// Structs bindgen wrote generic. A field or base holding a specialization
    /// names the template alone, whose type parameters nothing here binds.
    class_templates: HashSet<QualifiedName>,
    /// The alignment of each struct bindgen reported a layout for, by which
    /// `base_in_tail_padding` judges the bases of a class.
    alignments: HashMap<QualifiedName, usize>,
    /// The fields of each class with bases which are C++ data members, so
    /// that one spelled like a base field is not read as a base.
    member_fields: HashMap<QualifiedName, HashSet<String>>,
    /// How many direct bases each class with bases has, empty ones included.
    base_counts: HashMap<QualifiedName, usize>,
    /// Classes with a data member packing moved off its alignment.
    misaligned_members: HashSet<QualifiedName>,
    anonymous_namespaces: AnonymousNamespaces,
}

impl ByValueChecker {
    pub fn new() -> Self {
        let mut results = HashMap::new();
        for (tn, by_value_safe) in known_types().get_pod_safe_types() {
            let safety = if by_value_safe {
                PodState::IsPod
            } else {
                PodState::UnsafeToBePod(format!("type {tn} is not safe for POD"))
            };
            results.insert(tn.clone(), StructDetails::new(safety));
        }
        Self {
            results,
            virtually_inherited: HashSet::new(),
            has_bases: HashSet::new(),
            volatile_bitfields: HashSet::new(),
            volatile_members: HashSet::new(),
            overlapping_members: HashMap::new(),
            class_templates: HashSet::new(),
            alignments: HashMap::new(),
            member_fields: HashMap::new(),
            anonymous_namespaces: AnonymousNamespaces::default(),
            base_counts: HashMap::new(),
            misaligned_members: HashSet::new(),
        }
    }

    /// Scan APIs to work out which are by-value safe. Constructs a [`ByValueChecker`]
    /// that others can use to query the results.
    pub(crate) fn new_from_apis(
        apis: &ApiVec<TypedefPhase>,
        config: &IncludeCppConfig,
        parse_callback_results: &ParseCallbackResults,
    ) -> Result<Self, ConvertErrorFromCpp> {
        let mut byvalue_checker = Self::new();
        byvalue_checker.anonymous_namespaces =
            parse_callback_results.anonymous_namespaces().clone();
        byvalue_checker.virtually_inherited = parse_callback_results
            .types_inheriting_virtually()
            .cloned()
            .collect();
        byvalue_checker.has_bases = parse_callback_results.types_with_bases().cloned().collect();
        byvalue_checker.alignments = apis
            .iter()
            .filter_map(|api| match api {
                Api::Struct { details, .. } => details
                    .layout
                    .map(|layout| (api.name().clone(), layout.align)),
                _ => None,
            })
            .collect();
        byvalue_checker.base_counts = byvalue_checker
            .has_bases
            .iter()
            .filter_map(|name| {
                let bases = parse_callback_results.get_bases(name)?;
                Some((name.clone(), bases.count))
            })
            .collect();
        byvalue_checker.misaligned_members = apis
            .iter()
            .map(Api::name)
            .filter(|name| parse_callback_results.has_misaligned_data_member(name))
            .cloned()
            .collect();
        byvalue_checker.member_fields = byvalue_checker
            .has_bases
            .iter()
            .map(|name| {
                let fields = parse_callback_results
                    .data_members(name)
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|member| member.name.clone())
                    .collect();
                (name.clone(), fields)
            })
            .collect();
        let with_volatile_member = |bitfield: bool| -> HashSet<QualifiedName> {
            apis.iter()
                .map(Api::name)
                .filter(|name| {
                    parse_callback_results
                        .data_members(name)
                        .unwrap_or_default()
                        .iter()
                        .any(|member| member.is_bitfield == bitfield && member.is_volatile)
                })
                .cloned()
                .collect()
        };
        byvalue_checker.volatile_bitfields = with_volatile_member(true);
        byvalue_checker.volatile_members = with_volatile_member(false);
        byvalue_checker.overlapping_members = apis
            .iter()
            .map(Api::name)
            .filter_map(|name| {
                let (member, _) = parse_callback_results
                    .data_member_attributes(name)
                    .find(|(_, facts)| facts.overlaps())?;
                Some((name.clone(), member.to_owned()))
            })
            .collect();
        for blocklisted in config.get_blocklist() {
            let tn = QualifiedName::new_from_cpp_name(blocklisted);
            let safety = PodState::UnsafeToBePod(format!("type {tn} is on the blocklist"));
            byvalue_checker
                .results
                .insert(tn, StructDetails::new(safety));
        }
        // As we do this analysis, we need to be aware that structs
        // may depend on other types. Ideally we'd use the depth first iterator
        // but that's awkward given that our ApiPhase does not yet have a fixed
        // list of field/base types. Instead, we'll iterate first over non-struct
        // types and then over structs, in an order we work out for ourselves.
        for api in apis.iter() {
            match api {
                Api::Typedef { analysis, .. } => {
                    let name = api.name();
                    // Whatever this typedef names: the substitute for a type we
                    // know about (`uint32_t` -> `u32`), or else the name as
                    // written, which may be another typedef or a struct we're
                    // also processing. Either way the typedef is POD exactly
                    // when its target is, so we record the link and let
                    // `satisfy_requests` walk the chain. See google/autocxx#264.
                    let typedef_target = match analysis.kind {
                        TypedefKind::Type(ref type_item) => match type_item.ty.as_ref() {
                            Type::Path(typ) => Some(QualifiedName::from_type_path(typ)),
                            _ => None,
                        },
                        TypedefKind::Use(ref ty) => match **ty {
                            crate::minisyn::Type(Type::Path(ref typ)) => {
                                Some(QualifiedName::from_type_path(typ))
                            }
                            _ => None,
                        },
                    }
                    .map(|target_tn| {
                        known_types()
                            .consider_substitution(&target_tn)
                            .map_or(target_tn, |typ| QualifiedName::from_type_path(&typ))
                    });
                    // A typedef to a raw pointer is trivially
                    // copyable regardless of pointee, exactly like a
                    // directly written pointer field; previously it
                    // fell through to "typedef to a complex type" and
                    // poisoned containing PODs. See google/autocxx#1368.
                    // A C function pointer is the same story, and reaches us
                    // as `Option<unsafe extern "C" fn(..)>` rather than as a
                    // pointer, so it has to be spotted before the name of that
                    // `Option` is taken for the target of an alias.
                    // See google/autocxx#1494.
                    let target_is_pointer = match analysis.kind {
                        TypedefKind::Type(ref type_item) => is_pointer_like(type_item.ty.as_ref()),
                        TypedefKind::Use(ref ty) => is_pointer_like(ty),
                    };
                    match typedef_target {
                        _ if target_is_pointer => {
                            byvalue_checker
                                .results
                                .insert(name.clone(), StructDetails::new(PodState::IsPod));
                        }
                        Some(target) => {
                            byvalue_checker.results.insert(
                                name.clone(),
                                StructDetails::new(PodState::IsAlias(target)),
                            );
                        }
                        None => byvalue_checker.ingest_nonpod_type(name.clone()),
                    }
                }
                Api::Enum { name, .. }
                    if byvalue_checker.anonymous_namespaces.declare(&name.name) =>
                {
                    byvalue_checker.results.insert(
                        name.name.clone(),
                        StructDetails::new(anonymous_namespace_problem(&name.name)),
                    );
                }
                Api::Enum { .. } | Api::ExternCppType { pod: true, .. } => {
                    byvalue_checker
                        .results
                        .insert(api.name().clone(), StructDetails::new(PodState::IsPod));
                }
                _ => {}
            }
        }
        for (def, ns) in Self::structs_in_dependency_order(apis) {
            byvalue_checker.ingest_struct(def, ns);
        }
        // A `pod!` may name a nested type the way C++ does - `Outer::Inner` -
        // where we know it by the flattened `Outer_Inner` bindgen gave it, so
        // resolve through the names the APIs themselves answer to rather than
        // splitting the string and hoping. See google/autocxx#1422.
        let names_by_spelling: HashMap<String, QualifiedName> = apis
            .iter()
            .flat_map(|api| {
                let name = api.name();
                api.name_info()
                    .cpp_spellings()
                    .chain(api.name_info().keyword_cpp_spelling())
                    .map(move |spelling| (spelling, name.clone()))
            })
            .collect();
        let pod_requests = config
            .get_pod_requests()
            .map(|ty| {
                names_by_spelling
                    .get(ty)
                    .cloned()
                    .unwrap_or_else(|| QualifiedName::new_from_cpp_name(ty))
            })
            .collect();
        byvalue_checker
            .satisfy_requests(pod_requests)
            .map_err(ConvertErrorFromCpp::UnsafePodType)?;
        Ok(byvalue_checker)
    }

    /// The structs among `apis`, ordered so that a struct comes after every
    /// struct it holds a field of.
    ///
    /// [`Self::ingest_struct`] decides a struct's POD-ness once and for all,
    /// looking each field type up in `results` as it goes, so a field type it
    /// has not reached yet counts as "isn't known" and poisons the struct
    /// permanently. Bindgen's own order is nearly always right, because C++
    /// requires a type to be complete before anything holds it by value and so
    /// the definition comes first - but not for a nested class, which bindgen
    /// hoists out to the same module as the class enclosing it and may emit
    /// afterwards. Sorting first is what makes the verdict independent of
    /// where the definition happened to land.
    ///
    /// Only fields naming another struct in this same list are followed:
    /// enums, typedefs and known types are settled by the pass before this
    /// one, and a pointer field is not a dependency at all. Held-by-value
    /// fields cannot form a cycle - a struct cannot contain itself - but if
    /// one ever appeared it would simply be emitted where it was reached
    /// rather than followed round for ever.
    fn structs_in_dependency_order(apis: &ApiVec<TypedefPhase>) -> Vec<(&ItemStruct, &Namespace)> {
        #[derive(Clone, Copy, PartialEq)]
        enum Progress {
            Unseen,
            /// Reached, and somewhere below us on the stack, so anything
            /// naming it again is naming a cycle.
            UnderWay,
            Ordered,
        }

        let structs: Vec<(&QualifiedName, &ItemStruct)> = apis
            .iter()
            .filter_map(|api| match api {
                Api::Struct { details, .. } => Some((api.name(), &*details.item)),
                _ => None,
            })
            .collect();
        let positions: HashMap<&QualifiedName, usize> = structs
            .iter()
            .enumerate()
            .map(|(position, (name, _))| (*name, position))
            .collect();
        let mut order = Vec::with_capacity(structs.len());
        let mut progress = vec![Progress::Unseen; structs.len()];
        // An explicit stack rather than recursion: the depth is the depth of
        // the user's own type nesting, which nothing here bounds. The flag
        // says which of the two visits this is - on the way down, or back up
        // with every dependency already ordered.
        let mut stack = Vec::new();
        for root in 0..structs.len() {
            if progress[root] != Progress::Unseen {
                continue;
            }
            stack.push((root, false));
            while let Some((position, coming_back_up)) = stack.pop() {
                if coming_back_up {
                    progress[position] = Progress::Ordered;
                    let (name, def) = structs[position];
                    order.push((def, name.get_namespace()));
                    continue;
                }
                if progress[position] != Progress::Unseen {
                    // Ordered already, or reached again by a second route
                    // before we got to it.
                    continue;
                }
                progress[position] = Progress::UnderWay;
                // Back on the stack beneath everything it depends on, to be
                // ordered once they are all out of the way.
                stack.push((position, true));
                for field in Self::get_field_dependencies(structs[position].1) {
                    if let Some(&dependency) = positions.get(&field.ty) {
                        if progress[dependency] == Progress::Unseen {
                            stack.push((dependency, false));
                        }
                    }
                }
            }
        }
        order
    }

    fn ingest_struct(&mut self, def: &ItemStruct, ns: &Namespace) {
        // For this struct, work out whether it _could_ be safe as a POD.
        let tyname = QualifiedName::new(ns, def.ident.clone().into());
        let shown = tyname.to_cpp_name_for_diagnostics();
        // Settled before the fields are walked, because a bitfield is not among
        // them: a run of bitfields is one allocation unit, and the accessors
        // bindgen writes over it are what carry the member's own type. A POD
        // struct re-exports those accessors as they stand, and they read and
        // write the bits without any of what `volatile` asked for. The walk
        // below only ever replaces this with a problem of its own.
        let mut field_safety_problem = if self.anonymous_namespaces.declare(&tyname) {
            anonymous_namespace_problem(&tyname)
        } else if refused_by_volatile(
            CvPosition::PodBitfield,
            self.volatile_bitfields.contains(&tyname),
        ) {
            PodState::UnsafeToBePod(format!(
                "Type {shown} could not be POD because it has a `volatile` bitfield. Rust \
                 has no volatile type, only volatile reads and writes, so the accessors \
                 would read and write the bits as if the qualifier were not there. Add a \
                 C++ accessor which performs the volatile access, and bind that."
            ))
        } else if refused_by_volatile(
            CvPosition::PodMember,
            self.volatile_members.contains(&tyname),
        ) {
            // A member whose `volatile` the walk below may not find on the
            // field: see `volatile_members`.
            volatile_member_problem(&tyname)
        } else if let Some(member) = self.overlapping_members.get(&tyname) {
            PodState::UnsafeToBePod(format!(
                "Type {shown} could not be POD because its member `{member}` is \
                 `[[no_unique_address]]`: C++ may place it over other members, where no \
                 Rust field can be. Without the POD request it binds as a non-POD type."
            ))
        } else {
            PodState::SafeToBePod
        };
        let fieldlist = Self::get_field_dependencies(def);
        for dependency in &fieldlist {
            let ty_id = &dependency.ty;
            match self.results.get(ty_id) {
                None if ty_id.get_final_item() == "__BindgenUnionField" => {
                    field_safety_problem = PodState::UnsafeToBePod(format!(
                        "Type {shown} could not be POD because it is a union"
                    ));
                    break;
                }
                // A `volatile` member. Rust expresses volatility in the access
                // and never in the type, so a POD struct - whose fields are
                // ordinary Rust fields - would hand out reads and writes the
                // compiler may cache, reorder or elide. The type stays
                // bindable, opaquely, and the member is then reachable through
                // the accessor analysis, which gives one of scalar type a
                // by-value getter performing the volatile read in C++ and
                // refuses the rest by name.
                None if refused_by_volatile(
                    CvPosition::PodMember,
                    ty_id.get_final_item() == "__bindgen_marker_Volatile",
                ) =>
                {
                    field_safety_problem = volatile_member_problem(&tyname);
                    break;
                }
                // A `long double` or `__float128` member. The Rust stand-in
                // for either has the right size and the wrong calling
                // convention - a struct of one 16-byte float is passed in an
                // SSE register where a struct of one 16-byte integer is not -
                // so a struct holding one cannot cross by value either. The
                // arm below would conclude the same thing anyway, naming the
                // marker rather than the type.
                None if matches!(
                    ty_id.get_final_item(),
                    "__bindgen_marker_LongDouble" | "__bindgen_marker_Float128"
                ) =>
                {
                    let cpp = if ty_id.get_final_item() == "__bindgen_marker_LongDouble" {
                        "long double"
                    } else {
                        "__float128"
                    };
                    field_safety_problem = PodState::UnsafeToBePod(format!(
                        "Type {shown} could not be POD because it has a `{cpp}` member, \
                         which Rust has no type for - see the error for a `{cpp}` in a \
                         signature"
                    ));
                    break;
                }
                // Where the field's type is one of bindgen's marker newtypes,
                // say what the marker means about the field: naming it would
                // send the reader looking for a type in nobody's headers.
                // An anonymous struct or union member, whose type bindgen names
                // `Outer__bindgen_ty_N` and autocxx makes no `Api` of.
                None if ty_id.get_final_item().contains("__bindgen_ty_") => {
                    field_safety_problem = PodState::UnsafeToBePod(format!(
                        "Type {shown} could not be POD because it has an anonymous struct or \
                         union member, which autocxx holds by value in no class. `generate!` \
                         still binds {shown}; only holding it by value is out."
                    ));
                    break;
                }
                None => {
                    field_safety_problem = PodState::UnsafeToBePod(
                        marker_field_reason(&tyname, dependency, &self.has_bases).unwrap_or_else(
                            || {
                                format!(
                                "Type {shown} could not be POD because its dependent type {} isn't known",
                                ty_id.to_cpp_name_for_diagnostics()
                            )
                            },
                        ),
                    );
                    break;
                }
                Some(_) if self.class_templates.contains(ty_id) => {
                    let subject = field_subject(&tyname, dependency, &self.has_bases);
                    let template = ty_id.to_cpp_name_for_diagnostics();
                    field_safety_problem = PodState::UnsafeToBePod(format!(
                        "Type {shown} could not be POD because {subject} a specialization of \
                         the class template {template}, and autocxx holds no class template \
                         specialization by value. `generate!` still binds {shown}; only \
                         holding it by value is out."
                    ));
                    break;
                }
                Some(deets) => {
                    if let PodState::UnsafeToBePod(reason) = &deets.state {
                        let new_reason = format!(
                            "Type {shown} could not be POD because its dependent type {} isn't safe to be POD. Because: {reason}",
                            ty_id.to_cpp_name_for_diagnostics()
                        );
                        field_safety_problem = PodState::UnsafeToBePod(new_reason);
                        break;
                    }
                }
            }
        }
        if def.generics.type_params().next().is_some() {
            self.class_templates.insert(tyname.clone());
            field_safety_problem = PodState::UnsafeToBePod(format!(
                "Type {shown} could not be POD because it is a class template, and autocxx \
                 holds no class template specialization by value."
            ));
        }
        if Self::has_vtable(def) {
            let reason = format!("Type {shown} could not be POD because it has virtual functions.");
            field_safety_problem = PodState::UnsafeToBePod(reason);
        }
        if self.misaligned_members.contains(&tyname) {
            // An alignment attribute on the class can restore the size and
            // alignment packing took away, so bindgen writes the struct
            // unpacked and the moved member lands elsewhere in Rust.
            let reason = format!(
                "Type {shown} could not be POD because packing puts one of its data members at \
                 an offset the member's alignment does not divide, and Rust cannot lay out a \
                 class which is both packed and given an alignment of its own. `generate!` \
                 still binds {shown}; only holding it by value is out."
            );
            field_safety_problem = PodState::UnsafeToBePod(reason);
        }
        // A polymorphic class's bases are opaque bytes too where bindgen cannot
        // read the first one, which its virtual functions explain better.
        if self.has_bases.contains(&tyname)
            && Self::bases_are_opaque_bytes(def)
            && !Self::has_vtable(def)
        {
            // The loop above already refused this - `__bindgen_marker_Opaque`
            // is not a type autocxx knows - but says so in terms of the marker
            // rather than of what happened. bindgen writes this one field in
            // place of the base fields when the target left the bases less
            // room than fields of their own types would take up, which is a
            // layout Rust cannot spell with a field per base; the bases are
            // bytes from here on, so nothing in the class can be read by
            // value. Asking whether the class has bases at all keeps a C++
            // member which happens to be spelled `__bindgen_bases` from being
            // read as one of those.
            let reason = format!(
                "Type {shown} could not be POD because the C++ compiler leaves its base \
                 classes less room than fields of their own types would take up, so the bases \
                 have no Rust type."
            );
            field_safety_problem = PodState::UnsafeToBePod(reason);
        }
        let base_fields = if self.has_bases.contains(&tyname) {
            self.base_types(&tyname, def).len()
        } else {
            0
        };
        let several_bases = base_fields > 0
            && self
                .base_counts
                .get(&tyname)
                .map_or(base_fields, |count| (*count).max(base_fields))
                > 1;
        if let Some((earlier, later)) = several_bases
            .then(|| self.base_in_tail_padding(&tyname, def))
            .flatten()
        {
            let earlier = earlier.to_cpp_name_for_diagnostics();
            let later = later.to_cpp_name_for_diagnostics();
            // Only the target knows whether `later` really sits inside
            // `earlier`'s tail padding, and libclang reports base offsets only
            // from version 20; a field of `earlier`'s type puts it after all
            // of `earlier`, and the class's size need not differ.
            let reason = format!(
                "Type {shown} could not be POD because its base class {later} is less aligned \
                 than the base class {earlier} before it. The C++ compiler may place {later} \
                 inside the tail padding of {earlier}, and autocxx cannot see whether it did, \
                 while a Rust field for {later} always follows the whole of {earlier}. \
                 `generate!` still binds {shown}; only holding it by value is out."
            );
            field_safety_problem = PodState::UnsafeToBePod(reason);
        } else if several_bases {
            // Beside another base, a base with data sits where the target
            // put it, which `#pragma pack`, `__attribute__((packed))`, an
            // alignment specifier anywhere among the bases, reuse of tail
            // padding or two empty subobjects of one type can each move,
            // while hiding it from the class's size and alignment; libclang
            // reports base offsets only from version 20.
            let reason = format!(
                "Type {shown} could not be POD because it has more than one base class and at \
                 least one of them has data. The C++ compiler places such a base where the \
                 target's layout rules put it, which packing, alignment specifiers, tail padding \
                 reuse and empty bases of the same type can each move away from where a Rust \
                 field of the base's type would be, and autocxx cannot see the offsets. \
                 `generate!` still binds {shown}; only holding it by value is out."
            );
            field_safety_problem = PodState::UnsafeToBePod(reason);
        }
        if self.virtually_inherited.contains(&tyname) {
            // Not a conservative guess: a virtual base is at an offset the
            // object carries at runtime, so the fields above are not this
            // type's layout, and holding it by value in Rust would copy
            // something else. Nothing else here can see it - a virtual base
            // gets no field for `get_field_dependencies` to find.
            let reason = format!(
                "Type {shown} could not be POD because it inherits a base class virtually."
            );
            field_safety_problem = PodState::UnsafeToBePod(reason);
        }
        let mut my_details = StructDetails::new(field_safety_problem);
        my_details.dependent_structs = fieldlist.into_iter().map(|field| field.ty).collect();
        self.results.insert(tyname, my_details);
    }

    fn ingest_nonpod_type(&mut self, tyname: QualifiedName) {
        let new_reason = format!(
            "Type {} is a typedef to a complex type",
            tyname.to_cpp_name_for_diagnostics()
        );
        self.results.insert(
            tyname,
            StructDetails::new(PodState::UnsafeToBePod(new_reason)),
        );
    }

    fn satisfy_requests(&mut self, mut requests: Vec<QualifiedName>) -> Result<(), String> {
        // Typedefs whose target hasn't settled yet, and which we've therefore
        // put back on the queue behind that target. Meeting the same typedef
        // here twice means its target still isn't settled after we asked for
        // it, i.e. the chain of typedefs is circular and never will settle, so
        // we must complain rather than spin round for ever.
        let mut aliases_awaiting_target: HashSet<QualifiedName> = HashSet::new();
        while let Some(ty_id) = requests.pop() {
            let deets = self.results.get_mut(&ty_id);
            let mut alias_to_consider = None;
            match deets {
                None => {
                    return Err(format!(
                        "Unable to make {} POD because we never saw a struct definition",
                        ty_id.to_cpp_name_for_diagnostics()
                    ))
                }
                Some(deets) => match &deets.state {
                    PodState::UnsafeToBePod(error_msg) => return Err(error_msg.clone()),
                    PodState::IsPod => {}
                    PodState::SafeToBePod => {
                        deets.state = PodState::IsPod;
                        requests.extend_from_slice(&deets.dependent_structs);
                    }
                    PodState::IsAlias(target_type) => {
                        alias_to_consider = Some(target_type.clone());
                    }
                },
            }
            // Do the following outside the match to avoid borrow checker violation.
            if let Some(alias) = alias_to_consider {
                match self.results.get(&alias).map(|deets| &deets.state) {
                    // The target's state is final, so this typedef is POD
                    // exactly when its target is. Adopt that state and go
                    // round again, which reports any error against the
                    // typedef in the normal way.
                    Some(state @ (PodState::IsPod | PodState::UnsafeToBePod(_))) => {
                        let state = match state {
                            PodState::UnsafeToBePod(reason) => PodState::UnsafeToBePod(format!(
                                "Type {} could not be POD because it is a typedef to {}. Because: {reason}",
                                ty_id.to_cpp_name_for_diagnostics(),
                                alias.to_cpp_name_for_diagnostics()
                            )),
                            state => state.clone(),
                        };
                        self.results
                            .get_mut(&ty_id)
                            .expect("we matched on this entry a moment ago")
                            .state = state;
                        requests.push(ty_id);
                    }
                    // The target is a struct nobody has asked about yet, or
                    // another typedef: settle it first, then come back to
                    // this one. We pop from the back, so the target has to go
                    // on last.
                    Some(PodState::SafeToBePod | PodState::IsAlias(_)) => {
                        if !aliases_awaiting_target.insert(ty_id.clone()) {
                            return Err(format!(
                                "Unable to make {} POD because it is part of a circular chain of typedefs",
                                ty_id.to_cpp_name_for_diagnostics()
                            ));
                        }
                        requests.push(ty_id);
                        requests.push(alias);
                    }
                    // Every struct, enum and typedef we know of is already in
                    // `results` by now, so a target we can't find is one we
                    // never generated - blocklisted, or ignored earlier on.
                    None => {
                        return Err(format!(
                            "Unable to make {} POD because it is a typedef to {}, which we know nothing about",
                            ty_id.to_cpp_name_for_diagnostics(),
                            alias.to_cpp_name_for_diagnostics()
                        ))
                    }
                }
            }
        }
        Ok(())
    }

    /// Return whether a given type is POD (i.e. can be represented by value in Rust) or not.
    /// Unless we've got a definite record that it _is_, we return false.
    /// Some types won't be in our `results` map. For example: (a) `AutocxxConcrete` types
    /// which we've synthesized; (b) types we couldn't parse but returned ignorable
    /// errors so that we could continue. Assume non-POD for all such cases.
    pub fn is_pod(&self, ty_id: &QualifiedName) -> bool {
        matches!(
            self.results.get(ty_id),
            Some(StructDetails {
                state: PodState::IsPod,
                dependent_structs: _,
            })
        )
    }

    /// This is a miniature version of the analysis in `super::get_struct_field_types`.
    /// It would be nice to unify them. However, this version only cares about spotting
    /// fields which may be non-POD, so can largely concern itself with the type a
    /// field names - through any number of array dimensions, since an array holds
    /// its elements by value.
    fn get_field_dependencies(def: &ItemStruct) -> Vec<FieldDependency> {
        let mut results = Vec::new();
        for f in &def.fields {
            if f.ident
                .as_ref()
                .is_some_and(|id| id.to_string().starts_with("__bindgen_padding_"))
            {
                // Bytes bindgen inserted to reproduce the C++ layout. They
                // hold nothing, so they neither block POD-ness nor depend on
                // any type we'd have to settle first. Say so by name rather
                // than by type: long or over-aligned padding is written as an
                // `__BindgenOpaqueArray`, which this walk cannot settle.
                continue;
            }
            // `T arr[N]` holds N of `T` by value, so `T` decides whether the
            // field can be POD exactly as it would for a plain field of it -
            // with one exception, below.
            // A `const` field is laid out exactly as the type it qualifies,
            // and so is the array a `std::array` was lowered to, so bindgen's
            // markers for them decide nothing here; what they wrap does. The
            // array one has to come off before `field_is_array` below, or a
            // `std::array` field stops being an array to this walk.
            let field_ty = strip_layout_markers(&f.ty);
            let field_is_array = matches!(field_ty, Type::Array(_));
            match unqualified_array_element_type(field_ty) {
                Type::Path(p) => {
                    if unwrap_bitfield(p).is_some() {
                        // A bitfield allocation unit is a byte array with
                        // accessors, so likewise.
                        continue;
                    }
                    if unwrap_function_pointer(p).is_some() {
                        // A C function pointer, which bindgen writes as
                        // `Option<unsafe extern "C" fn(..)>`. Copying the field
                        // copies a pointer, so it neither blocks POD-ness nor
                        // names a type we have to settle first - and the name it
                        // does bear, `std::option::Option`, is one we know nothing
                        // about. See google/autocxx#1494.
                        continue;
                    }
                    if field_is_array && unwrap_has_opaque(p).is_some() {
                        // An array of a type bindgen could not name, and so
                        // replaced by a blob of bytes of the right size and
                        // alignment. Arrays were invisible to this walk
                        // altogether until it learned to follow them, so an
                        // array of a blob has always been accepted here; a blob
                        // written as a plain field has always been refused,
                        // because the marker's name is one this knows nothing
                        // about. `test_array_of_blob_is_pod` and
                        // `test_plain_blob_field_is_not_pod` pin the two
                        // answers.
                        //
                        // The integration fixture which used to arrive here
                        // named its element through a using-declaration, which
                        // bindgen now resolves, so it no longer does - see
                        // `test_pod_array_of_concrete_instantiation_is_refused`,
                        // which is what that fixture became. The unit tests
                        // above are what pin this arm.
                        //
                        // Those two answers disagree, and reconciling them is
                        // not a question about arrays. A small blob is unwrapped
                        // to the integer of the same width, so making a POD of
                        // one hands safe Rust a writable field of a type whose
                        // C++ original may accept fewer values than the integer
                        // does - `bool` being the sharp case. Deciding whether
                        // to refuse both forms is therefore a soundness question
                        // about blobs, and is left exactly as it was rather than
                        // being settled as a side effect of following arrays.
                        continue;
                    }
                    results.push(FieldDependency {
                        field: f.ident.as_ref().map(std::string::ToString::to_string),
                        ty: QualifiedName::from_type_path(p),
                    });
                }
                // A pointer. Copying the field copies the pointer, whatever it
                // points at, so it neither blocks POD-ness nor names a type we
                // have to settle first. A C++ reference reaches us as a pointer
                // wrapped in `__bindgen_marker_Reference`, which is a path and
                // so goes through the arm above.
                Type::Ptr(_) => {}
                // Anything else contributes nothing. The only other shape
                // `TypeConverter::convert_type` accepts is a Rust reference,
                // which bindgen does not write for a field - it writes a
                // pointer inside `__bindgen_marker_Reference`, which is a path
                // and goes through the arm above - so in practice nothing
                // reaches here. A shape that did would be permitted into a POD
                // rather than refused, which is why the two arms above are
                // written out rather than folded into this one.
                _ => {}
            }
        }
        results
    }

    fn has_vtable(def: &ItemStruct) -> bool {
        for f in &def.fields {
            if f.ident.as_ref().is_some_and(|id| id == "vtable_") {
                return true;
            }
        }
        false
    }

    /// The first pair of adjacent bases, in declaration order, whose second is
    /// less aligned than its first: the only arrangement in which the second
    /// can start inside the first's tail padding, since a class's size is its
    /// data rounded up to its alignment. `None` where an alignment is unknown.
    fn base_in_tail_padding(
        &self,
        tyname: &QualifiedName,
        def: &ItemStruct,
    ) -> Option<(QualifiedName, QualifiedName)> {
        self.base_types(tyname, def).windows(2).find_map(|pair| {
            let [earlier, later] = pair else {
                return None;
            };
            let earlier_align = self.alignments.get(earlier)?;
            let later_align = self.alignments.get(later)?;
            (later_align < earlier_align).then(|| (earlier.clone(), later.clone()))
        })
    }

    /// The types of a class's base fields, in declaration order, through
    /// typedefs. A C++ data member spelled like a base field is not one.
    fn base_types(&self, tyname: &QualifiedName, def: &ItemStruct) -> Vec<QualifiedName> {
        let members = self.member_fields.get(tyname);
        def.fields
            .iter()
            .filter(|f| {
                f.ident.as_ref().is_some_and(|id| {
                    let id = id.to_string();
                    is_base_field_name(&id) && !members.is_some_and(|m| m.contains(&id))
                })
            })
            .filter_map(|f| match strip_layout_markers(&f.ty) {
                Type::Path(p) => Some(self.resolve_alias(QualifiedName::from_type_path(p))),
                _ => None,
            })
            .collect()
    }

    /// The type `name` finally names, through the typedefs recorded so far.
    /// A chain without a cycle visits each recorded name at most once.
    fn resolve_alias(&self, mut name: QualifiedName) -> QualifiedName {
        for _ in 0..self.results.len() {
            match self.results.get(&name).map(|details| &details.state) {
                Some(PodState::IsAlias(target)) => name = target.clone(),
                _ => break,
            }
        }
        name
    }

    /// Whether bindgen replaced this struct's base-class fields with the one
    /// opaque field it writes when the target's layout does not leave the
    /// bases room for their own types - see `third_party/patches/
    /// 18-base-class-extent.patch`.
    fn bases_are_opaque_bytes(def: &ItemStruct) -> bool {
        def.fields
            .iter()
            .any(|f| f.ident.as_ref().is_some_and(|id| id == "__bindgen_bases"))
    }
}

/// Why `tyname` cannot be POD, where the offending field's type is one of
/// bindgen's marker newtypes rather than a type C++ declared.
///
/// A marker - `__bindgen_marker_Opaque` and the two reference ones are the
/// shapes which get this far - is bindgen's encoding and is in nobody's
/// headers, so naming it sends the reader hunting for a type that does not
/// exist. The field is what they can find, so the refusal names that and says
/// what the marker records about it.
///
/// `None` for a type which is not a marker, leaving the caller to name it: an
/// ordinary type the reader can go and look at is exactly what should be named.
fn marker_field_reason(
    tyname: &QualifiedName,
    dependency: &FieldDependency,
    has_bases: &HashSet<QualifiedName>,
) -> Option<String> {
    // bindgen names the field it writes for a base subobject `_base`, `_base_1`
    // and so on (`ir/comp.rs`): `_base` or `_base_` plus digits, nothing else,
    // so a member like `_base_ref` is not read as one. Asking whether the type
    // has bases at all corroborates. A member literally named `_base` in a
    // class with bases stays ambiguous here; bindgen renames the field where
    // the two genuinely collide.
    let subject = field_subject(tyname, dependency, has_bases);
    let detail = match dependency.ty.get_final_item() {
        "__bindgen_marker_Opaque" => {
            "of a type autocxx could not name - a class template instantiation, usually - \
             so bindgen wrote it as a blob of bytes of the right size and alignment \
             instead. A blob is not a type Rust can hold by value"
        }
        "__bindgen_marker_Reference" | "__bindgen_marker_RValueReference" => {
            "a C++ reference, which autocxx has no POD field type for: bindgen writes a \
             raw pointer, and a public Rust field of one would let safe code point the \
             reference wherever it liked"
        }
        // Any other marker, so that a shape added later is described rather
        // than leaked under its internal name.
        name if name.starts_with("__bindgen_") => {
            "of a kind bindgen could only write under a marker of its own, which autocxx \
             has no Rust type for"
        }
        _ => return None,
    };
    let tyname = tyname.to_cpp_name_for_diagnostics();
    Some(format!(
        "Type {tyname} could not be POD because {subject} {detail}. `generate!` still \
         binds {tyname}; only holding it by value is out."
    ))
}

/// What `dependency` is to `tyname`, as the subject of a sentence: a base
/// class or a named member.
fn field_subject(
    tyname: &QualifiedName,
    dependency: &FieldDependency,
    has_bases: &HashSet<QualifiedName>,
) -> String {
    // bindgen names the field it writes for a base subobject `_base`, `_base_1`
    // and so on (`ir/comp.rs`): `_base` or `_base_` plus digits, nothing else,
    // so a member like `_base_ref` is not read as one. Asking whether the type
    // has bases at all corroborates. A member literally named `_base` in a
    // class with bases stays ambiguous here; bindgen renames the field where
    // the two genuinely collide.
    let is_base = has_bases.contains(tyname)
        && dependency.field.as_deref().is_some_and(|field| {
            field == "_base"
                || field
                    .strip_prefix("_base_")
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        });
    match (is_base, dependency.field.as_deref()) {
        (true, _) => "one of its base classes is".to_string(),
        (false, Some(field)) => format!("its member `{field}` is"),
        (false, None) => "one of its members is".to_string(),
    }
}

/// Why a type in an anonymous namespace cannot be POD: the generated C++
/// which checks that it may be would have to name it.
fn anonymous_namespace_problem(tyname: &QualifiedName) -> PodState {
    PodState::UnsafeToBePod(format!(
        "Type {} could not be POD. {}",
        tyname.to_cpp_name_for_diagnostics(),
        ConvertErrorFromCpp::TypeInAnonymousNamespace(tyname.clone())
    ))
}

/// Why a struct with a `volatile` member cannot be POD.
fn volatile_member_problem(tyname: &QualifiedName) -> PodState {
    PodState::UnsafeToBePod(format!(
        "Type {tyname} could not be POD because it has a `volatile` member. \
         Rust has no volatile type, only volatile reads and writes, so a \
         Rust field of one would be accessed as if the qualifier were not \
         there. Add a C++ accessor which performs the volatile access, and \
         bind that."
    ))
}

/// Whether the table refuses a class Rust would hold by value for a member
/// in `position` which is `volatile`.
const fn refused_by_volatile(position: CvPosition, is_volatile: bool) -> bool {
    matches!(
        cv_policy::decide(position, CvShape::new(false, is_volatile, Object::Any)),
        Decision::Refuse(_)
    )
}

#[cfg(test)]
mod tests {
    use super::{ByValueChecker, PodState, StructDetails};
    use crate::conversion::analysis::tdef::TypedefPhase;
    use crate::conversion::api::{Api, ApiName, StructDetails as ApiStructDetails};
    use crate::conversion::apivec::ApiVec;
    use crate::minisyn::ItemStruct;
    use crate::types::{Namespace, QualifiedName};
    use syn::parse_quote;

    fn ty_from_ident(id: &syn::Ident) -> QualifiedName {
        QualifiedName::new_from_cpp_name(&id.to_string())
    }

    /// An `Api::Struct` for `item`, in the global namespace, as the parse
    /// phase would have produced it.
    fn struct_api(item: ItemStruct) -> Api<TypedefPhase> {
        Api::Struct {
            name: ApiName::new(&Namespace::new(), item.ident.clone().into()),
            details: Box::new(ApiStructDetails {
                item,
                has_rvalue_reference_fields: false,
                layout: None,
                assignment_operators: Vec::new(),
            }),
            analysis: (),
        }
    }

    /// The names of the structs of `apis`, in the order they'd be ingested.
    fn ingest_order(apis: &ApiVec<TypedefPhase>) -> Vec<String> {
        ByValueChecker::structs_in_dependency_order(apis)
            .into_iter()
            .map(|(def, _)| def.ident.to_string())
            .collect()
    }

    /// Record `name` as a typedef to `target`, as `new_from_apis` does for an
    /// `Api::Typedef`.
    fn add_alias(bvc: &mut ByValueChecker, name: &str, target: &str) -> QualifiedName {
        let name = QualifiedName::new_from_cpp_name(name);
        bvc.results.insert(
            name.clone(),
            StructDetails::new(PodState::IsAlias(QualifiedName::new_from_cpp_name(target))),
        );
        name
    }

    #[test]
    fn test_primitive_by_itself() {
        let bvc = ByValueChecker::new();
        let t_id = QualifiedName::new_from_cpp_name("u32");
        assert!(bvc.is_pod(&t_id));
    }

    #[test]
    fn test_primitives() {
        let mut bvc = ByValueChecker::new();
        let t: ItemStruct = parse_quote! {
            struct Foo {
                a: i32,
                b: i64,
            }
        };
        let t_id = ty_from_ident(&t.ident);
        bvc.ingest_struct(&t, &Namespace::new());
        bvc.satisfy_requests(vec![t_id.clone()]).unwrap();
        assert!(bvc.is_pod(&t_id));
    }

    #[test]
    fn test_nested_primitives() {
        let mut bvc = ByValueChecker::new();
        let t: ItemStruct = parse_quote! {
            struct Foo {
                a: i32,
                b: i64,
            }
        };
        bvc.ingest_struct(&t, &Namespace::new());
        let t: ItemStruct = parse_quote! {
            struct Bar {
                a: Foo,
                b: i64,
            }
        };
        let t_id = ty_from_ident(&t.ident);
        bvc.ingest_struct(&t, &Namespace::new());
        bvc.satisfy_requests(vec![t_id.clone()]).unwrap();
        assert!(bvc.is_pod(&t_id));
    }

    #[test]
    fn test_with_up() {
        let mut bvc = ByValueChecker::new();
        let t: ItemStruct = parse_quote! {
            struct Bar {
                a: cxx::UniquePtr<CxxString>,
                b: i64,
            }
        };
        let t_id = ty_from_ident(&t.ident);
        bvc.ingest_struct(&t, &Namespace::new());
        bvc.satisfy_requests(vec![t_id.clone()]).unwrap();
        assert!(bvc.is_pod(&t_id));
    }

    #[test]
    fn test_with_cxxstring() {
        let mut bvc = ByValueChecker::new();
        let t: ItemStruct = parse_quote! {
            struct Bar {
                a: CxxString,
                b: i64,
            }
        };
        let t_id = ty_from_ident(&t.ident);
        bvc.ingest_struct(&t, &Namespace::new());
        assert!(bvc.satisfy_requests(vec![t_id]).is_err());
    }

    #[test]
    fn test_typedef_chain_to_primitive() {
        let mut bvc = ByValueChecker::new();
        let first = add_alias(&mut bvc, "first", "u32");
        let second = add_alias(&mut bvc, "second", "first");
        let third = add_alias(&mut bvc, "third", "second");
        bvc.satisfy_requests(vec![third.clone()]).unwrap();
        assert!(bvc.is_pod(&third));
        assert!(bvc.is_pod(&second));
        assert!(bvc.is_pod(&first));
    }

    #[test]
    fn test_typedef_to_struct_makes_both_pod() {
        let mut bvc = ByValueChecker::new();
        let t: ItemStruct = parse_quote! {
            struct Bob {
                a: u32,
            }
        };
        let bob = ty_from_ident(&t.ident);
        bvc.ingest_struct(&t, &Namespace::new());
        let horace = add_alias(&mut bvc, "Horace", "Bob");
        bvc.satisfy_requests(vec![horace.clone()]).unwrap();
        assert!(bvc.is_pod(&horace));
        // The struct behind the alias has to be POD as well, or we'd emit an
        // alias to an opaque type.
        assert!(bvc.is_pod(&bob));
    }

    #[test]
    fn test_typedef_to_non_pod_struct_is_rejected() {
        let mut bvc = ByValueChecker::new();
        let t: ItemStruct = parse_quote! {
            struct Bob {
                a: CxxString,
            }
        };
        bvc.ingest_struct(&t, &Namespace::new());
        let horace = add_alias(&mut bvc, "Horace", "Bob");
        assert!(bvc.satisfy_requests(vec![horace]).is_err());
    }

    #[test]
    fn test_circular_typedefs_are_rejected() {
        // Such a cycle can't be written in C++, but we must terminate rather
        // than chase it round for ever if bindgen ever hands us one.
        let mut bvc = ByValueChecker::new();
        let a = add_alias(&mut bvc, "A", "B");
        add_alias(&mut bvc, "B", "A");
        let err = bvc.satisfy_requests(vec![a]).unwrap_err();
        assert!(
            format!("{err:?}").contains("circular"),
            "error should name the cycle, was: {err:?}"
        );
    }

    #[test]
    fn test_self_referential_typedef_is_rejected() {
        let mut bvc = ByValueChecker::new();
        let a = add_alias(&mut bvc, "A", "A");
        let err = bvc.satisfy_requests(vec![a]).unwrap_err();
        assert!(
            format!("{err:?}").contains("circular"),
            "error should name the cycle, was: {err:?}"
        );
    }

    #[test]
    fn test_typedef_to_unknown_type_is_rejected() {
        let mut bvc = ByValueChecker::new();
        let a = add_alias(&mut bvc, "A", "SomethingWeNeverSaw");
        let err = bvc.satisfy_requests(vec![a]).unwrap_err();
        assert!(
            format!("{err:?}").contains("SomethingWeNeverSaw"),
            "error should name the missing target, was: {err:?}"
        );
    }

    /// bindgen hoists a nested class out into the module its enclosing class
    /// is in, and may emit it after that class. Ingesting in that order would
    /// look the nested type up before anything had recorded it and rule the
    /// enclosing struct out of being POD for good, so the structs are sorted
    /// by what they hold before any of them is ingested.
    #[test]
    fn test_struct_holding_one_defined_after_it() {
        let mut apis = ApiVec::<TypedefPhase>::new();
        apis.push(struct_api(parse_quote! {
            struct Outer {
                inner: Inner,
            }
        }));
        apis.push(struct_api(parse_quote! {
            struct Inner {
                a: u32,
            }
        }));
        assert_eq!(ingest_order(&apis), vec!["Inner", "Outer"]);
    }

    /// A struct held by a struct held by the first one. The middle one has to
    /// be settled between them, whichever order they arrive in.
    #[test]
    fn test_chain_of_structs_defined_in_reverse() {
        let mut apis = ApiVec::<TypedefPhase>::new();
        apis.push(struct_api(parse_quote! {
            struct A {
                b: B,
            }
        }));
        apis.push(struct_api(parse_quote! {
            struct B {
                c: C,
            }
        }));
        apis.push(struct_api(parse_quote! {
            struct C {
                a: u32,
            }
        }));
        assert_eq!(ingest_order(&apis), vec!["C", "B", "A"]);
    }

    /// Two structs each holding the other cannot be written in C++, but we
    /// must still terminate, and still offer every struct for ingestion, if
    /// bindgen ever hands us one.
    #[test]
    fn test_structs_holding_each_other() {
        let mut apis = ApiVec::<TypedefPhase>::new();
        apis.push(struct_api(parse_quote! {
            struct A {
                b: B,
            }
        }));
        apis.push(struct_api(parse_quote! {
            struct B {
                a: A,
            }
        }));
        let mut order = ingest_order(&apis);
        order.sort();
        assert_eq!(order, vec!["A", "B"]);
    }

    /// An array of a POD struct is as POD as one of it, and asking for the
    /// holder makes the element type POD in turn - otherwise the holder would
    /// have a field of a type cxx treats as opaque.
    #[test]
    fn test_array_of_struct_makes_element_pod() {
        let mut bvc = ByValueChecker::new();
        let inner: ItemStruct = parse_quote! {
            struct Inner {
                a: u32,
            }
        };
        let inner_id = ty_from_ident(&inner.ident);
        bvc.ingest_struct(&inner, &Namespace::new());
        let outer: ItemStruct = parse_quote! {
            struct Outer {
                arr: [Inner; 4],
                b: i64,
            }
        };
        let outer_id = ty_from_ident(&outer.ident);
        bvc.ingest_struct(&outer, &Namespace::new());
        bvc.satisfy_requests(vec![outer_id.clone()]).unwrap();
        assert!(bvc.is_pod(&outer_id));
        assert!(bvc.is_pod(&inner_id));
    }

    /// An array of something which can't be held by value in Rust makes the
    /// struct holding it just as unsafe as a plain field of it would. The
    /// element type has to be spelled the way the known-types database does,
    /// or the refusal would come from not recognising the name at all and the
    /// test would pass for any element type whatsoever.
    #[test]
    fn test_array_of_cxxstring() {
        let mut bvc = ByValueChecker::new();
        let t: ItemStruct = parse_quote! {
            struct Bar {
                a: [cxx::CxxString; 4],
                b: i64,
            }
        };
        let t_id = ty_from_ident(&t.ident);
        bvc.ingest_struct(&t, &Namespace::new());
        let err = bvc.satisfy_requests(vec![t_id]).unwrap_err();
        assert!(
            err.contains("isn't safe to be POD"),
            "should be refused for being unsafe, not for being unknown, was: {err}"
        );
    }

    /// C++ nests arrays for `T arr[2][3]`, so the walk has to peel off however
    /// many dimensions there are rather than just the one.
    #[test]
    fn test_array_of_arrays_of_cxxstring() {
        let mut bvc = ByValueChecker::new();
        let t: ItemStruct = parse_quote! {
            struct Bar {
                a: [[cxx::CxxString; 3]; 2],
                b: i64,
            }
        };
        let t_id = ty_from_ident(&t.ident);
        bvc.ingest_struct(&t, &Namespace::new());
        let err = bvc.satisfy_requests(vec![t_id]).unwrap_err();
        assert!(
            err.contains("isn't safe to be POD"),
            "should be refused for being unsafe, not for being unknown, was: {err}"
        );
    }

    /// An array of a type bindgen could not name, and so replaced with a blob
    /// of bytes, leaves the struct holding it POD. See `get_field_dependencies`, where
    /// this and the next test are the two halves of the asymmetry it describes.
    #[test]
    fn test_array_of_blob_is_pod() {
        let mut bvc = ByValueChecker::new();
        let t: ItemStruct = parse_quote! {
            struct Bar {
                arr: [__bindgen_marker_Opaque<u32>; 4usize],
                tail: u32,
            }
        };
        let t_id = ty_from_ident(&t.ident);
        bvc.ingest_struct(&t, &Namespace::new());
        bvc.satisfy_requests(vec![t_id.clone()]).unwrap();
        assert!(bvc.is_pod(&t_id));
    }

    /// The same blob written as a plain field is refused, and the refusal names
    /// the member rather than the marker: the marker is bindgen's encoding and
    /// is in no header the reader could go and look at.
    #[test]
    fn test_plain_blob_field_is_not_pod() {
        let mut bvc = ByValueChecker::new();
        let t: ItemStruct = parse_quote! {
            struct Bar {
                one: __bindgen_marker_Opaque<u32>,
                tail: u32,
            }
        };
        let t_id = ty_from_ident(&t.ident);
        bvc.ingest_struct(&t, &Namespace::new());
        let err = bvc.satisfy_requests(vec![t_id]).unwrap_err();
        assert!(
            err.contains("its member `one`") && err.contains("blob of bytes"),
            "should be refused for the member holding a blob, was: {err}"
        );
        assert!(
            !err.contains("__bindgen"),
            "the marker should not be named, was: {err}"
        );
    }

    /// The same blob as the field bindgen writes for a base subobject - the
    /// shape which found this defect: the base is a class template
    /// instantiation bindgen could not name, so the field is a blob, and the
    /// refusal has to say so rather than blame the marker.
    #[test]
    fn test_blob_base_field_names_the_base() {
        let mut bvc = ByValueChecker::new();
        let t: ItemStruct = parse_quote! {
            struct Bar {
                _base: __bindgen_marker_Opaque<[u8; 16usize]>,
            }
        };
        let t_id = ty_from_ident(&t.ident);
        bvc.has_bases.insert(t_id.clone());
        bvc.ingest_struct(&t, &Namespace::new());
        let err = bvc.satisfy_requests(vec![t_id]).unwrap_err();
        assert!(
            err.contains("one of its base classes"),
            "should be refused for the base, was: {err}"
        );
        assert!(
            !err.contains("__bindgen"),
            "the marker should not be named, was: {err}"
        );
    }

    /// A `_base`-looking field on a class bindgen reported no base for is a
    /// member C++ spelled that way, and is named as one.
    #[test]
    fn test_blob_field_spelled_like_a_base_is_still_a_member() {
        let mut bvc = ByValueChecker::new();
        let t: ItemStruct = parse_quote! {
            struct Bar {
                _base: __bindgen_marker_Opaque<[u8; 16usize]>,
            }
        };
        let t_id = ty_from_ident(&t.ident);
        bvc.ingest_struct(&t, &Namespace::new());
        let err = bvc.satisfy_requests(vec![t_id]).unwrap_err();
        assert!(
            err.contains("its member `_base`"),
            "should be refused for the member, was: {err}"
        );
    }

    /// A member whose name merely starts with `_base_` - a `_base_ref`, say -
    /// on a class which does have bases. Only `_base` and `_base_<digits>` are
    /// bindgen's base-subobject fields, so this is a member and must be blamed
    /// as one, `has_bases` notwithstanding.
    #[test]
    fn test_blob_member_with_base_prefix_is_still_a_member() {
        let mut bvc = ByValueChecker::new();
        let t: ItemStruct = parse_quote! {
            struct Bar {
                _base: u32,
                _base_ref: __bindgen_marker_Reference<*mut Inner>,
            }
        };
        let t_id = ty_from_ident(&t.ident);
        bvc.has_bases.insert(t_id.clone());
        bvc.ingest_struct(&t, &Namespace::new());
        let err = bvc.satisfy_requests(vec![t_id]).unwrap_err();
        assert!(
            err.contains("its member `_base_ref`"),
            "should be refused for the member, was: {err}"
        );
    }

    /// A C++ reference member, which reaches the same arm under the reference
    /// marker. Same mechanism, so the same fix: name the member, not bindgen's
    /// encoding of its type.
    #[test]
    fn test_reference_member_is_not_pod() {
        let mut bvc = ByValueChecker::new();
        let t: ItemStruct = parse_quote! {
            struct Bar {
                r: __bindgen_marker_Reference<*mut Inner>,
                tail: u32,
            }
        };
        let t_id = ty_from_ident(&t.ident);
        bvc.ingest_struct(&t, &Namespace::new());
        let err = bvc.satisfy_requests(vec![t_id]).unwrap_err();
        assert!(
            err.contains("its member `r`") && err.contains("C++ reference"),
            "should be refused for the reference member, was: {err}"
        );
        assert!(
            !err.contains("__bindgen"),
            "the marker should not be named, was: {err}"
        );
    }

    /// A field of `std::array<std::array<T, N>, M>`, whose marker bindgen puts
    /// on each layer: the inner one sits between two array layers, where
    /// `unqualified_array_element_type` peels it alongside the `const` marker.
    #[test]
    fn test_nested_std_array_field_is_pod() {
        let mut bvc = ByValueChecker::new();
        let t: ItemStruct = parse_quote! {
            struct Bar {
                rows: __bindgen_marker_StdArray<[__bindgen_marker_StdArray<[u32; 2usize]>; 3usize]>,
                tail: u32,
            }
        };
        let t_id = ty_from_ident(&t.ident);
        bvc.ingest_struct(&t, &Namespace::new());
        bvc.satisfy_requests(vec![t_id.clone()]).unwrap();
        assert!(bvc.is_pod(&t_id));
    }

    /// A `decltype(nullptr)` member, alone and as an array element, is the
    /// pointer its marker wraps.
    #[test]
    fn test_nullptr_field_is_pod() {
        let mut bvc = ByValueChecker::new();
        let t: ItemStruct = parse_quote! {
            struct Bar {
                p: __bindgen_marker_NullPtr<*const ::std::os::raw::c_void>,
                ps: [__bindgen_marker_NullPtr<*const ::std::os::raw::c_void>; 2usize],
                tail: u32,
            }
        };
        let t_id = ty_from_ident(&t.ident);
        bvc.ingest_struct(&t, &Namespace::new());
        bvc.satisfy_requests(vec![t_id.clone()]).unwrap();
        assert!(bvc.is_pod(&t_id));
    }

    /// The same field with an element which cannot be POD, which is what tells
    /// the peeling apart from its absence: the element refuses the struct, where
    /// the unpeeled marker refuses it for naming a type this knows nothing
    /// about. Both are refusals, so only the reason distinguishes them.
    #[test]
    fn test_nested_std_array_field_of_cxxstring_is_refused_for_its_element() {
        let mut bvc = ByValueChecker::new();
        let t: ItemStruct = parse_quote! {
            struct Bar {
                rows: __bindgen_marker_StdArray<
                    [__bindgen_marker_StdArray<[cxx::CxxString; 2usize]>; 3usize],
                >,
                tail: u32,
            }
        };
        let t_id = ty_from_ident(&t.ident);
        bvc.ingest_struct(&t, &Namespace::new());
        let err = bvc.satisfy_requests(vec![t_id]).unwrap_err();
        assert!(
            err.contains("isn't safe to be POD"),
            "should be refused for its element, not for naming the marker, was: {err}"
        );
        assert!(
            !err.contains("__bindgen_marker_StdArray"),
            "the marker should have been peeled off rather than read as the element \
             type, was: {err}"
        );
    }

    /// The element type of an array is a dependency for ordering purposes too,
    /// so a struct holding an array of one defined after it still has to be
    /// ingested second.
    #[test]
    fn test_struct_holding_array_of_one_defined_after_it() {
        let mut apis = ApiVec::<TypedefPhase>::new();
        apis.push(struct_api(parse_quote! {
            struct Outer {
                inner: [Inner; 4],
            }
        }));
        apis.push(struct_api(parse_quote! {
            struct Inner {
                a: u32,
            }
        }));
        assert_eq!(ingest_order(&apis), vec!["Inner", "Outer"]);
    }

    /// A bitfield allocation unit is a byte array with accessors, so it
    /// doesn't stop the struct holding it being POD - nor does the padding
    /// bindgen adds alongside, whose type nobody else has heard of.
    #[test]
    fn test_with_bitfield() {
        let mut bvc = ByValueChecker::new();
        let t: ItemStruct = parse_quote! {
            struct Foo {
                a: root::__BindgenBitfieldUnit<[u8; 4usize]>,
                b: i64,
                __bindgen_padding_0: __bindgen_marker_Opaque<u16>,
            }
        };
        let t_id = ty_from_ident(&t.ident);
        bvc.ingest_struct(&t, &Namespace::new());
        bvc.satisfy_requests(vec![t_id.clone()]).unwrap();
        assert!(bvc.is_pod(&t_id));
    }

    /// Every shape bindgen writes padding in leaves the struct POD.
    #[test]
    fn test_padding_shapes_are_pod() {
        use quote::ToTokens;
        use syn::Type;
        let shapes: [Type; 5] = [
            parse_quote! { __bindgen_marker_Opaque<u16> },
            parse_quote! { u16 },
            parse_quote! { [u8; 3usize] },
            parse_quote! { root::__BindgenOpaqueArray<[u8; 40usize]> },
            parse_quote! { root::__BindgenOpaqueArray8<[u8; 8usize]> },
        ];
        for shape in shapes {
            let mut bvc = ByValueChecker::new();
            let t: ItemStruct = parse_quote! {
                struct Foo {
                    a: u8,
                    __bindgen_padding_0: #shape,
                    b: u64,
                    __bindgen_padding_1: #shape,
                }
            };
            let t_id = ty_from_ident(&t.ident);
            bvc.ingest_struct(&t, &Namespace::new());
            bvc.satisfy_requests(vec![t_id.clone()]).unwrap();
            assert!(bvc.is_pod(&t_id), "{}", shape.to_token_stream());
        }
    }
}
