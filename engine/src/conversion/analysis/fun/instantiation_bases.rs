// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! What a class inherits from a class template instantiation which an
//! `instantiable!` directive names: `class B : public S<A>` with
//! `concrete!("S<A>", SA)` and `instantiable!("SA")`.
//!
//! bindgen reports nothing of a specialization, so the members are the class
//! template's, read as for the instantiation itself (see
//! `add_template_instantiation_members`). They are the specialization's only
//! where it is instantiated from the primary template, so a base instantiated
//! from a partial specialization, an explicit specialization or a standard
//! library template gets nothing. The directive is the user's word that the
//! instantiation has them. Each is called through a pointer to member typed
//! with its signature, so one the specialization does not have fails to
//! compile rather than calling something else.

use crate::conversion::cpp_name::ClangSpelling;
use crate::conversion::refusal::MemberNote;
use indexmap::map::IndexMap as HashMap;
use indexmap::set::IndexSet as HashSet;
use std::ops::ControlFlow;
use syn::Type;

use super::{
    conversion_names,
    function_wrapper::{CppFunctionBody, CppFunctionKind},
    ideal_rust_name, instantiated_template, receiver_cell, signature_check,
    template_member_cpp_name, template_member_function, FnAnalysis, FnAnalyzer, FnKind,
    FnPrePhase1, ReceiverMutability, TypeConversionSophistication,
};
use crate::conversion::analysis::cv_policy::{Decision, RustForm};
use crate::{
    conversion::{
        analysis::pod::{
            InstantiationBaseMembers, InstantiationBaseUse, InstantiationBaseUses, PodAnalysis,
        },
        api::{Api, ApiName, FuncToConvert, TypeKind},
        apivec::ApiVec,
        class_graph::{ClassGraph, InstantiationEdge, PathStep},
        convert_error::InstantiationMemberWithheld,
        generated_names,
        name_index::{LocalNames, Scope},
        std_kinds::is_within_std,
        using_index::{Introduces, UsingDeclaration, UsingIndex},
        ConvertErrorFromCpp, CppOriginalName,
    },
    cpp_operators::overloaded_operator_cpp_name,
    known_types::known_types,
    parse_callbacks::{
        comparison_operator_cpp_name, InstantiationBase, SpecializationSpelling,
        TemplateMemberFunction, TemplateMemberOperator, CALL_OPERATOR,
    },
    types::{make_ident, QualifiedName},
    vendored_bindgen::callbacks::{
        Explicitness, InstantiationKind, MethodKind as CppMethodKind, Visibility as CppVisibility,
    },
};

/// An `instantiable!` concrete type, as a base names it.
struct Instantiable<'a> {
    name: &'a QualifiedName,
    definition: Option<&'a Type>,
    cpp_definition: &'a str,
    template: Option<QualifiedName>,
}

/// One member a class inherits from an instantiation.
enum Member {
    /// With the Rust name of an operator, which is the instantiation's.
    Bind(ApiName, Box<FuncToConvert>, Option<String>),
    /// The note on the class in its place.
    Withhold(MemberNote),
    /// The note on the class in place of a conversion operator.
    WithholdConversion(MemberNote),
}

/// A base C++ shares between every path reaching it: a virtual one.
#[derive(PartialEq, Eq, Hash)]
enum SharedBase {
    Class(QualifiedName),
    Instantiation(QualifiedName),
}

/// The instantiation subobjects one class holds, over every path whatever its
/// access, as C++ counts them to convert the class to one.
#[derive(Default)]
struct Subobjects {
    /// Of each `instantiable!` concrete type.
    counts: HashMap<QualifiedName, usize>,
    /// The template each of those instantiates and the spelling of the
    /// instantiation, as bindgen reported them.
    templates: HashMap<QualifiedName, (Option<QualifiedName>, Option<SpecializationSpelling>)>,
    /// The template and the spelling of each other instantiation, `None`
    /// where bindgen reported none. It may be one of the concrete types
    /// where autocxx did not see which instantiation it is.
    unnamed_templates: Vec<(Option<QualifiedName>, Option<SpecializationSpelling>)>,
    /// Each instantiation whose own bases autocxx does not see, by its concrete
    /// type where it is one.
    opaque: Vec<Option<QualifiedName>>,
    /// Whether some other base autocxx does not see into is among them.
    unseen: bool,
    /// The member names each instantiation declares, keyed by the concrete
    /// type or, for another instantiation, by its position.
    names: HashMap<String, HashSet<String>>,
    /// The member names the named classes among them declare.
    class_names: HashSet<String>,
}

impl Subobjects {
    /// Whether the class certainly holds one `concrete` subobject.
    fn is_unique(&self, concrete: &QualifiedName) -> bool {
        let (template, spelling) = self
            .templates
            .get(concrete)
            .map_or((None, None), |(template, spelling)| {
                (template.as_ref(), spelling.as_ref())
            });
        // Another instantiation of the template is this one unless the two
        // are spelled apart.
        let may_be_this =
            |(other, other_spelling): &(Option<QualifiedName>, Option<SpecializationSpelling>)| {
                let same_template = match (other, template) {
                    (Some(other), Some(template)) => other == template,
                    _ => true,
                };
                same_template
                    && !matches!(
                        (other_spelling.as_ref(), spelling),
                        (Some(other), Some(this)) if other != this
                    )
            };
        self.counts.get(concrete) == Some(&1)
            && !self.unseen
            && self
                .opaque
                .iter()
                .all(|holder| holder.as_ref() == Some(concrete))
            && !self.unnamed_templates.iter().any(may_be_this)
    }

    /// The member names more than one instantiation declares, which C++'s
    /// lookup finds ambiguous on the class.
    fn ambiguous_names(&self) -> HashSet<String> {
        let mut seen = HashSet::new();
        let mut ambiguous = HashSet::new();
        for name in self.names.values().flatten() {
            if !seen.insert(name) {
                ambiguous.insert(name.clone());
            }
        }
        ambiguous
    }
}

/// What decides each member `derived` inherits from one instantiation base.
struct Inheritance<'a> {
    derived: &'a QualifiedName,
    base: &'a InstantiationBaseUse,
    /// Every name a class between them declares, which hides an inherited
    /// one, a using-declaration naming another class included.
    declared: HashSet<String>,
    /// Every name a using-declaration naming this base gives protected or
    /// private access in a class between them.
    narrowed: HashSet<String>,
    /// The using-declarations of the class itself naming this base.
    naming: Vec<&'a UsingDeclaration>,
    /// Every name those decide: lookup of it stops at the class, so no other
    /// base makes it ambiguous.
    named_here: HashSet<String>,
    /// Whether the class holds this one subobject of the instantiation.
    unique: bool,
    ambiguous_names: &'a HashSet<String>,
    /// Every name a named base of the class declares. One not hiding the
    /// inherited member makes it ambiguous.
    class_names: &'a HashSet<String>,
    /// The members each concrete type has bound, by identifier, and whether
    /// each is one to number after the rest. See [`bound_instantiation_members`].
    bound: &'a HashMap<(QualifiedName, String), bool>,
}

