// Copyright 2020 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use crate::vendored_bindgen::callbacks::{
    InstantiationKind, MethodKind as CppMethodKind, OverriddenTemplateMember, Virtualness,
    Visibility as CppVisibility,
};
use indexmap::map::IndexMap as HashMap;
use syn::{punctuated::Punctuated, token::Comma};

use super::{
    destructibility::function_error_context,
    fun::{
        copied_comparison_operands, FnAnalysis, FnKind, FnPhase, FnPrePhase3, MethodKind,
        PodAndConstructorAnalysis, TraitMethodKind,
    },
    pod::PodAnalysis,
};
use crate::{
    conversion::{
        analysis::{
            depth_first::{fields_and_bases_first, HasFieldsAndBases},
            fun::{ReceiverMutability, UnoverridablePureVirtual},
            tdef::{resolve_typedefs, typedef_targets},
        },
        api::{ApiName, FuncToConvert, TypeKind},
        convert_error::{ConvertErrorWithContext, ErrorContextType},
        error_reporter::{convert_apis, convert_item_apis},
        type_helpers::find_in_paths,
        ConvertErrorFromCpp, CppEffectiveName,
    },
    cpp_operators::CppOperator,
    known_types::{known_types, CxxGenericType},
    minisyn::FnArg,
    parse_callbacks::{
        ConventionSkippedMember, CppOriginalName, InstantiationBase, ParseCallbackResults,
        TemplateMemberFunction, TemplateMemberOperator, CALL_OPERATOR,
    },
};
use crate::{
    conversion::{api::Api, apivec::ApiVec},
    types::QualifiedName,
};
use indexmap::set::IndexSet as HashSet;

#[derive(Hash, PartialEq, Eq, Clone, Debug)]
struct Signature {
    name: CppEffectiveName,
    args: Vec<syn::Type>,
    constness: ReceiverMutability,
    /// For a conversion function, the canonical type it converts to: bindgen
    /// names every conversion function alike, and an override of one converts
    /// to the same type, however either spells it.
    conversion_to: Option<String>,
}

impl Signature {
    fn new(
        fun: &FuncToConvert,
        name: &ApiName,
        params: &Punctuated<FnArg, Comma>,
        constness: ReceiverMutability,
    ) -> Self {
        Self {
            conversion_to: fun
                .conversion_target
                .as_ref()
                .map(|target| target.canonical.clone()),
            // bindgen names a call operator `operator_call`, and a comparison
            // operator `operator_eq` and the like, which a member may be
            // called too.
            name: if fun.is_call_operator {
                CppEffectiveName::of_call_operator()
            } else if let Some(operator) = fun.operator {
                CppEffectiveName::of_operator(operator)
            } else {
                name.cpp_name()
            },
            args: params
                .iter()
                .skip(1) // skip `this` implicit argument
                .filter_map(|p| {
                    if let syn::FnArg::Typed(t) = &p.0 {
                        Some((*t.ty).clone())
                    } else {
                        None
                    }
                })
                .collect(),
            constness,
        }
    }
}

/// A pure virtual function which some class has yet to override, kept with the
/// class which declared it pure.
///
/// The signature alone would not do. Two unrelated hierarchies can declare
/// functions of the same name and parameters, and a class inheriting both
/// carries both obligations; an override of one is not an override of the
/// other.
///
/// The declaring class is not the whole identity either. A class can hold two
/// subobjects of the *same* declaring class, reached through different virtual
/// bases - `struct B : A {}; struct C : A {}; struct L : virtual B {};
/// struct R : virtual C {};` and then `struct D : L, R {}` - and an override in
/// one branch settles only that branch's copy. Telling those apart needs the
/// path to the subobject, not just its type, which is more than this analysis
/// carries. Such a class is called concrete when C++ calls it abstract, which
/// is what it was called before bases were reported at all; the generated
/// constructor then fails to compile, naming the abstract class.
#[derive(Hash, PartialEq, Eq, Clone, Debug)]
struct PureVirtual {
    declared_by: QualifiedName,
    signature: Signature,
}

/// A virtual function of a class template, reached through an instantiation
/// of the template among a class's bases.
///
/// Its parameters may name the template's own, which bindgen does not
/// substitute, so it is settled by a function libclang says overrides it:
/// one reported as overriding the template member it was instantiated from,
/// in the same specialization.
#[derive(Hash, PartialEq, Eq, Clone, Debug)]
pub struct InstantiationVirtual {
    /// The base, as C++ spells it.
    pub(crate) base: String,
    /// The C++ name of the function.
    pub(crate) method: String,
    /// The base as libclang spells a specialization, where it does.
    specialization: Option<String>,
    /// The template member the function was instantiated from, by USR.
    usr: Option<String>,
    pure: bool,
    /// Whether the base is inherited virtually, so that an override anywhere
    /// settles it for every class sharing the base.
    shared: bool,
}

