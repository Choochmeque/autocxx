// Copyright 2020 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

mod byvalue_checker;

use indexmap::map::IndexMap as HashMap;
use indexmap::set::IndexSet as HashSet;

use autocxx_parser::IncludeCppConfig;
use byvalue_checker::ByValueChecker;
use syn::{GenericArgument, ItemStruct, PathArguments, Type, TypePath, Visibility};

use crate::{
    conversion::{
        analysis::type_converter::{
            self, add_analysis, attach_deferred_holder_surfaces, TypeConversionContext,
            TypeConverter,
        },
        api::{AnalysisPhase, Api, ApiName, NestedCppNames, NullPhase, StructDetails, TypeKind},
        apivec::ApiVec,
        check_for_fatal_attrs,
        class_graph::{ClassGraph, UnboundAncestry, UnnamedBases},
        convert_error::{ConvertErrorWithContext, ErrorContext},
        error_reporter::convert_apis,
        type_helpers::{
            array_element_type, holds_std_array, is_opaque_blob, is_volatile_qualified,
        },
        ConvertErrorFromCpp,
    },
    known_types::known_types,
    parse_callbacks::{BaseClass, DataMember, SpecializationSpelling},
    types::{InvalidIdentError, Namespace, QualifiedName},
    vendored_bindgen::callbacks::InstantiationKind,
    ParseCallbackResults,
};

use super::tdef::{resolve_typedefs, typedef_targets, TypedefAnalysis, TypedefPhase};
use crate::conversion::concrete_probe::ConcreteNames;
use crate::conversion::name_index::{NameIndex, Phase};
use crate::conversion::parse::cpp_name_parts;

#[derive(std::fmt::Debug, Clone)]

pub struct FieldInfo {
    /// The field's name, as bindgen spelled it. Absent for the members of an
    /// anonymous union, which bindgen doesn't name. Only used to explain
    /// things to the user and to tell the fields bindgen adds apart, never to
    /// generate code.
    pub(crate) name: Option<String>,
    pub(crate) ty: Type,
    pub(crate) type_kind: type_converter::TypeKind,
    pub(crate) bindgen_opaque_data: bool,
    /// Whether this is a field bindgen adds which is no member of the C++
    /// class: the `_address` byte which gives an empty class a size, or the
    /// `vtable_` pointer of a polymorphic one.
    pub(crate) bindgen_synthetic: bool,
    /// Whether C++ declared the field itself `const`, as opposed to it
    /// pointing at something const. Deletes the implicitly declared default
    /// constructor unless the field also has a default member initializer;
    /// see `find_constructors_present`.
    pub(crate) is_const: bool,
    /// Whether C++ declared the field itself `volatile`, as opposed to it
    /// pointing at something volatile. For a field of class type that deletes
    /// the enclosing class's implicitly declared copy and move constructors,
    /// unless a constructor of the field's own type accepts the qualified
    /// source; see `find_constructors_present`.
    pub(crate) is_volatile: bool,
    /// Whether the field holds a lowered C++ `std::array` - as its own type,
    /// or as the element of a C array of them. `ty` spells a `std::array` and a
    /// C array alike, and they are not copied alike: one is a class, copied by
    /// calling a constructor, the other is copied element by element.
    pub(crate) holds_std_array: bool,
    /// Whether bindgen wrote a blob of bytes in place of the member's type,
    /// which says nothing of what C++ can do with the member.
    pub(crate) holds_blob: bool,
    /// The qualified name of the class template the member's type is a
    /// specialization of, as bindgen reported it. Where `holds_blob`, the one
    /// thing which says what the blob stands for.
    pub(crate) instantiated_template: Option<String>,
    /// Where the definition of that specialization comes from, as bindgen
    /// reported it. Only one instantiated from the primary template has the
    /// members bindgen reports for the template.
    pub(crate) instantiation: Option<InstantiationKind>,
    /// Whether C++ gave the field a default member initializer, `int x = 5;`.
    /// One stands in for whatever an implicitly declared default constructor
    /// would otherwise have had to do with the field.
    pub(crate) has_default_initializer: bool,
}