impl FnAnalyzer<'_> {
    /// Bind on each class the member functions it inherits from a class
    /// template instantiation which an `instantiable!` directive names. Record
    /// on the class what the directive did; see the module
    /// documentation. A class no such directive reaches is left as it was.
    ///
    /// Runs after the class's own methods and those it imports from named
    /// bases are named. An inherited member whose Rust name is already taken
    /// there is withheld with a note rather than numbered, so none of those
    /// names moves.
    ///
    /// A public using-declaration naming the instantiation changes nothing of
    /// that. One in a protected or private section withholds the members of
    /// its name, and one naming another class hides them. Also returns each
    /// class and member name bound or withheld here.
    pub(super) fn add_instantiation_base_members(
        &mut self,
        apis: ApiVec<FnPrePhase1>,
    ) -> (ApiVec<FnPrePhase1>, HashSet<(QualifiedName, String)>) {
        let mut answered = HashSet::new();
        if self.instantiable_concrete_types.is_empty() {
            return (apis, answered);
        }
        let instantiables = self.instantiables(&apis);
        let uses = self.instantiation_base_uses(&apis, &instantiables);
        if uses.is_empty() {
            return (apis, answered);
        }
        let bound = bound_instantiation_members(&apis);
        let mut members = Vec::new();
        let mut numbered_last = Vec::new();
        let classes: Vec<QualifiedName> = apis
            .iter()
            .filter_map(|api| match api {
                Api::Struct { name, .. } if self.may_import_into(&name.name) => {
                    Some(name.name.clone())
                }
                _ => None,
            })
            .collect();
        for derived in &classes {
            let reached = self.reached_instantiation_bases(derived, &uses);
            if reached.is_empty() {
                continue;
            }
            let subobjects = self.subobjects(derived, &apis, &instantiables);
            let ambiguous_names = subobjects.ambiguous_names();
            for (base, path) in reached {
                // Name lookup stops at the nearest class on the way which
                // declares the name, a using-declaration included: one of
                // its own or one naming another class hides the inherited
                // member, and a using-declaration naming this base decides
                // its access.
                let usings = self.parse_callback_results.usings();
                let mut declared = HashSet::new();
                let mut narrowed = HashSet::new();
                let mut decided = HashSet::new();
                let mut named_here = HashSet::new();
                for class in std::iter::once(derived).chain(&path) {
                    let own = declared_names(&apis, class);
                    let in_class = usings.in_class(class);
                    let names: HashSet<&String> = own
                        .iter()
                        .chain(in_class.iter().map(|using| &using.name))
                        .collect();
                    for name in names {
                        if !decided.insert(name.clone()) {
                            continue;
                        }
                        let of_name = || in_class.iter().filter(|using| &using.name == name);
                        if own.contains(name)
                            || of_name().any(|using| !names_instantiation(using, base))
                        {
                            declared.insert(name.clone());
                        } else if of_name()
                            .any(|using| !matches!(using.visibility, CppVisibility::Public))
                        {
                            narrowed.insert(name.clone());
                        } else if class == derived {
                            named_here.insert(name.clone());
                        }
                    }
                }
                let naming = usings
                    .in_class(derived)
                    .iter()
                    .filter(|using| names_instantiation(using, base))
                    .collect();
                let inheritance = Inheritance {
                    derived,
                    base,
                    declared,
                    narrowed,
                    naming,
                    named_here,
                    unique: subobjects.is_unique(&base.concrete),
                    ambiguous_names: &ambiguous_names,
                    class_names: &subobjects.class_names,
                    bound: &bound,
                };
                self.inherited_members(
                    &inheritance,
                    &apis,
                    &mut members,
                    &mut numbered_last,
                    &mut answered,
                );
            }
        }
        members.extend(numbered_last);
        // Reserved now, after the check and before any is numbered: an
        // overload set of the template is one name, which the check found
        // free.
        for member in &members {
            if let Member::Bind(name, fun, operator_name) = member {
                if let Some(operator_name) = operator_name {
                    self.operator_rust_names
                        .insert(name.name.clone(), operator_name.clone());
                }
                if let Some(derived) = &fun.self_ty {
                    let ideal = self.ideal_rust_name_of(name, fun);
                    self.reserve_on(derived, &ideal);
                }
            }
        }
        let mut results = apis;
        let mut notes = Vec::new();
        let mut conversion_notes = Vec::new();
        for member in members {
            match member {
                Member::Bind(name, fun, _) => {
                    self.analyze_and_add(
                        &name,
                        fun,
                        &mut results,
                        TypeConversionSophistication::Regular,
                        None,
                    );
                }
                Member::Withhold(note) => notes.push(note),
                Member::WithholdConversion(note) => conversion_notes.push(note),
            }
        }
        self.file_member_notes(&mut results, notes);
        self.file_member_notes(&mut results, conversion_notes);
        let results = results
            .into_iter()
            .map(|api| match api {
                Api::Struct {
                    name,
                    details,
                    mut analysis,
                } => {
                    if let Some(uses) = uses.get(&name.name) {
                        analysis.instantiation_base_uses = uses.clone();
                    }
                    Api::Struct {
                        name,
                        details,
                        analysis,
                    }
                }
                other => other,
            })
            .collect();
        (results, answered)
    }

    /// Each `instantiable!` concrete type.
    fn instantiables<'a>(&self, apis: &'a ApiVec<FnPrePhase1>) -> Vec<Instantiable<'a>> {
        apis.iter()
            .filter_map(|api| match api {
                Api::ConcreteType {
                    name,
                    rs_definition,
                    cpp_definition,
                    holder_surface: None,
                    ..
                } if self.instantiable_concrete_types.contains(&name.name) => Some(Instantiable {
                    name: &name.name,
                    definition: rs_definition.as_deref().map(|ty| &ty.0),
                    cpp_definition,
                    template: instantiated_template(rs_definition.as_deref(), cpp_definition),
                }),
                _ => None,
            })
            .collect()
    }

    /// What `instantiable!` does for each class with a base it names.
    fn instantiation_base_uses(
        &self,
        apis: &ApiVec<FnPrePhase1>,
        instantiables: &[Instantiable<'_>],
    ) -> HashMap<QualifiedName, InstantiationBaseUses> {
        let mut uses_by_class = HashMap::new();
        for api in apis.iter() {
            let Api::Struct {
                name,
                analysis:
                    PodAnalysis {
                        has_unnamed_base: true,
                        ..
                    },
                ..
            } = api
            else {
                continue;
            };
            let mut uses = InstantiationBaseUses {
                uses: Vec::new(),
                covers_every_unnamed_base: !self.class_graph.has_other_unnamed_base(&name.name),
            };
            for base in self
                .class_graph
                .instantiation_bases(&name.name)
                .iter()
                .map(InstantiationEdge::base)
            {
                // A virtual base is shared with whatever else inherits it, so
                // is not this class's alone to construct or convert to.
                let named = (!base.is_virtual)
                    .then(|| self.instantiable_named_by(base, instantiables))
                    .flatten();
                match named {
                    Some(instantiable) => uses.uses.push(InstantiationBaseUse {
                        base: instantiable.cpp_definition.to_owned(),
                        spelling: base.spelling.clone(),
                        concrete: instantiable.name.clone(),
                        members: members_of(base, instantiable),
                    }),
                    None => uses.covers_every_unnamed_base = false,
                }
            }
            if !uses.uses.is_empty() {
                uses_by_class.insert(name.name.clone(), uses);
            }
        }
        uses_by_class
    }

    /// Each instantiation whose members `derived` may inherit, with the
    /// classes between them: a base of its own, or one reached through
    /// public, non-virtual named bases. Each once, whether or not C++ finds
    /// it along another path too; see [`Self::subobjects`] for that.
    fn reached_instantiation_bases<'u>(
        &self,
        derived: &QualifiedName,
        uses: &'u HashMap<QualifiedName, InstantiationBaseUses>,
    ) -> Vec<(&'u InstantiationBaseUse, Vec<QualifiedName>)> {
        let callbacks = self.parse_callback_results;
        let mut found: Vec<(&InstantiationBaseUse, Vec<QualifiedName>)> = Vec::new();
        // bindgen's reports, which also know the classes autocxx dropped,
        // last base first.
        ClassGraph::walk_paths(
            derived,
            |class| {
                let mut bases: Vec<&QualifiedName> = callbacks
                    .get_bases(class)
                    .into_iter()
                    .flat_map(|reported| &reported.named)
                    .filter(|base| base.is_public && !base.is_virtual)
                    .map(|base| &base.name)
                    .collect();
                bases.reverse();
                bases
            },
            |base| *base,
            |_| true,
            |step, class, path| {
                let Some(class_uses) = uses.get(class).filter(|_| step == PathStep::Enter) else {
                    return;
                };
                let path: Vec<QualifiedName> = path.iter().copied().cloned().collect();
                found.extend(
                    class_uses
                        .uses
                        .iter()
                        .filter(|base| base.members == InstantiationBaseMembers::Bound)
                        .map(|base| (base, path.clone())),
                );
            },
        );
        let mut seen = HashSet::new();
        found.retain(|(base, _)| seen.insert(&base.concrete));
        found
    }

    /// Every instantiation subobject `class` holds. A conversion to one of
    /// them is ambiguous in C++ where there are two, whatever the access of
    /// the path to either, so every path counts.
    fn subobjects(
        &self,
        class: &QualifiedName,
        apis: &ApiVec<FnPrePhase1>,
        instantiables: &[Instantiable<'_>],
    ) -> Subobjects {
        let mut subobjects = Subobjects::default();
        self.count_subobjects(
            class,
            apis,
            instantiables,
            &mut subobjects,
            &mut HashSet::new(),
            &mut vec![class.clone()],
        );
        subobjects
    }

    fn count_subobjects(
        &self,
        class: &QualifiedName,
        apis: &ApiVec<FnPrePhase1>,
        instantiables: &[Instantiable<'_>],
        subobjects: &mut Subobjects,
        shared: &mut HashSet<SharedBase>,
        path: &mut Vec<QualifiedName>,
    ) {
        let Some(reported) = self.parse_callback_results.get_bases(class) else {
            return;
        };
        subobjects.unseen |= reported.any_unnamed_other;
        for base in &reported.named {
            if path.contains(&base.name)
                || (base.is_virtual && !shared.insert(SharedBase::Class(base.name.clone())))
            {
                continue;
            }
            // Bases are known only for a class bindgen generated: a typedef
            // may name an instantiation, an opaque class hides its bases.
            if !is_generated_class(apis, &base.name) {
                subobjects.unseen = true;
                continue;
            }
            subobjects
                .class_names
                .extend(declared_names(apis, &base.name));
            path.push(base.name.clone());
            self.count_subobjects(&base.name, apis, instantiables, subobjects, shared, path);
            path.pop();
        }
        for base in &reported.instantiations {
            let named = self.instantiable_named_by(base, instantiables);
            if let Some(instantiable) = named {
                if base.is_virtual
                    && !shared.insert(SharedBase::Instantiation(instantiable.name.clone()))
                {
                    continue;
                }
                *subobjects
                    .counts
                    .entry(instantiable.name.clone())
                    .or_default() += 1;
                subobjects
                    .templates
                    .entry(instantiable.name.clone())
                    .or_insert_with(|| (base.template.clone(), base.spelling.clone()));
            } else {
                subobjects
                    .unnamed_templates
                    .push((base.template.clone(), base.spelling.clone()));
            }
            if !self.holds_no_bases(base) {
                subobjects
                    .opaque
                    .push(named.map(|instantiable| instantiable.name.clone()));
            }
            let key = named.map_or_else(
                || format!("#{}", subobjects.names.len()),
                |instantiable| instantiable.name.to_string(),
            );
            let declared = base
                .template
                .as_ref()
                .map_or_else(HashSet::new, |template| {
                    self.parse_callback_results
                        .template_member_functions(template)
                        .iter()
                        .filter(|member| !is_special_member(member))
                        .map(template_member_lookup_name)
                        .collect()
                });
            subobjects.names.entry(key).or_default().extend(declared);
        }
    }

    /// Whether an instantiation is known to have no bases of its own: one
    /// instantiated from a class template which bindgen reported none for.
    fn holds_no_bases(&self, base: &InstantiationBase) -> bool {
        matches!(base.kind, InstantiationKind::Implicit)
            && base
                .template
                .as_ref()
                .is_some_and(|template| self.parse_callback_results.get_bases(template).is_none())
    }

    /// The `instantiable!` concrete type `base` is, if it is one.
    fn instantiable_named_by<'i>(
        &self,
        base: &InstantiationBase,
        instantiables: &'i [Instantiable<'i>],
    ) -> Option<&'i Instantiable<'i>> {
        // Tokens bindgen wrote. Unparseable ones, or none, name nothing,
        // which leaves the class as it was without the directive.
        let rendered = base
            .rendered
            .as_deref()
            .and_then(|rendered| syn::parse_str::<Type>(rendered).ok());
        let found = rendered.and_then(|ty| {
            self.type_converter.concrete_type_for(
                &ty,
                instantiables
                    .iter()
                    .map(|instantiable| (instantiable.name, instantiable.definition)),
            )
        });
        if let Some(found) = found {
            return instantiables
                .iter()
                .find(|instantiable| *instantiable.name == found);
        }
        // An instantiation bindgen cannot write - one with a non-type
        // argument - is a `concrete!` directive's text, which is what the
        // directive names it by: matched against how clang spells the base.
        let spelling = base.spelling.as_ref()?;
        instantiables.iter().find(|instantiable| {
            instantiable.definition.is_none()
                && SpecializationSpelling::new(instantiable.cpp_definition) == *spelling
        })
    }

    /// Whether a method may be added to `class`, as for the members it
    /// inherits from a named base: see `add_inherited_member_imports`.
    fn may_import_into(&self, class: &QualifiedName) -> bool {
        self.is_on_allowlist(class)
            && !self.is_generic_type(class)
            && known_types().is_cxx_acceptable_receiver(class)
    }

    /// Each member function a class inherits from one instantiation base, to
    /// be bound or withheld.
    ///
    /// One is bound only where the concrete type has it bound itself, so a
    /// deriving class never needs more of the class template than the
    /// instantiation already does.
    fn inherited_members(
        &self,
        inheritance: &Inheritance<'_>,
        apis: &ApiVec<FnPrePhase1>,
        members: &mut Vec<Member>,
        numbered_last: &mut Vec<Member>,
        answered: &mut HashSet<(QualifiedName, String)>,
    ) {
        let Inheritance { derived, base, .. } = *inheritance;
        let Some(template) = apis.iter().find_map(|api| match api {
            Api::ConcreteType {
                name,
                rs_definition,
                cpp_definition,
                ..
            } if name.name == base.concrete => {
                instantiated_template(rs_definition.as_deref(), cpp_definition)
            }
            _ => None,
        }) else {
            return;
        };
        let Some(template_members) = self.template_member_functions.get(&template) else {
            return;
        };
        let concrete_idents = self
            .instantiation_member_idents
            .get(&base.concrete)
            .cloned()
            .unwrap_or_else(|| {
                instantiation_member_idents(&base.concrete, template_members, |_| false)
            });
        let items = Scope::Items(derived.get_namespace().clone());
        let idents = inherited_member_idents(
            derived,
            &base.concrete,
            template_members,
            &concrete_idents,
            |candidate| self.names.is_given(&items, candidate),
        );
        for ((member, concrete_ident), ident) in
            template_members.iter().zip(concrete_idents).zip(idents)
        {
            let (Some(concrete_ident), Some(ident)) = (concrete_ident, ident) else {
                continue;
            };
            let cpp_name = CppOriginalName::from_template_member_function_name(&member.name);
            // An operator is named as it is on the instantiation, where the
            // ordinary members of its class template have kept their names.
            let rust_name = if member.operator.is_some() {
                self.operator_rust_names
                    .get(&QualifiedName::new(
                        base.concrete.get_namespace(),
                        make_ident(&concrete_ident),
                    ))
                    .cloned()
            } else {
                None
            }
            .unwrap_or_else(|| ideal_rust_name(ident.clone(), Some(&cpp_name)));
            let lookup_name = template_member_lookup_name(member);
            answered.extend(
                inheritance
                    .naming
                    .iter()
                    .filter(|using| using.name == lookup_name)
                    .map(|using| (derived.clone(), written_declaration(using, &using.name))),
            );
            let named_here = inheritance.named_here.contains(&lookup_name);
            let withheld_for = if inheritance.narrowed.contains(&lookup_name) {
                Some(InstantiationMemberWithheld::NotPublicThroughUsing)
            } else if inheritance.declared.contains(&lookup_name) {
                Some(InstantiationMemberWithheld::Hidden)
            } else if !inheritance.unique {
                Some(InstantiationMemberWithheld::AmbiguousSubobject)
            } else if !named_here && inheritance.ambiguous_names.contains(&lookup_name) {
                Some(InstantiationMemberWithheld::AmbiguousName)
            } else if !named_here && inheritance.class_names.contains(&lookup_name) {
                Some(InstantiationMemberWithheld::AmbiguousNameWithClass)
            } else if self.is_method_name_taken(derived, &rust_name) {
                Some(InstantiationMemberWithheld::NameTaken)
            } else {
                None
            };
            let withhold = |err| {
                Member::Withhold(MemberNote::on_member(
                    derived.clone(),
                    ident.clone(),
                    Some(cpp_name.clone()),
                    err,
                ))
            };
            let base_err = |reason| ConvertErrorFromCpp::InheritedFromInstantiationWithheld {
                base: base.base.clone(),
                reason,
            };
            if let Some(reason) = withheld_for {
                members.push(withhold(base_err(reason)));
                continue;
            }
            // As for any base. One whose signature names a template
            // parameter is withheld for that below.
            if let (
                Some(TemplateMemberOperator::Conversion {
                    target_type: Some(target),
                    ..
                }),
                Some(_),
            ) = (&member.operator, &member.signature)
            {
                members.push(Member::WithholdConversion(MemberNote::on_conversion(
                    derived.clone(),
                    rust_name,
                    ConvertErrorFromCpp::InheritedConversionOperator {
                        base: base.base.clone(),
                        target: target.clone(),
                    },
                )));
                continue;
            }
            let numbered_after_the_rest = inheritance
                .bound
                .get(&(base.concrete.clone(), concrete_ident))
                .copied();
            match template_member_function(
                derived,
                &base.concrete,
                member,
                make_ident(&ident),
                &cpp_name,
            ) {
                Ok(_) if numbered_after_the_rest.is_none() => {
                    members.push(withhold(base_err(
                        InstantiationMemberWithheld::NotBoundOnInstantiation,
                    )));
                }
                Ok(mut fun) => {
                    // A member of the base: it overrides nothing on this class.
                    fun.facts.virtualness = None;
                    fun.facts.special_member = None;
                    let method = template_member_cpp_name(member, &cpp_name);
                    fun.synthetic_cpp = Some(if matches!(member.kind, CppMethodKind::Static) {
                        // Called on the instantiation, which declares it.
                        (
                            CppFunctionBody::InstantiationMemberCall {
                                class: base.concrete.clone(),
                                method,
                                is_static: true,
                                signature: None,
                                by_name: false,
                                postfix: false,
                            },
                            CppFunctionKind::Function,
                        )
                    } else {
                        fun.synthesized_this_type = Some(derived.clone());
                        let postfix = matches!(
                            fun.synthetic_cpp,
                            Some((
                                CppFunctionBody::InstantiationMemberCall { postfix: true, .. },
                                _
                            ))
                        );
                        (
                            CppFunctionBody::InheritedOverloadCall {
                                base: base.concrete.clone(),
                                base_cpp_spelling: ClangSpelling::new(base.base.clone()),
                                method,
                                receiver_mutability: if receiver_cell(member.is_const, false)
                                    == Decision::Bind(RustForm::SharedReceiver)
                                {
                                    ReceiverMutability::Const
                                } else {
                                    ReceiverMutability::Mutable
                                },
                                signature: None,
                                postfix,
                                named_through: None,
                            },
                            CppFunctionKind::Method,
                        )
                    });
                    let bind = Member::Bind(
                        ApiName::new_with_cpp_name(
                            derived.get_namespace(),
                            make_ident(&ident),
                            Some(cpp_name),
                        ),
                        fun,
                        member.operator.is_some().then_some(rust_name),
                    );
                    if numbered_after_the_rest == Some(true) {
                        numbered_last.push(bind);
                    } else {
                        members.push(bind);
                    }
                }
                Err(ConvertErrorFromCpp::TemplateMemberWithDependentSignature) => {
                    members.push(withhold(base_err(
                        InstantiationMemberWithheld::DependentSignature,
                    )));
                }
                Err(err) => members.push(withhold(err)),
            }
        }
    }

    /// A note for each public using-declaration naming a member of a class
    /// template instantiation which `answered`, by class and declaration,
    /// holds nothing for: written in
    /// a class, or in the class template of an `instantiable!`
    /// instantiation, whose note goes on the instantiation. Inherited
    /// constructors get theirs with the constructors.
    pub(super) fn add_instantiation_using_notes(
        &mut self,
        apis: ApiVec<FnPrePhase1>,
        answered: &HashSet<(QualifiedName, String)>,
    ) -> ApiVec<FnPrePhase1> {
        let callbacks = self.parse_callback_results;
        let usings = callbacks.usings();
        let mut notes = Vec::new();
        {
            let instantiables = self.instantiables(&apis);
            let typedefs: HashSet<&QualifiedName> = apis
                .iter()
                .filter_map(|api| match api {
                    Api::Typedef { name, .. } => Some(&name.name),
                    _ => None,
                })
                .collect();
            for api in apis.iter() {
                let Api::Struct {
                    name,
                    analysis:
                        PodAnalysis {
                            num_generics: 0, ..
                        },
                    ..
                } = api
                else {
                    continue;
                };
                let class = &name.name;
                let mut noted = HashSet::new();
                for using in usings.in_class(class) {
                    let Some(specialization) = &using.specialization else {
                        continue;
                    };
                    let declaration = written_declaration(using, &using.name);
                    if !matches!(using.visibility, CppVisibility::Public)
                        || usings.introduces(class, using) == Introduces::Constructors
                        || answered.contains(&(class.clone(), declaration.clone()))
                        || !noted.insert(declaration.clone())
                    {
                        continue;
                    }
                    let why = self.instantiation_using_refusal(
                        class,
                        specialization.as_ref(),
                        &instantiables,
                        &typedefs,
                    );
                    notes.push(using_note(
                        class,
                        &using.name,
                        ConvertErrorFromCpp::UsingDeclaredInstantiationMember {
                            declaration,
                            base: written_base(using),
                            why,
                        },
                    ));
                }
            }
            notes.extend(class_template_using_notes(usings, &instantiables));
        }
        let mut results = apis;
        self.file_member_notes(&mut results, notes);
        results
    }

    /// Why nothing is bound for a public using-declaration in `class` naming
    /// a member of the base instantiation `specialization`, which the
    /// inherited members did not answer.
    fn instantiation_using_refusal(
        &self,
        class: &QualifiedName,
        specialization: Option<&SpecializationSpelling>,
        instantiables: &[Instantiable<'_>],
        typedefs: &HashSet<&QualifiedName>,
    ) -> String {
        const UNKNOWN: &str = "autocxx could not tell which base of this class it names";
        // bindgen reports a base written through a typedef as the typedef,
        // and no instantiation.
        let through_typedef = |class: &QualifiedName| {
            self.parse_callback_results
                .get_bases(class)
                .is_some_and(|bases| bases.named.iter().any(|base| typedefs.contains(&base.name)))
        };
        let Some(specialization) = specialization else {
            return UNKNOWN.to_string();
        };
        let callbacks = self.parse_callback_results;
        // Through the named bases, whatever their access, as C++ lets a
        // using-declaration name an indirect base: each class with whether
        // the path to it is public and whether it crosses a virtual base.
        // bindgen's reports, which also know the classes autocxx dropped.
        let named = ClassGraph::walk_up_with(
            (class, true, false),
            |(next, _, _)| *next,
            |(next, public, through_virtual)| {
                callbacks
                    .get_bases(next)
                    .into_iter()
                    .flat_map(|bases| &bases.named)
                    .map(|base| {
                        (
                            &base.name,
                            *public && base.is_public,
                            *through_virtual || base.is_virtual,
                        )
                    })
                    .collect::<Vec<_>>()
            },
            |(next, public, through_virtual)| {
                callbacks
                    .get_bases(next)
                    .and_then(|bases| {
                        bases
                            .instantiations
                            .iter()
                            .find(|base| base.spelling.as_ref() == Some(specialization))
                    })
                    .map_or(ControlFlow::Continue(()), |base| {
                        ControlFlow::Break((base, public, through_virtual))
                    })
            },
        );
        if let Some((base, public, through_virtual)) = named {
            return match self.instantiable_named_by(base, instantiables) {
                None => "autocxx binds the members of an instantiation on a class deriving \
                         from it only where an `instantiable!` directive names the \
                         instantiation"
                    .to_string(),
                Some(_) if !(public && base.is_public) => "it is not a public base of this \
                    class, and autocxx calls the members of an instantiation on a class \
                    deriving from it only through public bases"
                    .to_string(),
                Some(_) if through_virtual || base.is_virtual => "this class reaches it \
                    through a virtual base, and autocxx binds the members of no \
                    instantiation it reaches only through one"
                    .to_string(),
                Some(instantiable) => members_of(base, instantiable).refusal().map_or_else(
                    || {
                        "it names no public member function the class template declares, \
                         and autocxx binds only those of an instantiation on a class \
                         deriving from it"
                            .to_string()
                    },
                    |refusal| {
                        format!(
                            "autocxx binds none of the instantiation's members on this \
                             class: {refusal}"
                        )
                    },
                ),
            };
        }
        if through_typedef(class) {
            return "this class writes that base through a typedef, and autocxx binds the \
                    members of an instantiation on a class deriving from it only where the class \
                    writes the instantiation itself as its base"
                .to_string();
        }
        UNKNOWN.to_string()
    }

    fn is_method_name_taken(&self, class: &QualifiedName, name: &str) -> bool {
        self.names.is_taken(&Scope::members_of(class), name)
    }
}