impl InstantiationVirtual {
    /// Whether one of `overrides` is an override of this function. A
    /// specialization libclang does not spell matches on the member alone.
    fn overridden_by(&self, overrides: &HashSet<OverriddenTemplateMember>) -> bool {
        self.usr.as_ref().is_some_and(|usr| {
            overrides.iter().any(|member| {
                &member.usr == usr
                    && (member.specialization.is_none()
                        || self.specialization.is_none()
                        || member.specialization == self.specialization)
            })
        })
    }
}

/// Why autocxx takes a class to be abstract, where C++ does and the reason is
/// a class template specialization among its bases.
#[derive(Clone, Debug)]
pub enum AbstractThroughInstantiation {
    /// It inherits this pure virtual function and nothing overrides it.
    Inherits(InstantiationVirtual),
    /// No pure virtual function autocxx can name: the reason lies in one of
    /// these bases, whose members autocxx does not read.
    Unread(Vec<String>),
}

/// What C++ calls `member`.
fn cpp_spelling(member: &TemplateMemberFunction) -> String {
    match &member.operator {
        None => member.name.clone(),
        Some(TemplateMemberOperator::Call) => CALL_OPERATOR.to_string(),
        Some(TemplateMemberOperator::Comparison(operator)) => {
            CppOperator::Comparison(*operator).cpp_name().to_string()
        }
        Some(TemplateMemberOperator::Overloaded(operator)) => {
            CppOperator::Overloaded(*operator).cpp_name().to_string()
        }
        Some(TemplateMemberOperator::Conversion {
            target_type,
            canonical_target_type,
        }) => target_type
            .as_ref()
            .or(canonical_target_type.as_ref())
            .map_or_else(
                || member.name.clone(),
                |target| format!("operator {target}"),
            ),
    }
}

/// How a base `class` takes from a class template instantiation is spelled.
fn instantiation_spelling(base: &InstantiationBase, template: &QualifiedName) -> String {
    base.spelling
        .clone()
        .unwrap_or_else(|| template.to_cpp_name())
}

/// The virtual functions `class` takes from the class template instantiations
/// among its bases, where each is instantiated from the primary template, whose
/// members are the ones bindgen reports.
fn instantiation_virtuals(
    parse_callback_results: &ParseCallbackResults,
    class: &QualifiedName,
) -> Vec<InstantiationVirtual> {
    let Some(reported) = parse_callback_results.get_bases(class) else {
        return Vec::new();
    };
    reported
        .instantiations
        .iter()
        .filter(|base| matches!(base.kind, InstantiationKind::Implicit))
        .filter_map(|base| Some((base, base.template.as_ref()?)))
        .flat_map(|(base, template)| {
            let spelling = instantiation_spelling(base, template);
            parse_callback_results
                .template_member_functions(template)
                .iter()
                .filter_map(|member| match member.kind {
                    CppMethodKind::Virtual { pure_virtual } => Some((member, pure_virtual)),
                    _ => None,
                })
                .map(move |(member, pure)| InstantiationVirtual {
                    base: spelling.clone(),
                    method: cpp_spelling(member),
                    specialization: base.spelling.clone(),
                    usr: member.usr.clone(),
                    pure,
                    shared: base.is_virtual,
                })
        })
        .collect()
}

/// The bases of `class` whose members autocxx does not read, described for a
/// note: a class template specialization other than one instantiated from the
/// primary template, an instantiation of a template which has bases of its
/// own, and a base bindgen could not name.
fn unread_bases(
    parse_callback_results: &ParseCallbackResults,
    class: &QualifiedName,
) -> Vec<String> {
    let Some(reported) = parse_callback_results.get_bases(class) else {
        return Vec::new();
    };
    let mut unread: Vec<String> = reported
        .instantiations
        .iter()
        .filter_map(|base| match (&base.kind, &base.template) {
            (InstantiationKind::Implicit, Some(template))
                if !parse_callback_results
                    .get_bases(template)
                    .is_some_and(|bases| !bases.named.is_empty() || bases.any_unnamed) =>
            {
                None
            }
            (_, Some(template)) => Some(format!("`{}`", instantiation_spelling(base, template))),
            (_, None) => Some(base.spelling.as_ref().map_or_else(
                || "a base class autocxx cannot name".to_string(),
                |spelling| format!("`{spelling}`"),
            )),
        })
        .collect();
    if reported.any_unnamed_other {
        unread.push("a base class autocxx cannot name".to_string());
    }
    unread
}