#[derive(std::fmt::Debug)]
pub struct PodAnalysis {
    pub(crate) kind: TypeKind,
    /// Every base class, whether or not bindgen generated a field for it.
    pub(crate) bases: HashSet<QualifiedName>,
    /// The subset of `bases` C++ inherits publicly. Only through one of these
    /// is a base's member reachable from outside the class, so this is the
    /// ancestry a caller sees; `bases` is the ancestry name lookup walks,
    /// which C++ runs before it applies access control at all.
    pub(crate) public_bases: HashSet<QualifiedName>,
    /// Whether this class has a base bindgen reported but could not name -
    /// a template instantiation, which it announces through no callback. Such
    /// a base is missing from `bases` above, so the sets there are known to be
    /// incomplete and the constructor analysis declines to run C++'s rules.
    /// Abstractness does not account for it: a pure virtual inherited from an
    /// unnameable base still goes unnoticed, exactly as every base did before
    /// bindgen reported any.
    pub(crate) has_unnamed_base: bool,
    /// How C++ spells each base which is a class template instantiation, where
    /// bindgen wrote a field for it with arguments autocxx can spell. Only
    /// explains things to the user; a base with no field (an empty one, or a
    /// virtual one) is not here.
    pub(crate) instantiation_bases: Vec<String>,
    /// The bases of `bases` bindgen reported, in its order, which `bases`
    /// does not keep.
    pub(crate) reported_bases: Vec<QualifiedName>,
    /// What bindgen reported of the bases [`Self::has_unnamed_base`] stands
    /// for.
    pub(crate) unnamed_bases: UnnamedBases,
    /// The classes above this one which autocxx does not bind, such as one a
    /// `block!` directive names, as bindgen reported them: they keep the
    /// class's ancestry whole in the class graph.
    pub(crate) unbound_ancestry: UnboundAncestry,
    /// What `instantiable!` directives naming the class template
    /// instantiations among its bases do for this class. Empty until the
    /// function analysis. Empty after it for a class no such directive
    /// reaches.
    pub(crate) instantiation_base_uses: InstantiationBaseUses,
    /// The subset of `bases` this type inherits virtually. Such a base is one
    /// subobject shared with everything else which inherits it virtually, so
    /// it sits at no fixed offset here, and a function overriding one of its
    /// pure virtuals overrides it for every class sharing it.
    pub(crate) virtual_bases: HashSet<QualifiedName>,
    /// Base classes for which we should create casts.
    /// That's just those which are on the allowlist,
    /// because otherwise we don't know whether they're
    /// abstract or not.
    pub(crate) castable_bases: HashSet<QualifiedName>,
    /// All field types. e.g. for `std::unique_ptr<A>`, this would include
    /// both `std::unique_ptr` and A
    pub(crate) field_deps: HashSet<QualifiedName>,
    /// Types within fields where we need a definition, e.g. for
    /// `std::unique_ptr<A>` it would just be `std::unique_ptr`.
    pub(crate) field_definition_deps: HashSet<QualifiedName>,
    pub(crate) field_info: Vec<FieldInfo>,
    /// The fields whose type the type converter turned down, each with the
    /// type bindgen wrote for it. They are members all the same, whose own
    /// special member functions decide the class's.
    pub(crate) unconverted_fields: Vec<FieldInfo>,
    /// The class's bitfield members. `field_info` has no entry for one:
    /// bindgen gives a run of bitfields a single allocation unit and accessors
    /// over it, so the only thing which says a bitfield exists, let alone what
    /// its own type was, is bindgen's per-member report.
    pub(crate) bitfields: Vec<DataMember>,
    pub(crate) num_generics: usize,
    /// The function pointer fields of a POD class whose signature autocxx
    /// does not bind, each with why: they keep their place and size as an
    /// `autocxx::UnboundFunctionPointer`. Filled in by function analysis.
    pub(crate) unbound_function_pointer_fields: Vec<(String, String)>,
}

/// The class template instantiations among a class's bases which an
/// `instantiable!` directive names, with what it does for the class.
#[derive(Debug, Clone, Default)]
pub struct InstantiationBaseUses {
    pub(crate) uses: Vec<InstantiationBaseUse>,
    /// Whether every base of the class autocxx cannot name is among `uses`.
    pub(crate) covers_every_unnamed_base: bool,
}

impl InstantiationBaseUses {
    /// Whether C++'s rules for the class's implicit special members can run
    /// over its bases, taking each instantiation among them as having what
    /// `instantiable!` claims for it.
    pub fn claims_special_members(&self) -> bool {
        self.covers_every_unnamed_base
            && self.uses.iter().all(|base| {
                matches!(
                    base.members,
                    InstantiationBaseMembers::Bound | InstantiationBaseMembers::NotPublic
                )
            })
    }
}

/// One class template instantiation among a class's bases, which an
/// `instantiable!` directive names.
#[derive(Debug, Clone)]
pub struct InstantiationBaseUse {
    /// How C++ spells the instantiation.
    pub(crate) base: String,
    /// How clang spells its canonical type, where bindgen could say.
    pub(crate) spelling: Option<SpecializationSpelling>,
    /// The concrete type the directive names.
    pub(crate) concrete: QualifiedName,
    pub(crate) members: InstantiationBaseMembers,
}

/// What becomes of the member functions a class inherits from an
/// [`InstantiationBaseUse`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstantiationBaseMembers {
    /// Bound on the class, each where its signature allows.
    Bound,
    /// Inherited privately or protectedly, so out of reach from outside.
    NotPublic,
    /// Defined by a partial specialization, whose members are not the
    /// template's.
    PartialSpecialization,
    /// Declared where the program spells it out, as an explicit
    /// specialization with members of its own or an explicit instantiation.
    ExplicitSpecialization,
    /// A specialization of a standard library template.
    Standard,
}

impl InstantiationBaseMembers {
    /// Why nothing is bound, for one which binds nothing.
    #[must_use]
    pub const fn refusal(self) -> Option<&'static str> {
        match self {
            Self::Bound => None,
            Self::NotPublic => Some("it is not a public base, so they are out of reach"),
            Self::PartialSpecialization => Some(
                "it is instantiated from a partial specialization, whose members are not the ones \
                 the class template declares",
            ),
            Self::ExplicitSpecialization => Some(
                "it is an explicit specialization or instantiation, which autocxx cannot tell \
                 apart. An explicit specialization declares members of its own",
            ),
            Self::Standard => Some(
                "it is a standard library template, whose instantiations autocxx binds through \
                 their own surface if at all",
            ),
        }
    }
}