/// The name C++ looks `member` up by, as [`signature_check::member_key`] keys
/// a declaration: an operator's is not the identifier bindgen reported it
/// under.
fn template_member_lookup_name(member: &TemplateMemberFunction) -> String {
    match &member.operator {
        Some(TemplateMemberOperator::Call) => CALL_OPERATOR.to_string(),
        Some(TemplateMemberOperator::Comparison(operator)) => {
            comparison_operator_cpp_name(*operator).to_string()
        }
        Some(TemplateMemberOperator::Overloaded(operator)) => {
            overloaded_operator_cpp_name(*operator).to_string()
        }
        Some(TemplateMemberOperator::Conversion {
            canonical_target_type: Some(target),
            ..
        }) => format!("operator {}", conversion_names::compact(target)),
        Some(TemplateMemberOperator::Conversion {
            canonical_target_type: None,
            ..
        })
        | None => member.name.clone(),
    }
}

/// Whether `member` is a constructor or destructor, which
/// `instantiable!` claims or not for the instantiation as a whole.
const fn is_special_member(member: &TemplateMemberFunction) -> bool {
    matches!(
        member.kind,
        CppMethodKind::Constructor
            | CppMethodKind::Destructor
            | CppMethodKind::VirtualDestructor { .. }
    )
}