/// The classes another class derives from publicly where autocxx gives it an
/// upcast, and those a bound function passes or returns in a `UniquePtr`: the
/// ones Rust may come to own an object of a derived class through. A
/// `std::shared_ptr` keeps the deleter of the object it was made for.
fn derived_from_or_owned(
    apis: &ApiVec<FnPrePhase3>,
    typedef_targets: &HashMap<QualifiedName, QualifiedName>,
) -> HashSet<QualifiedName> {
    let mut found = HashSet::new();
    for api in apis.iter() {
        match api {
            Api::Struct { analysis, .. } => found.extend(
                analysis
                    .pod
                    .castable_bases
                    .iter()
                    .map(|base| resolve_typedefs(typedef_targets, base)),
            ),
            Api::Function { analysis, .. } if analysis.ignore_reason.is_ok() => {
                let params = analysis.params.iter().filter_map(|param| match &param.0 {
                    syn::FnArg::Typed(typed) => Some(&*typed.ty),
                    syn::FnArg::Receiver(_) => None,
                });
                let ret = match &analysis.ret_type.0 {
                    syn::ReturnType::Type(_, ty) => Some(&**ty),
                    syn::ReturnType::Default => None,
                };
                for ty in params.chain(ret) {
                    find_in_paths(ty, &mut |path| {
                        if let Some(payload) = unique_ptr_payload(path) {
                            found.insert(resolve_typedefs(typedef_targets, &payload));
                        }
                        None::<()>
                    });
                }
            }
            _ => {}
        }
    }
    found
}

/// The class a `UniquePtr` holds, where `path` is one.
fn unique_ptr_payload(path: &syn::TypePath) -> Option<QualifiedName> {
    if !matches!(
        known_types().cxx_generic_behavior(&QualifiedName::from_type_path(path)),
        CxxGenericType::CppUniquePtr
    ) {
        return None;
    }
    let syn::PathArguments::AngleBracketed(args) = &path.path.segments.last()?.arguments else {
        return None;
    };
    args.args.iter().find_map(|arg| match arg {
        syn::GenericArgument::Type(syn::Type::Path(payload)) => {
            Some(QualifiedName::from_type_path(payload))
        }
        _ => None,
    })
}

/// An API with the bases it names also named as the classes they resolve to
/// through typedefs, for [`fields_and_bases_first`]: a typedef has no
/// dependencies of its own, so a class whose base is named through one
/// generated before the base would otherwise not wait for the base.
#[derive(Debug)]
struct ResolvedBases<'a> {
    api: &'a Api<FnPrePhase3>,
    deps: Vec<QualifiedName>,
}

impl<'a> ResolvedBases<'a> {
    fn new(
        api: &'a Api<FnPrePhase3>,
        typedef_targets: &HashMap<QualifiedName, QualifiedName>,
    ) -> Self {
        let bases = match api {
            Api::Struct { analysis, .. } => analysis
                .pod
                .bases
                .iter()
                .map(|base| resolve_typedefs(typedef_targets, base))
                .collect(),
            _ => Vec::new(),
        };
        let deps = api.field_and_base_deps().cloned().chain(bases).collect();
        Self { api, deps }
    }
}

impl HasFieldsAndBases for ResolvedBases<'_> {
    fn name(&self) -> &QualifiedName {
        self.api.name()
    }

    fn field_and_base_deps(&self) -> Box<dyn Iterator<Item = &QualifiedName> + '_> {
        Box::new(self.deps.iter())
    }
}

/// The classes with virtual functions, their own or a base's, grown from
/// `polymorphic`, those declaring their own; and the classes with a base
/// whose members autocxx does not read, with those bases described.
/// `virtual_destructors` gains the classes whose destructor is virtual
/// through a base.
///
/// A destructor is virtual if a base's is, whether or not the class
/// declares one of its own, and however many classes down the chain the
/// `virtual` was written.
///
/// Run to a fixed point over the APIs in the order they come in, which may
/// put a class before its bases. Hierarchies are shallow, and the loop
/// stops the first time a pass adds nothing.
///
/// A class template instantiation among the bases which is instantiated
/// from the primary template has the members bindgen reports for the
/// template. One whose members autocxx does not read is recorded with the
/// class, which is then not taken to have no virtual destructor.
///
/// What this can't see is a base outside the APIs - not allowlisted -
/// which leaves a class whose destructor is virtual looking as though it
/// isn't. The answer is therefore "no virtual destructor was found", not
/// "the destructor is not virtual", and everything generated from it says
/// so.
fn polymorphic_classes(
    apis: &ApiVec<FnPrePhase3>,
    parse_callback_results: &ParseCallbackResults,
    typedef_targets: &HashMap<QualifiedName, QualifiedName>,
    mut polymorphic: HashSet<QualifiedName>,
    virtual_destructors: &mut HashSet<QualifiedName>,
) -> (HashSet<QualifiedName>, HashMap<QualifiedName, Vec<String>>) {
    let mut destructor_unread: HashMap<QualifiedName, Vec<String>> = HashMap::new();
    for api in apis.iter() {
        let Api::Struct { name, analysis, .. } = api else {
            continue;
        };
        if !analysis.pod.has_unnamed_base {
            continue;
        }
        for template in parse_callback_results
            .get_bases(&name.name)
            .into_iter()
            .flat_map(|bases| bases.instantiations.iter())
            .filter(|base| matches!(base.kind, InstantiationKind::Implicit))
            .filter_map(|base| base.template.as_ref())
        {
            if parse_callback_results.declares_virtual_destructor(template) {
                virtual_destructors.insert(name.name.clone());
                polymorphic.insert(name.name.clone());
            }
            if parse_callback_results
                .template_member_functions(template)
                .iter()
                .any(|member| matches!(member.kind, CppMethodKind::Virtual { .. }))
            {
                polymorphic.insert(name.name.clone());
            }
        }
        let unread = unread_bases(parse_callback_results, &name.name);
        if !unread.is_empty() {
            destructor_unread.insert(name.name.clone(), unread);
        }
    }
    loop {
        let mut found_more = false;
        for api in apis.iter() {
            if let Api::Struct {
                name,
                analysis:
                    PodAndConstructorAnalysis {
                        pod: PodAnalysis { bases, .. },
                        ..
                    },
                ..
            } = api
            {
                for found in [&mut *virtual_destructors, &mut polymorphic] {
                    if !found.contains(&name.name)
                        && bases
                            .iter()
                            .any(|base| found.contains(&resolve_typedefs(typedef_targets, base)))
                    {
                        found.insert(name.name.clone());
                        found_more = true;
                    }
                }
                if !destructor_unread.contains_key(&name.name) {
                    let unread = bases.iter().find_map(|base| {
                        destructor_unread
                            .get(&resolve_typedefs(typedef_targets, base))
                            .cloned()
                    });
                    if let Some(unread) = unread {
                        destructor_unread.insert(name.name.clone(), unread);
                        found_more = true;
                    }
                }
            }
        }
        if !found_more {
            break;
        }
    }
    (polymorphic, destructor_unread)
}