/// Names the bases [`PodAnalysis::has_unnamed_base`] stands for, for a note:
/// by `spelled`, [`PodAnalysis::instantiation_bases`], where there are any.
pub fn describe_instantiation_bases(spelled: &[String]) -> String {
    match spelled {
        [] => {
            "a base class autocxx cannot name (a class template instantiation, usually)".to_owned()
        }
        [one] => format!("its base class `{one}`, a class template instantiation"),
        many => format!(
            "its base classes {}, which are class template instantiations",
            many.iter()
                .map(|base| format!("`{base}`"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

#[derive(std::fmt::Debug)]
pub struct PodPhase;

impl AnalysisPhase for PodPhase {
    type TypedefAnalysis = TypedefAnalysis;
    type StructAnalysis = PodAnalysis;
    type FunAnalysis = ();
    type SubclassAnalysis = ();
}

/// In our set of APIs, work out which ones are safe to represent
/// by value in Rust (e.g. they don't have a destructor) and record
/// as such. Return a set of APIs annotated with extra metadata,
/// and an object which can be used to query the POD status of any
/// type whether or not it's one of the [Api]s.
pub fn analyze_pod_apis(
    apis: ApiVec<TypedefPhase>,
    config: &IncludeCppConfig,
    parse_callback_results: &ParseCallbackResults,
    concrete_names: &ConcreteNames,
    names: &mut NameIndex,
) -> Result<ApiVec<PodPhase>, ConvertErrorFromCpp> {
    // This next line will return an error if any of the 'generate_pod'
    // directives from the user can't be met because, for instance,
    // a type contains a std::string or some other type which can't be
    // held safely by value in Rust.
    let byvalue_checker = ByValueChecker::new_from_apis(&apis, config, parse_callback_results)?;
    // A base class may be a nested type which the user allowlisted by the name
    // C++ gives it; see google/autocxx#1422.
    let typedef_targets = typedef_targets(&apis);
    // A typedef of a class autocxx does not bind is no API any more.
    let mut reported_targets = parse_callback_results.alias_targets().clone();
    reported_targets.extend(typedef_targets.clone());
    let base_context = BaseContext {
        nested_cpp_names: NestedCppNames::new(config, apis.iter().map(Api::name_info)),
        reported: parse_callback_results
            .class_graph()
            .resolved(&reported_targets),
        typedef_targets,
        bound: apis
            .iter()
            .filter(|api| matches!(api, Api::Struct { .. }))
            .map(Api::name)
            .cloned()
            .collect(),
    };
    let mut extra_apis = ApiVec::new();
    names.forget_items();
    names.note_items(apis.iter(), Phase::Types);
    let mut type_converter =
        TypeConverter::new(config, &apis, parse_callback_results, concrete_names, names);
    let mut results = ApiVec::new();
    convert_apis(
        apis,
        &mut results,
        Api::fun_unchanged,
        |name, details, ()| {
            analyze_struct(
                &byvalue_checker,
                &mut type_converter,
                &mut extra_apis,
                name,
                details,
                &base_context,
                parse_callback_results,
            )
        },
        |name, item| analyze_enum(name, item, parse_callback_results),
        Api::typedef_unchanged,
        Api::subclass_unchanged,
    );
    // Conceivably, the process of POD-analysing the first set of APIs could result
    // in us creating new APIs to concretize generic types.
    let extra_apis: ApiVec<PodPhase> = extra_apis.into_iter().map(add_analysis).collect();
    let mut more_extra_apis = ApiVec::new();
    convert_apis(
        extra_apis,
        &mut results,
        Api::fun_unchanged,
        |name, details, _| {
            analyze_struct(
                &byvalue_checker,
                &mut type_converter,
                &mut more_extra_apis,
                name,
                details,
                &base_context,
                parse_callback_results,
            )
        },
        |name, item| analyze_enum(name, item, parse_callback_results),
        Api::typedef_unchanged,
        Api::subclass_unchanged,
    );
    assert!(more_extra_apis.is_empty());
    // As in `convert_typedef_targets`: a surface this phase's conversions
    // worked out for a holder which already existed goes on it before this
    // converter is discarded.
    Ok(attach_deferred_holder_surfaces(
        &mut type_converter,
        results,
    ))
}

/// The types Rust may hold, and hand to and from C++, by value: the ones this
/// analysis found or was told are POD, plus the built-ins whose Rust and C++
/// spellings are the same object.
///
/// Everything else crosses in a `cxx::UniquePtr` or behind a reference, so
/// this set is what decides the shape of any signature autocxx writes for
/// itself as well as the ones it converts.
pub fn pod_safe_types(apis: &ApiVec<PodPhase>) -> HashSet<QualifiedName> {
    apis.iter()
        .filter_map(|api| match api {
            Api::Struct {
                analysis:
                    PodAnalysis {
                        kind: TypeKind::Pod,
                        ..
                    },
                ..
            } => Some(api.name().clone()),
            Api::Enum { .. } => Some(api.name().clone()),
            Api::ExternCppType { pod: true, .. } => Some(api.name().clone()),
            _ => None,
        })
        .chain(
            known_types()
                .get_pod_safe_types()
                .filter_map(|(tn, is_pod_safe)| if is_pod_safe { Some(tn) } else { None }),
        )
        .collect()
}

fn analyze_enum(
    name: ApiName,
    item: crate::conversion::api::EnumDefinition,
    parse_callback_results: &ParseCallbackResults,
) -> Result<Box<dyn Iterator<Item = Api<PodPhase>>>, ConvertErrorWithContext> {
    check_for_fatal_attrs(parse_callback_results, &name.name)?;
    Ok(Box::new(std::iter::once(Api::Enum { name, item })))
}

/// What the analysis of each class's bases needs to know of the others.
struct BaseContext<'a> {
    nested_cpp_names: NestedCppNames<'a>,
    typedef_targets: HashMap<QualifiedName, QualifiedName>,
    /// The classes autocxx binds.
    bound: HashSet<QualifiedName>,
    /// Every class bindgen reported, its bases resolved through the typedefs.
    reported: ClassGraph,
}

impl BaseContext<'_> {
    /// Whether the allowlist names `base`. The upcast is to the class a
    /// typedef base names, which the allowlist may name either way.
    fn admits(&self, base: &QualifiedName) -> bool {
        self.nested_cpp_names.is_on_allowlist(base)
            || self
                .nested_cpp_names
                .is_on_allowlist(&resolve_typedefs(&self.typedef_targets, base))
    }
}

fn analyze_struct(
    byvalue_checker: &ByValueChecker,
    type_converter: &mut TypeConverter,
    extra_apis: &mut ApiVec<NullPhase>,
    name: ApiName,
    details: Box<StructDetails>,
    base_context: &BaseContext<'_>,
    parse_callback_results: &ParseCallbackResults,
) -> Result<Box<dyn Iterator<Item = Api<PodPhase>>>, ConvertErrorWithContext> {
    let id = name.name.get_final_ident();
    check_for_fatal_attrs(parse_callback_results, &name.name)?;
    let data_members = parse_callback_results
        .data_members(&name.name)
        .unwrap_or_default();
    let FoundBases {
        bases,
        reported_bases,
        has_unnamed_base,
        instantiation_bases,
    } = get_bases(
        &name.name,
        &details.item,
        data_members,
        parse_callback_results,
    );
    let FieldFacts {
        deps: field_deps,
        definition_deps: field_definition_deps,
        info: mut field_info,
        unconverted: mut unconverted_fields,
        errors: field_conversion_errors,
    } = get_struct_field_types(
        type_converter,
        name.name.get_namespace(),
        &details.item,
        data_members,
        extra_apis,
    );
    add_reported_field_facts(&mut field_info, data_members);
    add_reported_field_facts(&mut unconverted_fields, data_members);
    let bitfields = data_members
        .iter()
        .filter(|member| member.is_bitfield)
        .cloned()
        .collect();
    let type_kind = if field_info.iter().any(|fi| fi.bindgen_opaque_data) {
        TypeKind::Opaque
    } else if byvalue_checker.is_pod(&name.name) {
        // It's POD so any errors encountered parsing its fields are important.
        // Let's not allow anything to be POD if it's got rvalue reference fields.
        if details.has_rvalue_reference_fields {
            return Err(ConvertErrorWithContext(
                ConvertErrorFromCpp::RValueReferenceField,
                Some(ErrorContext::new_for_item(id)),
            ));
        }
        if let Some(err) = field_conversion_errors.into_iter().next() {
            return Err(ConvertErrorWithContext(
                err,
                Some(ErrorContext::new_for_item(id)),
            ));
        }
        TypeKind::Pod
    } else {
        TypeKind::NonPod
    };
    let public_bases: HashSet<QualifiedName> = bases
        .iter()
        .filter(|(_, base)| base.is_public)
        .map(|(base, _)| base.clone())
        .collect();
    let castable_bases = public_bases
        .iter()
        .filter(|base| base_context.admits(base))
        .cloned()
        .collect();
    let virtual_bases = bases
        .iter()
        .filter(|(_, base)| base.is_virtual)
        .map(|(base, _)| base.clone())
        .collect();
    let num_generics = details.item.generics.params.len();
    let unnamed_bases = UnnamedBases::reported(&name.name, parse_callback_results);
    let unbound_ancestry = base_context
        .reported
        .unbound_ancestry(&name.name, |class| base_context.bound.contains(class));
    Ok(Box::new(std::iter::once(Api::Struct {
        name,
        details,
        analysis: PodAnalysis {
            kind: type_kind,
            bases: bases.into_keys().collect(),
            public_bases,
            has_unnamed_base,
            instantiation_bases,
            reported_bases,
            unnamed_bases,
            unbound_ancestry,
            instantiation_base_uses: InstantiationBaseUses::default(),
            virtual_bases,
            castable_bases,
            field_deps,
            field_definition_deps,
            field_info,
            unconverted_fields,
            bitfields,
            num_generics,
            unbound_function_pointer_fields: Vec::new(),
        },
    })))
}

/// What `get_struct_field_types` makes of the fields bindgen wrote for a
/// struct. The three collections all end up on the [`PodAnalysis`], which
/// documents each; the errors are read on the spot.
struct FieldFacts {
    deps: HashSet<QualifiedName>,
    definition_deps: HashSet<QualifiedName>,
    info: Vec<FieldInfo>,
    unconverted: Vec<FieldInfo>,
    errors: Vec<ConvertErrorFromCpp>,
}

/// Whether bindgen's field `f` stands for a data member, rather than a base
/// class (see [`is_base_field`]) or padding.
fn is_member(f: &syn::Field, data_members: &[DataMember]) -> bool {
    let Some(name) = f.ident.as_ref().map(ToString::to_string) else {
        return true;
    };
    if name.starts_with("__bindgen_padding") {
        return false;
    }
    !is_base_field(&name, data_members)
}

fn get_struct_field_types(
    type_converter: &mut TypeConverter,
    ns: &Namespace,
    s: &ItemStruct,
    data_members: &[DataMember],
    extra_apis: &mut ApiVec<NullPhase>,
) -> FieldFacts {
    let mut facts = FieldFacts {
        deps: HashSet::new(),
        definition_deps: HashSet::new(),
        info: Vec::new(),
        unconverted: Vec::new(),
        errors: Vec::new(),
    };
    let struct_type_params = s
        .generics
        .type_params()
        .map(|tp| tp.ident.clone())
        .collect();
    let type_conversion_context = TypeConversionContext::WithinStructField { struct_type_params };
    for f in &s.fields {
        let annotated = type_converter.convert_type(f.ty.clone(), ns, &type_conversion_context);
        match annotated {
            Ok(mut r) => {
                let is_const = r.is_const();
                extra_apis.append(&mut r.extra_apis);
                // Skip base classes represented as fields. Anything which wants to include bases can chain
                // those to the list we're building.
                //
                // Only those: an `_address` byte, a vtable pointer and an
                // opaque blob are recorded here, and `bindgen_opaque_data`
                // below is read off the blob's entry.
                if is_member(f, data_members) {
                    facts.deps.extend(r.types_encountered);
                    if let Type::Path(typ) = array_element_type(&r.ty) {
                        // Later analyses need to know about the field
                        // types where we need full definitions, as opposed
                        // to just declarations. That means just the outermost
                        // type path - and, for an array, its element type,
                        // since holding N of something by value needs its
                        // definition just as much as holding one does.
                        facts
                            .definition_deps
                            .insert(QualifiedName::from_type_path(typ));
                    }
                    facts.info.push(FieldInfo {
                        name: f.ident.as_ref().map(std::string::ToString::to_string),
                        is_const,
                        ty: r.ty,
                        type_kind: r.kind,
                        // Read off the type bindgen wrote rather than the
                        // converted one, which has no Rust spelling for the
                        // qualifier to survive into.
                        is_volatile: is_volatile_qualified(&f.ty),
                        // Two channels for the same fact, as for `is_const`,
                        // and each sees what the other cannot. The type
                        // bindgen wrote still has the C array layers of
                        // `std::array<T, N> a[2]`, which conversion flattens
                        // away; the converted type has been resolved through
                        // an alias, whose target carries the marker that
                        // `volatile A a` does not spell.
                        holds_std_array: holds_std_array(&f.ty) || r.is_std_array,
                        holds_blob: is_opaque_blob(&f.ty),
                        instantiated_template: None,
                        instantiation: None,
                        has_default_initializer: false,
                        bindgen_opaque_data: f
                            .ident
                            .as_ref()
                            .is_some_and(|id| id == "_bindgen_opaque_blob"),
                        bindgen_synthetic: is_bindgen_synthetic(f, data_members),
                    });
                }
            }
            Err(e) => {
                if is_member(f, data_members) {
                    facts.unconverted.push(FieldInfo {
                        name: f.ident.as_ref().map(std::string::ToString::to_string),
                        ty: f.ty.clone(),
                        type_kind: type_converter::TypeKind::Regular,
                        is_const: false,
                        is_volatile: is_volatile_qualified(&f.ty),
                        holds_std_array: holds_std_array(&f.ty),
                        holds_blob: is_opaque_blob(&f.ty) || reports_blob(&e),
                        instantiated_template: None,
                        instantiation: None,
                        has_default_initializer: false,
                        bindgen_opaque_data: false,
                        bindgen_synthetic: is_bindgen_synthetic(f, data_members),
                    });
                }
                facts.errors.push(e);
            }
        }
    }
    facts
}

/// Whether `err` refuses a type because bindgen wrote a blob of bytes for it,
/// or for what an alias of it names.
fn reports_blob(err: &ConvertErrorFromCpp) -> bool {
    match err {
        ConvertErrorFromCpp::InvalidIdent(InvalidIdentError::BindgenOpaqueType)
        | ConvertErrorFromCpp::BindgenOpaqueBlob(_) => true,
        ConvertErrorFromCpp::TypeContainingUngeneratableTypedef { reason, .. } => {
            reports_blob(reason)
        }
        _ => false,
    }
}

/// Fills in what bindgen reported about each member rather than rendered into
/// the field it emitted, joined on the name bindgen generated for it.
///
/// Bitfields are excluded from the join because they have no field here at
/// all, and their reported name is the one their *accessors* are built from -
/// which a real field may also hold, since C++ lets a member called `type`
/// and a member called `type_` coexist and bindgen mangles the first into the
/// second.
fn add_reported_field_facts(field_info: &mut [FieldInfo], data_members: &[DataMember]) {
    for field in field_info.iter_mut() {
        let Some(name) = field.name.as_ref() else {
            continue;
        };
        let Some(reported) = data_members
            .iter()
            .find(|member| !member.is_bitfield && member.name.as_ref() == Some(name))
        else {
            continue;
        };
        field.has_default_initializer = reported.has_default_member_initializer;
        // Two channels for the same fact, and each sees cases the other does
        // not. The marker survives an alias bindgen renders with it; the
        // report reads the member's type in bindgen's IR, where the qualifier
        // is still on whichever link of an alias chain C++ put it.
        field.is_const |= reported.is_const;
        // The other qualifier reaches us the same two ways, and the report is
        // the channel which sees one written on an alias: `typedef volatile
        // Inner vi;` is resolved through before the field's type is emitted,
        // so no marker lands on it.
        field.is_volatile |= reported.is_volatile;
        field
            .instantiated_template
            .clone_from(&reported.instantiated_template);
        field.instantiation = reported.instantiation;
    }
}

/// The base classes of a type.
///
/// bindgen reports every base through `denote_base_class`, including the ones
/// it generates no field for - a base it finds zero-sized, and a virtual base,
/// which the object reaches indirectly. Those two are invisible in the generated struct, so
/// reading bases off the fields alone concluded that
/// `struct D : Empty { int x; };` had no bases at all, and D then got its
/// implicit special members, its abstractness and its upcasts from the wrong
/// set of ancestors.
///
/// The `_base` fields are read as well, because bindgen's report is not the
/// only route in: `conversion_tests` hands the conversion phases bindgen
/// output it wrote by hand, with no callbacks behind it. A base which arrives
/// both ways is described by the report, which knows the C++ access specifier
/// rather than guessing it from the field's Rust visibility.
///
/// Only fields which [`is_base_field`] accepts are read.
///
/// A base field whose type has generic arguments is a class template
/// instantiation (or bindgen's opaque blob standing in for one), which the
/// report cannot name either. Its path without the arguments names the
/// template, which is not the base, so it counts as an unnamed base.
fn get_bases(
    name: &QualifiedName,
    item: &ItemStruct,
    data_members: &[DataMember],
    parse_callback_results: &ParseCallbackResults,
) -> FoundBases {
    let mut bases: HashMap<QualifiedName, BaseClass> = HashMap::new();
    let mut has_unnamed_base = false;
    let mut instantiation_bases = Vec::new();
    for field in &item.fields {
        let Type::Path(typ) = &field.ty else {
            continue;
        };
        let Some(field_name) = field.ident.as_ref().map(ToString::to_string) else {
            continue;
        };
        if !is_base_field(&field_name, data_members) {
            continue;
        }
        if has_generic_arguments(typ) {
            has_unnamed_base = true;
            instantiation_bases.extend(instantiation_spelling(typ));
            continue;
        }
        let base = QualifiedName::from_type_path(typ);
        bases.insert(
            base.clone(),
            BaseClass {
                name: base,
                is_virtual: false,
                is_public: matches!(field.vis, Visibility::Public(_)),
            },
        );
    }
    let reported = parse_callback_results.get_bases(name);
    let mut reported_bases = Vec::new();
    for base in reported.iter().flat_map(|bases| bases.named.iter()) {
        // A base which is somehow this class itself would make the class its
        // own ancestor, and `fields_and_bases_first` treats that as a
        // dependency cycle and panics. C++ has no such class, so the only way
        // to arrive at one is two classes sharing a name here: bindgen
        // flattens `Outer::Inner` to `Outer_Inner`, which a class actually
        // called `Outer_Inner` in the same namespace already answers to.
        if base.name == *name {
            continue;
        }
        reported_bases.push(base.name.clone());
        bases.insert(base.name.clone(), base.clone());
    }
    FoundBases {
        bases,
        reported_bases,
        has_unnamed_base: has_unnamed_base || reported.is_some_and(|bases| bases.any_unnamed),
        instantiation_bases,
    }
}

/// Whether `f` is a field bindgen writes which stands for no C++ member
/// (`ir/comp.rs`): the `_address` byte of an empty class, the `vtable_`
/// pointer of a polymorphic one, or the `_bitfield_N` storage of a run of
/// bitfields and the `_bindgen_align` field aligning a class which has them
/// (`codegen/mod.rs`), as opposed to a C++ member of that name. The
/// bitfields are read from bindgen's report.
fn is_bindgen_synthetic(f: &syn::Field, data_members: &[DataMember]) -> bool {
    f.ident.as_ref().is_some_and(|id| {
        let name = id.to_string();
        (matches!(name.as_str(), "_address" | "vtable_" | "_bindgen_align")
            || is_bitfield_unit_name(&name))
            && !data_members
                .iter()
                .any(|member| member.name.as_deref() == Some(name.as_str()))
    })
}

/// Whether bindgen would name a run of bitfields' storage `name`:
/// `_bitfield_` and the run's position (`codegen/mod.rs`).
fn is_bitfield_unit_name(name: &str) -> bool {
    name.strip_prefix("_bitfield_").is_some_and(|position| {
        !position.is_empty() && position.bytes().all(|b| b.is_ascii_digit())
    })
}

/// The fields bindgen gave those bases of `item` which it wrote with template
/// arguments, `root::B<T>`, by name and type in declaration order: the bases
/// [`get_bases`] counts as unnamed for that reason.
pub(crate) fn generic_base_fields<'i>(
    item: &'i ItemStruct,
    data_members: &[DataMember],
) -> Vec<(&'i syn::Ident, &'i TypePath)> {
    item.fields
        .iter()
        .filter_map(|field| match (&field.ty, field.ident.as_ref()) {
            (Type::Path(typ), Some(ident))
                if is_base_field(&ident.to_string(), data_members)
                    && has_generic_arguments(typ) =>
            {
                Some((ident, typ))
            }
            _ => None,
        })
        .collect()
}

/// Whether bindgen's field `name` stands for a base class: named as bindgen
/// names a base's (see [`is_base_field_name`]) and not reported as a data
/// member, which a member C++ named the same way is.
fn is_base_field(name: &str, data_members: &[DataMember]) -> bool {
    is_base_field_name(name)
        && !data_members
            .iter()
            .any(|member| member.name.as_deref() == Some(name))
}

/// Whether bindgen would name a base's field `name`: `_base` for the first
/// base, `_base_` and the base's position for the others (`ir/comp.rs`).
fn is_base_field_name(name: &str) -> bool {
    name == "_base"
        || name
            .strip_prefix("_base_")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// What [`get_bases`] found.
struct FoundBases {
    bases: HashMap<QualifiedName, BaseClass>,
    reported_bases: Vec<QualifiedName>,
    has_unnamed_base: bool,
    instantiation_bases: Vec<String>,
}

fn has_generic_arguments(typ: &TypePath) -> bool {
    typ.path
        .segments
        .iter()
        .any(|segment| !segment.arguments.is_none())
}

/// How C++ spells the instantiation `typ` which bindgen wrote for a base, if
/// it and each of its arguments is a builtin, a class path or the spelled
/// argument of a completed instantiation; `None` for anything else.
pub(crate) fn instantiation_spelling(typ: &TypePath) -> Option<String> {
    if typ.qself.is_some() {
        return None;
    }
    let last = typ.path.segments.last()?;
    if last.ident.to_string().starts_with("__bindgen") {
        return None;
    }
    if let Some(builtin) = builtin_spelling(typ) {
        return Some(builtin.to_owned());
    }
    if typ
        .path
        .segments
        .iter()
        .rev()
        .skip(1)
        .any(|segment| !segment.arguments.is_none())
    {
        return None;
    }
    let name = QualifiedName::from_type_path(typ).to_cpp_name();
    match &last.arguments {
        PathArguments::None => Some(name),
        PathArguments::AngleBracketed(arguments) => {
            let arguments = arguments
                .args
                .iter()
                .map(|argument| match argument {
                    // A completed instantiation's argument carries the
                    // header's spelling.
                    GenericArgument::Type(argument) => cpp_name_parts(argument)
                        .map(|(_, spelling)| spelling)
                        .or_else(|| match argument {
                            Type::Path(argument) => instantiation_spelling(argument),
                            _ => None,
                        }),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()?;
            Some(format!("{name}<{}>", arguments.join(", ")))
        }
        PathArguments::Parenthesized(_) => None,
    }
}

/// The C++ spelling of `typ` if it is a primitive bindgen writes as a Rust
/// one.
fn builtin_spelling(typ: &TypePath) -> Option<&'static str> {
    const BUILTINS: [(&str, &str); 24] = [
        ("bool", "bool"),
        ("c_char", "char"),
        ("c_schar", "signed char"),
        ("c_uchar", "unsigned char"),
        ("c_short", "short"),
        ("c_ushort", "unsigned short"),
        ("c_int", "int"),
        ("c_uint", "unsigned int"),
        ("c_long", "long"),
        ("c_ulong", "unsigned long"),
        ("c_longlong", "long long"),
        ("c_ulonglong", "unsigned long long"),
        ("f32", "float"),
        ("f64", "double"),
        ("i8", "int8_t"),
        ("u8", "uint8_t"),
        ("i16", "int16_t"),
        ("u16", "uint16_t"),
        ("i32", "int32_t"),
        ("u32", "uint32_t"),
        ("i64", "int64_t"),
        ("u64", "uint64_t"),
        ("usize", "size_t"),
        ("isize", "ptrdiff_t"),
    ];
    let segments: Vec<String> = typ
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect();
    let (last, path) = segments.split_last()?;
    let is_builtin_path = match path {
        [] => true,
        [first, rest @ ..] => {
            matches!(first.as_str(), "std" | "core")
                && matches!(
                    rest.iter()
                        .map(String::as_str)
                        .collect::<Vec<_>>()
                        .as_slice(),
                    ["os", "raw"] | ["ffi"]
                )
        }
    };
    if !is_builtin_path || !typ.path.segments.iter().all(|s| s.arguments.is_none()) {
        return None;
    }
    BUILTINS
        .iter()
        .find(|(rust, _)| rust == last)
        .map(|(_, cpp)| *cpp)
}

#[cfg(test)]
mod tests {
    use syn::{parse_quote, ItemStruct};

    use super::{
        describe_instantiation_bases, get_bases, instantiation_spelling, is_base_field_name,
        is_bindgen_synthetic, is_member,
    };
    use crate::{
        parse_callbacks::{DataMember, UnindexedParseCallbackResults},
        types::{Namespace, QualifiedName},
    };

    /// A `_base` field of an instantiation is not the template, and still
    /// counts as a base, with no callbacks to say so.
    #[test]
    fn an_instantiation_field_is_an_unnamed_base() {
        let item: ItemStruct = parse_quote! {
            pub struct D {
                pub _base: root::S<root::A>,
                pub _base_1: root::N,
                pub x: u32,
            }
        };
        let results = UnindexedParseCallbackResults::default().index(false);
        let name = QualifiedName::new(&Namespace::new(), parse_quote!(D));
        let bases = get_bases(&name, &item, &[], &results);
        let names: Vec<_> = bases.bases.keys().map(QualifiedName::to_cpp_name).collect();
        assert_eq!(names, ["N"]);
        assert!(bases.has_unnamed_base);
        assert_eq!(bases.instantiation_bases, ["S<A>"]);
    }

    /// Only bindgen's own names make a base field, and not one bindgen
    /// reported as a data member.
    #[test]
    fn a_member_named_like_a_base_field_is_not_a_base() {
        let item: ItemStruct = parse_quote! {
            pub struct D {
                pub _base_data: root::S<root::A>,
                pub _base_x: root::N,
                pub _base: root::M<root::A>,
                pub _base_2: root::P,
            }
        };
        let member = DataMember {
            name: Some("_base".to_owned()),
            cpp_name: Some("_base".to_owned()),
            is_public: true,
            is_const: false,
            is_volatile: false,
            is_bitfield: false,
            has_default_member_initializer: false,
            instantiated_template: None,
            instantiation: None,
            offset_bits: None,
        };
        let results = UnindexedParseCallbackResults::default().index(false);
        let name = QualifiedName::new(&Namespace::new(), parse_quote!(D));
        let bases = get_bases(&name, &item, &[member], &results);
        let names: Vec<_> = bases.bases.keys().map(QualifiedName::to_cpp_name).collect();
        assert_eq!(names, ["P"]);
        assert!(!bases.has_unnamed_base);
        assert_eq!(bases.instantiation_bases, [] as [&str; 0]);
        assert!(is_base_field_name("_base_12"));
        assert!(!is_base_field_name("_base_"));
        assert!(!is_base_field_name("_based"));
    }

    /// bindgen's `_address` byte, `vtable_` pointer, bitfield storage and
    /// alignment field stand for no member, unless bindgen reported a C++
    /// member of that name.
    #[test]
    fn the_fields_bindgen_adds_are_no_members() {
        let item: ItemStruct = parse_quote! {
            pub struct E {
                pub _address: u8,
                pub address: u8,
                pub vtable_: *const E__bindgen_vtable,
                pub _bitfield_1: __BindgenBitfieldUnit<[u8; 1usize]>,
                pub _bindgen_align: [u32; 0],
                pub _bitfield_: u8,
                pub _bitfield_x: u8,
            }
        };
        let fields: Vec<_> = item.fields.iter().collect();
        assert!(is_bindgen_synthetic(fields[0], &[]));
        assert!(!is_bindgen_synthetic(fields[1], &[]));
        assert!(is_bindgen_synthetic(fields[2], &[]));
        assert!(is_bindgen_synthetic(fields[3], &[]));
        assert!(is_bindgen_synthetic(fields[4], &[]));
        assert!(!is_bindgen_synthetic(fields[5], &[]));
        assert!(!is_bindgen_synthetic(fields[6], &[]));
        let member = DataMember {
            name: Some("_address".to_owned()),
            cpp_name: Some("_address".to_owned()),
            is_public: true,
            is_const: false,
            is_volatile: false,
            is_bitfield: false,
            has_default_member_initializer: false,
            instantiated_template: None,
            instantiation: None,
            offset_bits: None,
        };
        assert!(!is_bindgen_synthetic(fields[0], &[member]));
    }

    /// The fields which stand for members are the ones `get_bases` does not
    /// read as bases, and not padding.
    #[test]
    fn members_are_the_fields_which_are_no_base() {
        let item: ItemStruct = parse_quote! {
            pub struct D {
                pub _base: root::B,
                pub _base_1: root::M,
                pub _baseline: root::N,
                pub _base_x: root::N,
                pub __bindgen_padding_0: [u8; 3usize],
            }
        };
        let member = DataMember {
            name: Some("_base_1".to_owned()),
            cpp_name: Some("_base_1".to_owned()),
            is_public: true,
            is_const: false,
            is_volatile: false,
            is_bitfield: false,
            has_default_member_initializer: false,
            instantiated_template: None,
            instantiation: None,
            offset_bits: None,
        };
        let members: Vec<String> = item
            .fields
            .iter()
            .filter(|field| is_member(field, std::slice::from_ref(&member)))
            .filter_map(|field| field.ident.as_ref().map(ToString::to_string))
            .collect();
        assert_eq!(members, ["_base_1", "_baseline", "_base_x"]);
    }

    #[test]
    fn a_class_with_named_bases_only_has_no_unnamed_one() {
        let item: ItemStruct = parse_quote! {
            pub struct D { pub _base: root::ns::N }
        };
        let results = UnindexedParseCallbackResults::default().index(false);
        let name = QualifiedName::new(&Namespace::new(), parse_quote!(D));
        let bases = get_bases(&name, &item, &[], &results);
        assert!(!bases.has_unnamed_base);
        assert_eq!(bases.instantiation_bases, [] as [&str; 0]);
        assert_eq!(bases.bases.len(), 1);
    }

    #[test]
    fn instantiations_are_spelled_as_cpp_writes_them() {
        assert_eq!(
            instantiation_spelling(&parse_quote!(root::sp_St<::std::os::raw::c_int>)).as_deref(),
            Some("sp_St<int>")
        );
        assert_eq!(
            instantiation_spelling(&parse_quote!(root::std::vector<u32>)).as_deref(),
            Some("std::vector<uint32_t>")
        );
        assert_eq!(
            instantiation_spelling(&parse_quote!(root::ns::Pair<root::A, root::ns::B<f64>>))
                .as_deref(),
            Some("ns::Pair<A, ns::B<double>>")
        );
    }

    /// Anything else is left unspelled rather than spelled wrong.
    #[test]
    fn markers_and_other_arguments_are_not_spelled() {
        assert_eq!(
            instantiation_spelling(&parse_quote!(
                __bindgen_marker_Opaque<root::__BindgenOpaqueArray8<[u8; 8usize]>>
            )),
            None
        );
        assert_eq!(
            instantiation_spelling(&parse_quote!(root::S<[u8; 4usize]>)),
            None
        );
        assert_eq!(
            instantiation_spelling(&parse_quote!(root::S<*mut root::A>)),
            None
        );
        assert_eq!(
            instantiation_spelling(&parse_quote!(root::Outer<root::A>::Inner)),
            None
        );
    }

    #[test]
    fn instantiation_bases_are_described_by_what_is_known() {
        assert_eq!(
            describe_instantiation_bases(&[]),
            "a base class autocxx cannot name (a class template instantiation, usually)"
        );
        assert_eq!(
            describe_instantiation_bases(&["S<int>".to_owned()]),
            "its base class `S<int>`, a class template instantiation"
        );
        assert_eq!(
            describe_instantiation_bases(&["S<int>".to_owned(), "T<A>".to_owned()]),
            "its base classes `S<int>`, `T<A>`, which are class template instantiations"
        );
    }
}