/// The identifier `add_template_instantiation_members` files each member of
/// `concrete`'s class template under, by position in `members`: the first
/// form of `<concrete>_<member>` neither another member nor `taken` holds.
/// `None` for one it does not bind on the instantiation.
pub(super) fn instantiation_member_idents(
    concrete: &QualifiedName,
    members: &[TemplateMemberFunction],
    taken: impl Fn(&str) -> bool,
) -> Vec<Option<String>> {
    let mut idents = LocalNames::default();
    members
        .iter()
        .map(|member| {
            if !matches!(member.visibility, CppVisibility::Public) || is_special_member(member) {
                return None;
            }
            let stem = generated_names::member_item(concrete.get_final_item(), &member.name);
            Some(idents.allocate_avoiding(&stem, &taken))
        })
        .collect()
}

/// The identifier each member of `members` a class `derived` inherits from
/// the instantiation `concrete` is filed under, by position: the first form
/// of `<derived>_<concrete>_<member>` neither another member nor `given`
/// holds. `None` for one with no identifier on the instantiation, by
/// position in `concrete_idents`, and for a deleted one.
fn inherited_member_idents(
    derived: &QualifiedName,
    concrete: &QualifiedName,
    members: &[TemplateMemberFunction],
    concrete_idents: &[Option<String>],
    given: impl Fn(&str) -> bool,
) -> Vec<Option<String>> {
    let mut idents = LocalNames::default();
    members
        .iter()
        .zip(concrete_idents)
        .map(|(member, concrete_ident)| {
            if concrete_ident.is_none()
                || matches!(member.explicitness, Some(Explicitness::Deleted))
            {
                return None;
            }
            // Only has to be unique and an identifier: the Rust name comes
            // from the C++ name.
            let stem = format!(
                "{}_{}_{}",
                derived.get_final_item(),
                concrete.get_final_item(),
                member.name
            );
            Some(idents.allocate_avoiding(&stem, &given))
        })
        .collect()
}