/// Spot types with pure virtual functions and mark them abstract.
pub fn mark_types_abstract(
    apis: ApiVec<FnPrePhase3>,
    parse_callback_results: &ParseCallbackResults,
) -> ApiVec<FnPrePhase3> {
    #[derive(Default, Debug, Clone)]
    struct ClassAbstractState {
        /// Pure virtuals with no overrider, declared here or reached through a
        /// base each derived class gets its own copy of. Only an override in
        /// the class itself settles one of these: two non-virtual bases of the
        /// same class are two separate subobjects, and overriding in one says
        /// nothing about the other.
        undefined: HashSet<PureVirtual>,
        /// The same, for pure virtuals reached through a virtual base. There
        /// is one such base subobject however many paths lead to it, so a
        /// class which overrides one of them does so for every class sharing
        /// that base - which is why these are kept apart.
        undefined_through_virtual_base: HashSet<PureVirtual>,
        /// Virtual functions this class defines itself.
        defined: HashSet<Signature>,
        /// The obligations settled by a definition of something reached
        /// through a virtual base: the ones this class writes and the ones its
        /// bases contribute. Named by the obligation rather than by the
        /// signature, so that an override settles the base subobject it
        /// actually belongs to and no other. An override of something reached
        /// through a *non*-virtual base is not among them at all, because it
        /// settles only that class's own copy of the base.
        overrides_through_virtual_base: HashSet<PureVirtual>,
        /// Pure virtuals with no overrider found, reached through a class
        /// template instantiation among the bases of this class or of a base.
        undefined_through_instantiation: HashSet<InstantiationVirtual>,
        /// The same for the virtual functions which are not pure.
        implemented_through_instantiation: HashSet<InstantiationVirtual>,
        /// Those of either reached through a base inherited virtually which
        /// this class or a base overrides, for every class sharing that base.
        overridden_through_instantiation: HashSet<InstantiationVirtual>,
        /// The bases of this class or of a base whose members autocxx does
        /// not read, described for a note.
        unread_bases: HashSet<String>,
        /// Pure virtuals bindgen generated nothing for because of their
        /// calling convention, by name, with no overrider found. Only one with
        /// the same convention overrides one, which bindgen skips alike.
        undefined_skipped_for_convention: HashSet<String>,
    }
    impl ClassAbstractState {
        /// Drops the virtual functions reached through an instantiation which
        /// the class, whose state this is and whose member functions override
        /// `overrides`, or a class sharing their base overrides. A pure
        /// override carries the obligation on as the class's own.
        fn settle_instantiation_virtuals(
            &mut self,
            overrides: Option<&HashSet<OverriddenTemplateMember>>,
        ) {
            let mut overridden = Vec::new();
            for through in [
                &mut self.undefined_through_instantiation,
                &mut self.implemented_through_instantiation,
            ] {
                through.retain(|virtual_function| {
                    let settled = overrides
                        .is_some_and(|overrides| virtual_function.overridden_by(overrides));
                    if settled && virtual_function.shared {
                        overridden.push(virtual_function.clone());
                    }
                    !settled
                });
            }
            self.overridden_through_instantiation.extend(overridden);
            let overridden = &self.overridden_through_instantiation;
            for through in [
                &mut self.undefined_through_instantiation,
                &mut self.implemented_through_instantiation,
            ] {
                through.retain(|virtual_function| !overridden.contains(virtual_function));
            }
        }
    }
    let typedef_targets = typedef_targets(&apis);
    let mut class_states: HashMap<QualifiedName, ClassAbstractState> = HashMap::new();
    let mut abstract_classes = HashSet::new();
    let mut pure_virtual_destructors: HashSet<QualifiedName> = HashSet::new();
    let mut virtual_destructors: HashSet<QualifiedName> = HashSet::new();
    let mut abstract_through_instantiation: HashMap<QualifiedName, AbstractThroughInstantiation> =
        HashMap::new();

    for api in apis.iter() {
        match api {
            Api::Function {
                name,
                fun,
                analysis:
                    FnAnalysis {
                        kind:
                            FnKind::Method {
                                impl_for: self_ty_name,
                                method_kind,
                                ..
                            },
                        params,
                        ..
                    },
            } => match method_kind {
                MethodKind::PureVirtual(constness) => {
                    class_states
                        .entry(self_ty_name.clone())
                        .or_default()
                        .undefined
                        .insert(PureVirtual {
                            declared_by: self_ty_name.clone(),
                            signature: Signature::new(fun, name, params, *constness),
                        });
                }
                MethodKind::Virtual(constness) => {
                    class_states
                        .entry(self_ty_name.clone())
                        .or_default()
                        .defined
                        .insert(Signature::new(fun, name, params, *constness));
                }
                _ => {}
            },
            // A destructor never becomes a [`FnKind::Method`] - it's routed
            // to a `Drop` trait impl instead - so its virtualness never
            // reaches [`MethodKind`] and the arm above can't see it. Read it
            // off the original C++ function, which carries it for everything
            // bindgen hands us. Destructors we synthesize ourselves have no
            // virtualness, which is right: we only synthesize one when C++
            // didn't declare one, and an undeclared destructor is never
            // virtual of its own accord - only by inheriting virtualness from
            // a base, which the walk below adds.
            Api::Function {
                fun,
                analysis:
                    FnAnalysis {
                        kind:
                            FnKind::TraitMethod {
                                kind: TraitMethodKind::Destructor,
                                impl_for: self_ty_name,
                                ..
                            },
                        ..
                    },
                ..
            } if fun.virtualness.is_some() => {
                if matches!(fun.virtualness, Some(Virtualness::PureVirtual)) {
                    pure_virtual_destructors.insert(self_ty_name.clone());
                }
                virtual_destructors.insert(self_ty_name.clone());
            }
            _ => {}
        }
    }

    let declares_virtuals = class_states
        .iter()
        .filter(|(_, state)| !state.defined.is_empty() || !state.undefined.is_empty())
        .map(|(class, _)| class.clone())
        .collect();
    let (polymorphic, destructor_unread) = polymorphic_classes(
        &apis,
        parse_callback_results,
        &typedef_targets,
        declares_virtuals,
        &mut virtual_destructors,
    );
    let derived_from_or_owned = derived_from_or_owned(&apis, &typedef_targets);

    // A `TypeKind::Opaque` class is left out, and so never becomes abstract
    // however many pure virtuals bindgen reported for it. That is what
    // abstractness has always done here, and everything keyed off it inherits
    // the limitation - including the container withdrawal below, which an
    // `opaque!`d class with pure virtuals and a non-virtual destructor
    // therefore escapes.
    let resolved: Vec<_> = apis
        .iter()
        .map(|api| ResolvedBases::new(api, &typedef_targets))
        .collect();
    for api in fields_and_bases_first(resolved.iter()).map(|resolved| resolved.api) {
        if let Api::Struct {
            analysis:
                PodAndConstructorAnalysis {
                    pod:
                        PodAnalysis {
                            bases,
                            virtual_bases,
                            has_unnamed_base,
                            kind: TypeKind::Pod | TypeKind::NonPod,
                            ..
                        },
                    ..
                },
            name,
            ..
        } = api
        {
            // resolve virtuals for a class: start with new pure virtuals in this class
            let mut self_cs = class_states.get(&name.name).cloned().unwrap_or_default();
            let skipped_for_convention =
                parse_callback_results.convention_skipped_members(&name.name);
            if *has_unnamed_base {
                self_cs
                    .unread_bases
                    .extend(unread_bases(parse_callback_results, &name.name));
                for virtual_function in instantiation_virtuals(parse_callback_results, &name.name) {
                    if virtual_function.pure {
                        &mut self_cs.undefined_through_instantiation
                    } else {
                        &mut self_cs.implemented_through_instantiation
                    }
                    .insert(virtual_function);
                }
            }

            // then add pure virtuals of bases
            for base in bases {
                // Whether the inheritance is virtual is recorded against the
                // name the base was reported under; which class's pure virtuals
                // those are is a question for the class that name resolves to.
                let inherited_virtually = virtual_bases.contains(base);
                let base = resolve_typedefs(&typedef_targets, base);
                if let Some(base_cs) = class_states.get(&base) {
                    // A base's own unsettled pure virtuals reach us through a
                    // shared subobject exactly when we inherit that base
                    // virtually. Ones it already held as shared stay shared,
                    // however we inherit the base itself.
                    let inherited = if inherited_virtually {
                        &mut self_cs.undefined_through_virtual_base
                    } else {
                        &mut self_cs.undefined
                    };
                    inherited.extend(base_cs.undefined.iter().cloned());
                    self_cs
                        .undefined_through_virtual_base
                        .extend(base_cs.undefined_through_virtual_base.iter().cloned());
                    self_cs
                        .overrides_through_virtual_base
                        .extend(base_cs.overrides_through_virtual_base.iter().cloned());
                    self_cs
                        .undefined_through_instantiation
                        .extend(base_cs.undefined_through_instantiation.iter().cloned());
                    self_cs
                        .implemented_through_instantiation
                        .extend(base_cs.implemented_through_instantiation.iter().cloned());
                    self_cs
                        .overridden_through_instantiation
                        .extend(base_cs.overridden_through_instantiation.iter().cloned());
                    self_cs
                        .unread_bases
                        .extend(base_cs.unread_bases.iter().cloned());
                    self_cs
                        .undefined_skipped_for_convention
                        .extend(base_cs.undefined_skipped_for_convention.iter().cloned());
                }
            }
            for skipped in skipped_for_convention {
                if let ConventionSkippedMember::Virtual { name, pure } = skipped {
                    if *pure {
                        self_cs
                            .undefined_skipped_for_convention
                            .insert(name.clone());
                    } else {
                        self_cs.undefined_skipped_for_convention.shift_remove(name);
                    }
                }
            }

            // A definition this class writes for something it reached through
            // a virtual base is the final overrider for every class sharing
            // that base. One it writes for something reached any other way is
            // not, and stays in `defined` where only this class's own
            // subobject is settled by it.
            let overrides_shared: Vec<_> = self_cs
                .undefined_through_virtual_base
                .iter()
                .filter(|pure| self_cs.defined.contains(&pure.signature))
                .cloned()
                .collect();
            self_cs
                .overrides_through_virtual_base
                .extend(overrides_shared);

            // then remove virtuals defined in this class
            self_cs
                .undefined
                .retain(|und| !self_cs.defined.contains(&und.signature));
            self_cs
                .undefined_through_virtual_base
                .retain(|und| !self_cs.overrides_through_virtual_base.contains(und));
            self_cs.settle_instantiation_virtuals(
                parse_callback_results.overridden_template_members(&name.name),
            );

            // if there are undefined functions, mark as virtual
            //
            // A pure virtual destructor is counted here rather than in the
            // signature sets above, because it doesn't inherit the way other
            // pure virtual methods do. `~Base` and `~Derived` are different
            // signatures, so a base's pure destructor could never be cancelled
            // out by a derived class's `defined` set - yet every derived class
            // does override it, explicitly or implicitly, and so is concrete.
            // Only the class which declares `= 0` on its own destructor is
            // abstract because of it.
            if !self_cs.undefined.is_empty()
                || !self_cs.undefined_through_virtual_base.is_empty()
                || !self_cs.undefined_skipped_for_convention.is_empty()
                || pure_virtual_destructors.contains(&name.name)
            {
                abstract_classes.insert(name.name.clone());
            } else if parse_callback_results.is_abstract_class(&name.name)
                && !(self_cs.undefined_through_instantiation.is_empty()
                    && self_cs.unread_bases.is_empty())
            {
                abstract_classes.insert(name.name.clone());
                abstract_through_instantiation.insert(
                    name.name.clone(),
                    self_cs.undefined_through_instantiation.first().map_or_else(
                        || {
                            AbstractThroughInstantiation::Unread(
                                self_cs.unread_bases.iter().cloned().collect(),
                            )
                        },
                        |pure| AbstractThroughInstantiation::Inherits(pure.clone()),
                    ),
                );
            } else {
                // libclang found an override of each.
                self_cs.undefined_through_instantiation.clear();
            }

            // store it back so child classes can read it properly
            *class_states.entry(name.name.clone()).or_default() = self_cs;
        }
    }

    // mark abstract types as abstract
    let mut apis: ApiVec<_> = apis
        .into_iter()
        .map(|mut api| {
            match &mut api {
                // A comparison operator copying an operand of one of them
                // would make an object of an abstract class.
                Api::Function { fun, analysis, .. } if analysis.ignore_reason.is_ok() => {
                    let copied_abstract = copied_comparison_operands(fun, analysis)
                        .find(|class| abstract_classes.contains(*class))
                        .cloned();
                    if let Some(class) = copied_abstract {
                        let err = ConvertErrorFromCpp::ComparisonOperandAbstract(
                            class.to_cpp_name_for_diagnostics(),
                        );
                        analysis.ignore_reason = Err(ConvertErrorWithContext(
                            err,
                            Some(function_error_context(analysis)),
                        ));
                    }
                }
                Api::Struct { name, analysis, .. } if abstract_classes.contains(&name.name) => {
                    analysis.pod.kind = TypeKind::Abstract;
                    // Nothing may `delete` one of these through a pointer to
                    // the class itself, so the container support which does
                    // has to be withheld. See
                    // [`PublicConstructors::abstract_without_virtual_destructor`].
                    analysis.constructors.abstract_without_virtual_destructor =
                        !virtual_destructors.contains(&name.name);
                    analysis.constructors.abstract_through_instantiation =
                        abstract_through_instantiation.get(&name.name).cloned();
                }
                // A polymorphic class is the one a pointer to which may point at
                // an object of a derived class, so owning one through a
                // `UniquePtr` or `SharedPtr` destroys that object through the
                // base unless the destructor is virtual.
                Api::Struct { name, analysis, .. } => {
                    analysis.constructors.polymorphic_without_virtual_destructor =
                        analysis.constructors.destructor
                            && !analysis.constructors.destructor_inaccessible
                            && polymorphic.contains(&name.name)
                            && !virtual_destructors.contains(&name.name)
                            && derived_from_or_owned.contains(&name.name);
                    if analysis.constructors.polymorphic_without_virtual_destructor {
                        analysis.constructors.destructor_unread_bases = destructor_unread
                            .get(&name.name)
                            .cloned()
                            .unwrap_or_default();
                    }
                }
                // The same set answers the subclass question, which is about
                // the superclass rather than about this type; see
                // [`SubclassAnalysis::superclass_destructor_virtual`].
                Api::Subclass {
                    superclass,
                    analysis,
                    ..
                } => {
                    let superclass = resolve_typedefs(&typedef_targets, superclass);
                    analysis.superclass_destructor_virtual =
                        virtual_destructors.contains(&superclass);
                    // A pure virtual the superclass inherits unimplemented
                    // leaves the peer abstract unless the peer was given an
                    // override of it.
                    let overridden = |pure: &&PureVirtual| {
                        let method = pure.signature.name.to_string_for_cpp_generation();
                        analysis
                            .pure_virtual_overrides
                            .iter()
                            .any(|o| o.declared_by == pure.declared_by && o.method == method)
                            && !analysis.inherited_unoverridable_pure_virtuals.iter().any(
                                |(class, unoverridable)| {
                                    class == &pure.declared_by && unoverridable.method == method
                                },
                            )
                    };
                    let inherited = class_states.get(&superclass).and_then(|state| {
                        state
                            .undefined
                            .iter()
                            .chain(&state.undefined_through_virtual_base)
                            .filter(|pure| pure.declared_by != superclass)
                            .find(|pure| !overridden(pure))
                    });
                    if let Some(AbstractThroughInstantiation::Unread(bases)) =
                        abstract_through_instantiation.get(&superclass)
                    {
                        analysis
                            .superclass_abstract_through_unread_bases
                            .clone_from(bases);
                    }
                    let through_instantiation = class_states.get(&superclass);
                    if let Some(state) = through_instantiation {
                        analysis.virtuals_not_overridable.extend(
                            state.implemented_through_instantiation.iter().map(
                                |virtual_function| {
                                    (
                                        virtual_function.method.clone(),
                                        ConvertErrorFromCpp::OverrideOfInstantiationVirtual(
                                            virtual_function.base.clone(),
                                        ),
                                    )
                                },
                            ),
                        );
                    }
                    let pure_through_instantiation = through_instantiation
                        .and_then(|state| state.undefined_through_instantiation.first());
                    if let (None, None, Some(pure)) = (
                        &analysis.unoverridable_pure_virtual,
                        inherited,
                        pure_through_instantiation,
                    ) {
                        analysis.unoverridable_pure_virtual = Some(UnoverridablePureVirtual {
                            method: pure.method.clone(),
                            err: ConvertErrorFromCpp::OverrideOfInstantiationVirtual(
                                pure.base.clone(),
                            ),
                        });
                    }
                    let skipped_for_convention = class_states
                        .get(&superclass)
                        .and_then(|state| state.undefined_skipped_for_convention.first());
                    if let (None, Some(method)) =
                        (&analysis.unoverridable_pure_virtual, skipped_for_convention)
                    {
                        analysis.unoverridable_pure_virtual = Some(UnoverridablePureVirtual {
                            method: method.clone(),
                            err: ConvertErrorFromCpp::UnsupportedCallingConvention,
                        });
                    }
                    if let (None, Some(pure)) = (&analysis.unoverridable_pure_virtual, inherited) {
                        let method = pure
                            .signature
                            .name
                            .to_string_for_cpp_generation()
                            .to_string();
                        let err = analysis
                            .inherited_unoverridable_pure_virtuals
                            .iter()
                            .find(|(class, unoverridable)| {
                                class == &pure.declared_by && unoverridable.method == method
                            })
                            .map_or_else(
                                || {
                                    ConvertErrorFromCpp::InheritedPureVirtual(
                                        pure.declared_by.to_cpp_name(),
                                    )
                                },
                                |(_, unoverridable)| unoverridable.err.clone(),
                            );
                        analysis.unoverridable_pure_virtual =
                            Some(UnoverridablePureVirtual { method, err });
                    }
                }
                _ => {}
            }
            api
        })
        .collect();

    // We also need to remove any constructors belonging to these
    // abstract types.
    apis.retain(|api| {
        !matches!(&api,
            Api::Function {
                analysis:
                    FnAnalysis {
                        kind: FnKind::Method{impl_for: self_ty, method_kind: MethodKind::Constructor{..}, ..}
                            | FnKind::TraitMethod{ kind: TraitMethodKind::CopyConstructor | TraitMethodKind::MoveConstructor, impl_for: self_ty, ..},
                        ..
                    },
                    ..
            } if abstract_classes.contains(self_ty)
        )
    });

    // Finally, if there are any types which are nested inside other types,
    // they can't be abstract. This is due to two small limitations in cxx.
    // Imagine we have class Foo { class Bar }
    // 1) using "type Foo = super::bindgen::root::Foo_Bar" results
    //    in the creation of std::unique_ptr code which isn't acceptable
    //    for an abtract class
    // 2) using "type Foo;" isn't possible unless Foo is a top-level item
    //    within its namespace. Any outer names will be interpreted as namespace
    //    names and result in cxx generating "namespace Foo { class Bar }"".
    let mut results = ApiVec::new();
    convert_item_apis(apis, &mut results, |api| match api {
        Api::Struct {
            analysis:
                PodAndConstructorAnalysis {
                    pod:
                        PodAnalysis {
                            kind: TypeKind::Abstract,
                            ..
                        },
                    ..
                },
            ..
        } if api.cpp_name().is_some_and(CppOriginalName::is_nested) => {
            Err(ConvertErrorFromCpp::AbstractNestedType)
        }
        _ => Ok(Box::new(std::iter::once(api))),
    });

    results
}