/// Whether two C++ spellings of a type are one spelling, apart from
/// whitespace and a leading `::`: how [`SpecializationSpelling`]s compared
/// before they were read.
#[cfg(test)]
fn same_spelling(a: &str, b: &str) -> bool {
    let tokens = |text: &str| {
        text.trim_start()
            .trim_start_matches("::")
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
    };
    tokens(a) == tokens(b)
}

/// A note on each `instantiable!` instantiation for each public
/// using-declaration and using-enum-declaration its class template writes.
fn class_template_using_notes(
    usings: &UsingIndex,
    instantiables: &[Instantiable<'_>],
) -> Vec<MemberNote> {
    let mut notes = Vec::new();
    for instantiable in instantiables {
        let Some(template) = &instantiable.template else {
            continue;
        };
        let mut noted = HashSet::new();
        for using in usings.in_class(template) {
            // clang names one inheriting constructors after the class
            // template with its parameters, or after a dependent base
            // by its canonical spelling: it is spelled as written.
            let inherits_constructors = usings.introduces(template, using)
                == Introduces::Constructors
                || using
                    .name
                    .starts_with(&format!("{}<", template.get_final_item()))
                || using.name.starts_with("type-parameter-");
            let name = match &using.written_scope {
                Some(scope) if inherits_constructors => written_class_name(scope),
                _ => using.name.as_str(),
            };
            let declaration = written_declaration(using, name);
            if !matches!(using.visibility, CppVisibility::Public)
                || !noted.insert(declaration.clone())
            {
                continue;
            }
            notes.push(using_note(
                instantiable.name,
                name,
                ConvertErrorFromCpp::UsingInClassTemplate { declaration },
            ));
        }
        // A using-enum-declaration is no using-declaration.
        for import in usings.enumerators_of(template) {
            let (None, Some(written)) = (&import.enumerator, &import.written) else {
                continue;
            };
            let declaration = format!("`using enum {written};`");
            if !matches!(import.visibility, CppVisibility::Public)
                || !noted.insert(declaration.clone())
            {
                continue;
            }
            notes.push(using_note(
                instantiable.name,
                written_class_name(written),
                ConvertErrorFromCpp::UsingInClassTemplate { declaration },
            ));
        }
    }
    notes
}

/// The note on `class` for a using-declaration bringing in `name`, under the
/// name when it is an identifier and under `operator` when it names an
/// operator or a conversion function.
fn using_note(class: &QualifiedName, name: &str, err: ConvertErrorFromCpp) -> MemberNote {
    let ident = if name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        name
    } else {
        "operator"
    };
    MemberNote::on_member(
        class.clone(),
        ident.to_string(),
        Some(CppOriginalName::from_data_member_name(ident)),
        err,
    )
}

/// The declaration as the header writes it, where bindgen saw how.
fn written_declaration(using: &UsingDeclaration, name: &str) -> String {
    using.written_scope.as_deref().map_or_else(
        || format!("using-declaration of `{name}`"),
        |scope| format!("`using {scope}::{name};`"),
    )
}

/// The class a using-declaration names, as the header writes it.
fn written_base(using: &UsingDeclaration) -> String {
    using
        .written_scope
        .clone()
        .unwrap_or_else(|| "its base".to_string())
}

/// The name of the class the last component of the nested-name-specifier
/// `scope` names, without template arguments: `TB` for `ns::TB<int>`.
pub(super) fn written_class_name(scope: &str) -> &str {
    let mut depth = 0usize;
    let mut start = 0;
    let mut previous = None;
    for (index, c) in scope.char_indices() {
        match c {
            '<' | '(' | '[' => depth += 1,
            '>' | ')' | ']' => depth = depth.saturating_sub(1),
            ':' if depth == 0 && previous == Some(':') => start = index + 1,
            _ => {}
        }
        previous = Some(c);
    }
    let last = scope.get(start..).unwrap_or(scope);
    last.split_once('<').map_or(last, |(name, _)| name).trim()
}

/// Whether the class-scope `using` names the instantiation `base`. One whose
/// specialization, or whose base's, bindgen could not spell is taken not to,
/// so it hides the base's members of its name.
fn names_instantiation(using: &UsingDeclaration, base: &InstantiationBaseUse) -> bool {
    match (&using.specialization, &base.spelling) {
        (Some(Some(specialization)), Some(spelling)) => spelling == specialization,
        _ => false,
    }
}

/// Each member of an instantiation which was bound on it, by its concrete
/// type and identifier, and whether it returns a reference with nothing to
/// borrow from. Such a member was once refused, and so took no name on a
/// derived class: it is numbered after the rest there, so that no name one of
/// them had moves.
fn bound_instantiation_members(
    apis: &ApiVec<FnPrePhase1>,
) -> HashMap<(QualifiedName, String), bool> {
    apis.iter()
        .filter_map(|api| match api {
            Api::Function { fun, analysis, .. }
                if analysis.ignore_reason.is_ok() && analysis.externally_callable =>
            {
                fun.self_ty.as_ref().map(|self_ty| {
                    (
                        (self_ty.clone(), fun.ident.to_string()),
                        analysis.unbounded_reference_return.is_some(),
                    )
                })
            }
            _ => None,
        })
        .collect()
}

/// Whether `class` is a class bindgen generated, so one whose bases it
/// reported.
fn is_generated_class(apis: &ApiVec<FnPrePhase1>, class: &QualifiedName) -> bool {
    apis.iter().any(|api| {
        matches!(api, Api::Struct { name, analysis, .. }
            if name.name == *class && !matches!(analysis.kind, TypeKind::Opaque))
    })
}

/// Every member name `class` declares in C++, which hides an inherited one.
fn declared_names(apis: &ApiVec<FnPrePhase1>, class: &QualifiedName) -> HashSet<String> {
    let mut names = HashSet::new();
    for api in apis.iter() {
        match api {
            Api::Function {
                name,
                fun,
                analysis:
                    FnAnalysis {
                        kind: FnKind::Method { impl_for, .. },
                        ..
                    },
            } if impl_for == class
                && matches!(fun.provenance, crate::conversion::api::Provenance::Bindgen) =>
            {
                names.insert(signature_check::member_key(name, fun));
            }
            Api::Struct {
                name,
                analysis:
                    PodAnalysis {
                        field_info,
                        bitfields,
                        ..
                    },
                ..
            } if name.name == *class => {
                // Under bindgen's spelling and without the trailing
                // underscore it gives a member named after a Rust keyword.
                // Guessing wrong only withholds a member.
                for member in field_info
                    .iter()
                    .filter_map(|field| field.name.as_deref())
                    .chain(bitfields.iter().filter_map(|member| member.name.as_deref()))
                {
                    names.insert(member.to_owned());
                    if let Some(unmangled) = member.strip_suffix('_') {
                        names.insert(unmangled.to_owned());
                    }
                }
            }
            _ => {}
        }
    }
    names
}

/// What becomes of the members a class inherits from `base`, which is
/// `instantiable`.
fn members_of(
    base: &InstantiationBase,
    instantiable: &Instantiable<'_>,
) -> InstantiationBaseMembers {
    let is_std = base
        .template
        .as_ref()
        .or(instantiable.template.as_ref())
        .is_some_and(is_within_std);
    if is_std {
        return InstantiationBaseMembers::Standard;
    }
    match base.kind {
        InstantiationKind::Partial => InstantiationBaseMembers::PartialSpecialization,
        InstantiationKind::Explicit => InstantiationBaseMembers::ExplicitSpecialization,
        InstantiationKind::Implicit if !base.is_public => InstantiationBaseMembers::NotPublic,
        InstantiationKind::Implicit => InstantiationBaseMembers::Bound,
    }
}