pub fn discard_ignored_functions(apis: ApiVec<FnPhase>) -> ApiVec<FnPhase> {
    // Some APIs can't be generated, e.g. because they're protected.
    // Now we've finished analyzing abstract types and constructors, we'll
    // convert them to IgnoredItems.
    let mut apis_new = ApiVec::new();
    convert_apis(
        apis,
        &mut apis_new,
        |name, fun, mut analysis| {
            // A conversion, call or comparison operator which is not public
            // is a method only so that it counts toward the class being
            // abstract. It gets no note, nothing generated outside the class
            // being able to name it.
            if (fun.conversion_target.is_some() || fun.is_call_operator || fun.operator.is_some())
                && !matches!(fun.cpp_vis, CppVisibility::Public)
                && analysis.ignore_reason.is_err()
            {
                return Ok(Box::new(std::iter::empty()));
            }
            // A conversion operator's note says what it converts to, which
            // nothing else in it does: bindgen names every one alike.
            if let (Some(target), Err(ConvertErrorWithContext(err, _))) =
                (&fun.conversion_target, &mut analysis.ignore_reason)
            {
                *err = ConvertErrorFromCpp::ConversionOperatorNotBound {
                    target: target.written.clone(),
                    reason: Box::new(err.clone()),
                };
            }
            // A call operator's note says it is one: bindgen names it
            // `operator_call`.
            if let (true, Err(ConvertErrorWithContext(err, _))) =
                (fun.is_call_operator, &mut analysis.ignore_reason)
            {
                *err = ConvertErrorFromCpp::CallOperatorNotBound(Box::new(err.clone()));
            }
            // So does a comparison operator's, which bindgen names for its
            // comparison; one withheld for its name says so already.
            if let (Some(operator), Err(ConvertErrorWithContext(err, _))) =
                (fun.operator, &mut analysis.ignore_reason)
            {
                if !matches!(
                    err,
                    ConvertErrorFromCpp::ComparisonOperatorNameTaken { .. }
                        | ConvertErrorFromCpp::OperatorRefused { .. }
                        | ConvertErrorFromCpp::OperatorWithheld { .. }
                ) {
                    *err = ConvertErrorFromCpp::ComparisonOperatorNotBound {
                        operator: operator.cpp_name().to_string(),
                        reason: Box::new(err.clone()),
                    };
                }
            }
            // A refused free function keeps the C++ name it shares with its
            // overloads, so that the directive naming that keeps its stub.
            if let (FnKind::Function, Err(ConvertErrorWithContext(err, Some(ctx)))) =
                (&analysis.kind, &analysis.ignore_reason)
            {
                if let ErrorContextType::Item(id) = ctx.get_type() {
                    return Ok(Box::new(std::iter::once(Api::IgnoredItem {
                        name: ApiName::new_with_cpp_name(
                            name.name.get_namespace(),
                            id.clone(),
                            fun.original_name.clone(),
                        ),
                        err: err.clone(),
                        ctx: Some(ctx.clone()),
                    })));
                }
            }
            analysis.ignore_reason.clone()?;
            Ok(Box::new(std::iter::once(Api::Function {
                name,
                fun,
                analysis,
            })))
        },
        Api::struct_unchanged,
        Api::enum_unchanged,
        Api::typedef_unchanged,
        Api::subclass_unchanged,
    );
    apis_new
}