#[cfg(test)]
mod tests {
    use super::members_of;
    use crate::{
        conversion::analysis::pod::InstantiationBaseMembers, parse_callbacks::InstantiationBase,
        types::QualifiedName, vendored_bindgen::callbacks::InstantiationKind,
    };

    fn base(template: &str, kind: InstantiationKind, is_public: bool) -> InstantiationBase {
        InstantiationBase {
            rendered: None,
            spelling: None,
            template: Some(QualifiedName::new_from_cpp_name(template)),
            kind,
            is_public,
            is_virtual: false,
        }
    }

    #[test]
    fn only_a_public_primary_template_instantiation_binds_members() {
        let instantiable = super::Instantiable {
            name: &QualifiedName::new_from_cpp_name("SA"),
            definition: None,
            cpp_definition: "S<A>",
            template: None,
        };
        let cases = [
            (
                base("S", InstantiationKind::Implicit, true),
                InstantiationBaseMembers::Bound,
            ),
            (
                base("S", InstantiationKind::Implicit, false),
                InstantiationBaseMembers::NotPublic,
            ),
            (
                base("S", InstantiationKind::Partial, true),
                InstantiationBaseMembers::PartialSpecialization,
            ),
            (
                base("S", InstantiationKind::Explicit, true),
                InstantiationBaseMembers::ExplicitSpecialization,
            ),
            (
                base("std::vector", InstantiationKind::Implicit, true),
                InstantiationBaseMembers::Standard,
            ),
        ];
        for (base, expected) in cases {
            assert_eq!(members_of(&base, &instantiable), expected);
        }
    }

    #[test]
    fn spellings_differing_in_whitespace_are_one() {
        assert!(super::same_spelling("Point< 2 >", "Point<2>"));
        assert!(super::same_spelling("::ns::Point<2>", "ns::Point<2>"));
        assert!(super::same_spelling("A<B<1> >", "A<B<1>>"));
        assert!(!super::same_spelling("Point<3>", "Point<2>"));
        assert!(!super::same_spelling("Point<1 + 1>", "Point<2>"));
    }
}

#[cfg(test)]
mod spelling_tests {
    use crate::conversion::clang_type_text;
    use crate::parse_callbacks::SpecializationSpelling;
    use indexmap::map::IndexMap as HashMap;
    use indexmap::set::IndexSet as HashSet;

    /// Spellings the corpus does not hold: nested specializations, cv
    /// arguments, integral arguments, anonymous namespaces, hidden class
    /// names, `std` inline namespaces, operator function names and texts the
    /// model keeps unread.
    const HARD_CASES: &[&str] = &[
        "A<B<1>>",
        "A<B<1> >",
        "A< B< 1 > >",
        "A<B<C<int>>>",
        "ns::A<ns::B<2>, 3>::Inner",
        "S<const int *>",
        "S<const int*>",
        "S<int const *>",
        "S<const volatile int>",
        "S<volatile const int>",
        "S<int *const>",
        "S<2>",
        "S<-1>",
        "S<- 1>",
        "S<2U>",
        "S<2u>",
        "S<2UL>",
        "S<'a'>",
        "S<97>",
        "S<true>",
        "S<1>",
        "S<(char)97>",
        "S<(anonymous namespace)::A>",
        "S<(anonymous namespace) :: A>",
        "n::(anonymous namespace)::S<1>",
        "S<A>",
        "S<::A>",
        "::S<A>",
        "S<struct A>",
        "S<struct  A>",
        "S<class A>",
        "std::__1::vector<int>",
        "std::vector<int>",
        "std::__1::basic_string<char>",
        "S<1 + 1>",
        "S<1+1>",
        "S<int __restrict *>",
        "S<int __restrict*>",
        "S<void (*)(int)>",
        "S<void(*)(int)>",
        "S<int[3]>",
        "S<int [3]>",
        "S<(lambda at a.h:1:2)>",
        "S<int (*)() __attribute__((stdcall)), 1>",
        "S<int (*)() __attribute__(( stdcall )), 1>",
        "S<int (*)() __attribute__((fastcall)), 1>",
        "S<&C::operator()>",
        "S<&C::operator[]>",
        "S<&operator new[]>",
        "S<&operator delete[]>",
        "S<&C::operator==, 1>",
        "S<&C::operator<<, 1>",
        "S<&C::operator->*>",
        "S<&operator\"\"_x>",
    ];

    /// Pairs whose text is one apart from whitespace, but whose whitespace
    /// cuts it into other tokens, or which is no C++: the text comparison
    /// took them to be one, their structures are not.
    const TOKENS_APART: &[(&str, &str)] = &[
        ("S<const A>", "S<constA>"),
        ("S<unsigned int>", "S<unsignedint>"),
        ("S<A &&>", "S<A & &>"),
        ("::::A", "A"),
        ("S<&C::operator->*>", "S<&C::operator- >*>"),
        ("S<&C::operator<<, 1>", "S<&C::operator< <, 1>"),
    ];

    fn texts() -> Vec<String> {
        const CORPUS: &str = include_str!("../../clang_type_corpus.txt");
        let mut texts: Vec<String> = CORPUS
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .map(|(_, text)| text.to_owned())
            .chain(HARD_CASES.iter().map(|text| (*text).to_owned()))
            .collect();
        // Spaces put in by characters would cut an operator's tokens.
        let respaced: Vec<String> = texts
            .iter()
            .filter(|text| text.contains('<') && !text.contains("operator"))
            .flat_map(|text| {
                // `::` goes before a name only.
                let word = text
                    .find(|c: char| !c.is_alphanumeric() && c != '_')
                    .and_then(|end| text.get(end..));
                let named = word
                    .is_some_and(|rest| rest.starts_with("::") || rest.starts_with('<'))
                    && text.starts_with(|c: char| c.is_alphabetic() || c == '_');
                [
                    if named {
                        format!("::{text}")
                    } else {
                        text.clone()
                    },
                    text.replace(", ", ","),
                    text.replace('<', "< ").replace('>', " >"),
                    text.replace(">>", "> >"),
                ]
            })
            .chain(
                texts
                    .iter()
                    .filter_map(|text| clang_type_text::spaced_between_tokens(text)),
            )
            .collect();
        texts.extend(respaced);
        texts.sort();
        texts.dedup();
        texts
    }

    /// Every two spellings are one specialization where the text comparison
    /// they replace said so, over the texts clang printed for the tests, the
    /// hard cases and those respaced. Spellings the text comparison holds one
    /// have as many characters other than whitespace and a leading `::`, so
    /// pairs are compared within such a group, and spellings with one key
    /// must be in one group.
    #[test]
    fn spellings_compare_as_their_texts_did() {
        let texts = texts();
        let length = |text: &str| {
            text.trim_start()
                .trim_start_matches("::")
                .chars()
                .filter(|c| !c.is_whitespace())
                .count()
        };
        let mut by_length: HashMap<usize, Vec<(&str, SpecializationSpelling)>> = HashMap::new();
        let mut by_key: HashMap<SpecializationSpelling, HashSet<usize>> = HashMap::new();
        for text in &texts {
            let spelling = SpecializationSpelling::new(text);
            by_key
                .entry(spelling.clone())
                .or_default()
                .insert(length(text));
            by_length
                .entry(length(text))
                .or_default()
                .push((text, spelling));
        }
        let mut differing = Vec::new();
        for group in by_length.values() {
            for (i, (a, read_a)) in group.iter().enumerate() {
                for (b, read_b) in group.iter().skip(i) {
                    if super::same_spelling(a, b) != (read_a == read_b) {
                        differing.push((a.to_string(), b.to_string()));
                    }
                }
            }
        }
        assert!(texts.len() > 1_000, "{} texts", texts.len());
        assert!(differing.is_empty(), "{differing:?}");
        assert!(by_key.values().all(|lengths| lengths.len() == 1));
    }

    /// Every text of the corpus clang's style writes back from its structure
    /// alone, but for one with an attribute, is compared by its structure.
    #[test]
    fn the_corpus_is_read() {
        let mut read = 0;
        for line in include_str!("../../clang_type_corpus.txt").lines() {
            let (_, text) = line.split_once('\t').expect("a style and a text");
            let verdict = crate::conversion::clang_type_text::verdict(text);
            if verdict == "ok clang" && !text.contains("__attribute__") {
                assert!(SpecializationSpelling::new(text).is_read(), "{text}");
                read += 1;
            }
        }
        assert!(read > 800, "{read} read");
    }

    /// A spelling clang printed for a base is compared by its structure,
    /// with whitespace and a leading `::` its structure does not hold.
    #[test]
    fn base_spellings_are_read() {
        for text in [
            "Point<2>",
            "ns::Tmpl<int, 3>",
            "ib_P<ib_A *>",
            "Boxed<outer::(anonymous namespace)::S, 1>",
            "S<struct A>",
            "std::__1::vector<int>",
            "S<'a'>",
            "S<-1>",
        ] {
            let spelling = SpecializationSpelling::new(text);
            assert!(spelling.is_read(), "{text}");
            assert_eq!(spelling, SpecializationSpelling::new(&format!(":: {text}")));
            assert_eq!(spelling.as_str(), text);
        }
        for (a, b) in [
            ("S<2>", "S<2U>"),
            ("S<97>", "S<'a'>"),
            ("S<1>", "S<true>"),
            ("S<A>", "S<struct A>"),
            ("S<A>", "S<(anonymous namespace)::A>"),
            ("std::vector<int>", "std::__1::vector<int>"),
        ] {
            assert_ne!(
                SpecializationSpelling::new(a),
                SpecializationSpelling::new(b)
            );
        }
    }

    /// A text the structure does not write back, or one holding text of its
    /// own, is compared as text.
    #[test]
    fn other_spellings_are_compared_as_text() {
        for (text, respaced) in [
            ("S<::A>", "S< ::A >"),
            ("S<int const *>", "S<int const*>"),
            ("S<2u>", "S< 2u >"),
            ("S<1 + 1>", "S<1+1>"),
            ("S<int __restrict *>", "S<int __restrict*>"),
            ("S<(lambda at a.h:1:2)>", "S<(lambdaata.h:1:2)>"),
            (
                "S<int (*)() __attribute__((stdcall)), 1>",
                "S<int (*)() __attribute__(( stdcall )), 1>",
            ),
        ] {
            let spelling = SpecializationSpelling::new(text);
            assert!(!spelling.is_read(), "{text}");
            assert_eq!(spelling, SpecializationSpelling::new(respaced), "{text}");
        }
        assert_ne!(
            SpecializationSpelling::new("S<::A>"),
            SpecializationSpelling::new("S<A>")
        );
    }

    /// An operator function's name is one specialization whatever the
    /// whitespace between the tokens of its operator.
    #[test]
    fn operator_names_are_one_whatever_their_spacing() {
        for (a, b) in [
            ("S<&C::operator()>", "S<&C::operator ( )>"),
            ("S<&C::operator[]>", "S<&C::operator [ ]>"),
            ("S<&C::operator new[]>", "S<&C::operator new [ ]>"),
            ("S<&C::operator delete[]>", "S<&C::operator delete [ ]>"),
            ("S<&C::operator==>", "S<&C::operator ==>"),
        ] {
            let read = SpecializationSpelling::new(a);
            assert!(read.is_read(), "{a}");
            assert_eq!(read, SpecializationSpelling::new(b), "{a} {b}");
        }
    }

    /// Where the two comparisons part.
    #[test]
    fn spellings_whose_whitespace_cuts_other_tokens_are_apart() {
        for (a, b) in TOKENS_APART {
            assert!(super::same_spelling(a, b), "{a} {b}");
            assert_ne!(
                SpecializationSpelling::new(a),
                SpecializationSpelling::new(b),
                "{a} {b}"
            );
        }
    }
}

#[cfg(test)]
mod name_tests {
    use super::{inherited_member_idents, instantiation_member_idents};
    use crate::{
        attributes::AttributeFacts,
        conversion::calling_convention::CallingConvention,
        parse_callbacks::TemplateMemberFunction,
        types::QualifiedName,
        vendored_bindgen::callbacks::{Explicitness, MethodKind, RefQualifier, Visibility},
    };

    fn member(name: &str, visibility: Visibility) -> TemplateMemberFunction {
        TemplateMemberFunction {
            name: name.to_owned(),
            operator: None,
            kind: MethodKind::Normal,
            is_const: true,
            visibility,
            special_member: None,
            explicitness: None,
            attributes: AttributeFacts::default(),
            ref_qualifier: RefQualifier::None,
            explicit_object: false,
            is_consteval: false,
            is_volatile: false,
            signature: None,
            defaulted_parameters: 0,
            parameter_names: Vec::new(),
            usr: None,
            calling_convention: CallingConvention::default(),
        }
    }

    /// A member a class inherits numbers from the stem on, past what the
    /// class's namespace holds and the members before it; one deleted or
    /// with no identifier on the instantiation takes nothing.
    #[test]
    fn inherited_members_are_numbered_past_what_is_given() {
        let mut deleted = member("get", Visibility::Public);
        deleted.explicitness = Some(Explicitness::Deleted);
        let members = [
            member("get", Visibility::Public),
            member("get", Visibility::Public),
            deleted,
            member("get", Visibility::Public),
            member("get", Visibility::Public),
            member("set", Visibility::Public),
        ];
        let some = |ident: &str| Some(ident.to_owned());
        let idents = inherited_member_idents(
            &QualifiedName::new_from_cpp_name("ns::B"),
            &QualifiedName::new_from_cpp_name("ns::SA"),
            &members,
            &[
                some("SA_get"),
                some("SA_get1"),
                some("SA_get2"),
                None,
                some("SA_get3"),
                some("SA_set"),
            ],
            |name| matches!(name, "B_SA_get" | "B_SA_get2"),
        );
        assert_eq!(
            idents,
            [
                some("B_SA_get1"),
                some("B_SA_get3"),
                None,
                None,
                some("B_SA_get4"),
                some("B_SA_set"),
            ]
        );
    }

    /// An overload set numbers from the stem on, past what the caller holds
    /// and what the members before took; one not bound takes nothing.
    #[test]
    fn instantiation_members_are_numbered_past_what_is_taken() {
        let members = [
            member("get", Visibility::Public),
            member("get", Visibility::Public),
            member("get", Visibility::Private),
            member("get", Visibility::Public),
            member("set", Visibility::Public),
        ];
        let idents = instantiation_member_idents(
            &QualifiedName::new_from_cpp_name("IbSA"),
            &members,
            |name| matches!(name, "IbSA_get" | "IbSA_get2"),
        );
        assert_eq!(
            idents,
            [
                Some("IbSA_get1".to_owned()),
                Some("IbSA_get3".to_owned()),
                None,
                Some("IbSA_get4".to_owned()),
                Some("IbSA_set".to_owned()),
            ]
        );
    }
}
