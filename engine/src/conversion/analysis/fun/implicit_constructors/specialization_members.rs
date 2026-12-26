// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The classes the special member rules run over: those the header defines,
//! and the specializations of class templates which they hold or derive from.
//!
//! bindgen writes no struct for a specialization `S<int>` of a class template
//! `S`, only the template, generic over the type parameters its layout uses.
//! A specialization instantiated from the primary template has the template's
//! bases, members and declared special members with the arguments put in
//! place of the parameters ([temp.inst]/3, [temp.spec.general]/4), so the same
//! rules run over the template's fields with the arguments substituted. One
//! instantiated from a partial specialization, or an explicit specialization,
//! has members of its own which bindgen does not report, and gets no entry.

use std::borrow::Cow;

use indexmap::map::IndexMap as HashMap;
use indexmap::set::IndexSet as HashSet;
use quote::ToTokens;
use syn::visit_mut::{visit_type_mut, VisitMut};
use syn::{GenericArgument, PathArguments, Type, TypePath};

use crate::conversion::analysis::depth_first::HasFieldsAndBases;
use crate::conversion::analysis::fun::FnPrePhase1;
use crate::conversion::analysis::pod::{
    generic_base_fields, instantiation_spelling, FieldInfo, InstantiationBaseUses, PodAnalysis,
};
use crate::conversion::analysis::type_converter::TypeKind;
use crate::conversion::api::{self, Api, ApiName};
use crate::conversion::apivec::ApiVec;
use crate::conversion::class_graph::ClassGraph;
use crate::conversion::type_helpers::{
    array_element_type, ptr_is_mut, unwrap_reference, unwrap_specialization,
};
use crate::minisyn;
use crate::parse_callbacks::{
    DataMember, InstantiationBase, ParseCallbackResults, SpecializationSpelling,
    TemplateMemberFunction,
};
use crate::types::{make_ident, QualifiedName};
use crate::vendored_bindgen::callbacks::{
    InstantiationKind, MethodKind, SpecialMemberKind, UncheckedUse, Visibility,
};

use super::{
    assignment_operator_kind, explicit_found, source_qualifiers, Declaration, ExplicitFound,
    ExplicitKind,
};

/// Whether any template argument within `ty` is one of `names`.
fn names_any(ty: &Type, names: &HashSet<&QualifiedName>) -> bool {
    let Type::Path(path) = ty else {
        return false;
    };
    path.path
        .segments
        .iter()
        .filter_map(|segment| match &segment.arguments {
            PathArguments::AngleBracketed(arguments) => Some(arguments.args.iter()),
            _ => None,
        })
        .flatten()
        .any(|argument| match argument {
            // A forward declaration of a template says nothing of its
            // specializations, which may be defined.
            GenericArgument::Type(argument @ Type::Path(argument_path)) => {
                let specialization = argument_path
                    .path
                    .segments
                    .last()
                    .is_some_and(|segment| !segment.arguments.is_none());
                (!specialization && names.contains(&QualifiedName::from_type_path(argument_path)))
                    || names_any(argument, names)
            }
            _ => false,
        })
}

/// The marker bindgen writes in a class template member's signature where it
/// names the class template itself (97-template-member-self-instantiation.patch).
const SELF_INSTANTIATION_MARKER: &str = "__bindgen_marker_SelfInstantiation";

/// One class for the special member rules, with what they read of it.
#[derive(Debug)]
pub(super) struct ClassEntry<'a> {
    /// The class, or for a specialization the name it is found by.
    pub(super) name: ApiName,
    /// The class whose declarations are this one's: the class itself, or the
    /// template a specialization is instantiated from.
    pub(super) declarations: QualifiedName,
    pub(super) kind: api::TypeKind,
    pub(super) instantiation_bases: &'a Vec<String>,
    pub(super) instantiation_base_uses: &'a InstantiationBaseUses,
    pub(super) field_info: Cow<'a, [FieldInfo]>,
    pub(super) unconverted_fields: Cow<'a, [FieldInfo]>,
    pub(super) bitfields: &'a Vec<DataMember>,
    pub(super) num_generics: usize,
    pub(super) has_rvalue_reference_fields: bool,
    /// Whether this is a specialization rather than a class bindgen wrote.
    pub(super) specialization: bool,
    /// Whether it leaves a member to a default member initializer which may
    /// not compile for its template arguments.
    pub(super) unchecked_initializers: bool,
    deps: Vec<QualifiedName>,
}

impl HasFieldsAndBases for ClassEntry<'_> {
    fn name(&self) -> &QualifiedName {
        &self.name.name
    }

    fn field_and_base_deps(&self) -> Box<dyn Iterator<Item = &QualifiedName> + '_> {
        Box::new(self.deps.iter())
    }
}

/// An implicit instantiation among a class's bases bindgen could not name,
/// with the entry for it where there is one.
#[derive(Debug)]
pub(super) struct SpecializationBase {
    pub(super) description: String,
    pub(super) entry: Option<QualifiedName>,
}

/// Every class for the special member rules, and the implicit instantiations
/// among each one's unnamed bases.
pub(super) struct ClassEntries<'a> {
    pub(super) entries: Vec<ClassEntry<'a>>,
    pub(super) specialization_bases: HashMap<QualifiedName, Vec<SpecializationBase>>,
    /// The class templates the entries are instantiated from.
    pub(super) templates: Vec<QualifiedName>,
}

struct Template<'a> {
    name: &'a ApiName,
    analysis: &'a PodAnalysis,
    has_rvalue_reference_fields: bool,
    parameters: Vec<syn::Ident>,
    deps: Vec<QualifiedName>,
    /// The bases bindgen wrote with template arguments, by the type of the
    /// field it gave each, and whether that type says what clang's spelling
    /// of the base says.
    base_fields: Vec<(Type, bool)>,
}

pub(super) fn class_entries<'a>(
    apis: &'a ApiVec<FnPrePhase1>,
    graph: &ClassGraph,
    results: &ParseCallbackResults,
) -> ClassEntries<'a> {
    let templates: HashMap<&QualifiedName, Template<'a>> = apis
        .iter()
        .filter_map(|api| match api {
            Api::Struct {
                name,
                analysis,
                details,
                ..
            } if analysis.num_generics > 0 => Some((
                &name.name,
                Template {
                    name,
                    analysis,
                    has_rvalue_reference_fields: details.has_rvalue_reference_fields,
                    parameters: details
                        .item
                        .generics
                        .type_params()
                        .map(|param| param.ident.clone())
                        .collect(),
                    deps: api.field_and_base_deps().cloned().collect(),
                    base_fields: generic_base_fields(
                        &details.item,
                        results.data_members(&name.name).unwrap_or_default(),
                    )
                    .into_iter()
                    .map(|(field, path)| {
                        let faithful = results
                            .get_bases(&name.name)
                            .and_then(|bases| bases.dependent.get(&field.to_string()))
                            .zip(instantiation_spelling(path))
                            .is_some_and(|(clang, written)| {
                                unqualified(clang) == unqualified(&written)
                            });
                        (Type::Path(path.clone()), faithful)
                    })
                    .collect(),
                },
            )),
            _ => None,
        })
        .collect();
    // Each concrete type bindgen wrote as an instantiation, by how it wrote it.
    let concrete_types: HashMap<String, &QualifiedName> = apis
        .iter()
        .filter_map(|api| match api {
            Api::ConcreteType {
                name,
                rs_definition: Some(definition),
                ..
            } => Some((compact(&definition.0), &name.name)),
            _ => None,
        })
        .collect();
    // A specialization on an argument the header only declares gets no entry:
    // the constructors C++ writes for it, and for whatever holds it, destroy
    // its members on the way out ([class.base.init]/12), and that can need
    // the argument complete.
    let incomplete: HashSet<&QualifiedName> = apis
        .iter()
        .filter_map(|api| match api {
            Api::ConcreteType {
                name,
                incomplete_argument: Some(_),
                ..
            }
            | Api::ForwardDeclaration { name, .. } => Some(&name.name),
            _ => None,
        })
        .collect();
    // The key an implicit instantiation among a class's bases is found by:
    // the concrete type bindgen wrote for it, or a name of its own.
    let base_key = |ty: &Type| -> QualifiedName {
        let text = compact(ty);
        concrete_types.get(&text).map_or_else(
            || {
                QualifiedName::new_from_cpp_name(&format!(
                    "specialization {}",
                    text.replace("::", " ")
                ))
            },
            |concrete| (*concrete).clone(),
        )
    };
    // Every specialization asked about, and each one's own bases, which ask
    // about more: worked through as a queue rather than by recursion, as a
    // base may lead to arbitrarily many.
    let mut queue: std::collections::VecDeque<(QualifiedName, Type)> = apis
        .iter()
        .filter_map(|api| match api {
            Api::ConcreteType {
                name,
                rs_definition: Some(definition),
                ..
            } => Some((name.name.clone(), definition.0.clone())),
            _ => None,
        })
        .collect();
    let mut bases_of_structs: Vec<(&'a Api<FnPrePhase1>, Vec<SpecializationBase>)> = Vec::new();
    for api in apis.iter() {
        let Api::Struct { name, .. } = api else {
            continue;
        };
        let bases = graph
            .instantiation_bases(&name.name)
            .iter()
            .map(|edge| {
                let base = edge.base();
                let entry = match (&base.kind, rendered_base(base)) {
                    (InstantiationKind::Implicit, Some(ty)) => {
                        let key = base_key(&ty);
                        queue.push_back((key.clone(), ty));
                        Some(key)
                    }
                    _ => None,
                };
                SpecializationBase {
                    description: describe_instantiation_base(base),
                    entry,
                }
            })
            .collect();
        bases_of_structs.push((api, bases));
    }
    let mut specializations: HashMap<QualifiedName, ClassEntry<'a>> = HashMap::new();
    let mut specialization_bases: HashMap<QualifiedName, Vec<SpecializationBase>> = HashMap::new();
    // Keys which got no entry, so that a second request for one does not
    // build it again.
    let mut refused: HashSet<QualifiedName> = HashSet::new();
    while let Some((key, ty)) = queue.pop_front() {
        if specializations.contains_key(&key) || refused.contains(&key) {
            continue;
        }
        let entry = (!incomplete.contains(&key) && !names_any(&ty, &incomplete))
            .then(|| specialization_entry(&templates, results, key.clone(), &ty))
            .flatten();
        let Some((mut entry, arguments)) = entry else {
            refused.insert(key);
            continue;
        };
        let Some(template) = templates.get(&entry.declarations) else {
            continue;
        };
        // The template's own bases, with the specialization's arguments in
        // place of its parameters ([temp.inst]/3). One which names a
        // parameter is a specialization clang had to choose a definition
        // for, which is the primary template's unless its class template
        // has another; one which names none is the specialization it always
        // was, of the kind bindgen reported.
        let arguments: Vec<&Type> = arguments.iter().collect();
        let mut substitution = Substitution {
            namespace: &template.name.name,
            parameters: &template.parameters,
            arguments: &arguments,
        };
        let edges = graph.instantiation_bases(&entry.declarations);
        let written_edges: HashSet<String> = edges
            .iter()
            .filter_map(|edge| rendered_base(edge.base()))
            .map(|written| compact(&written))
            .collect();
        let mut ask = |written: &Type, kind: Option<InstantiationKind>| {
            let mut ty = written.clone();
            substitution.visit_type_mut(&mut ty);
            let primary = if compact(&ty) == compact(written) {
                matches!(kind, Some(InstantiationKind::Implicit))
            } else {
                matches!(&ty, Type::Path(path)
                    if !results.is_specialized_template(&QualifiedName::from_type_path(path)))
            };
            primary.then(|| {
                let key = base_key(&ty);
                queue.push_back((key.clone(), ty));
                key
            })
        };
        let mut bases: Vec<SpecializationBase> = edges
            .iter()
            .map(|edge| {
                let base = edge.base();
                SpecializationBase {
                    description: describe_instantiation_base(base),
                    entry: rendered_base(base).and_then(|written| ask(&written, Some(base.kind))),
                }
            })
            .collect();
        // A base which names a parameter, `B<T>`, bindgen reports as no
        // specialization at all, as it is none until the arguments are
        // known; its field says which template it names, where it says what
        // clang's spelling says: the field for `B<T *>` is written `B<T>`.
        bases.extend(
            template
                .base_fields
                .iter()
                .filter(|(written, _)| !written_edges.contains(&compact(written)))
                .map(|(written, faithful)| SpecializationBase {
                    description: describe_specialized_base(Some(written), || {
                        written.to_token_stream().to_string()
                    }),
                    entry: faithful.then(|| ask(written, None)).flatten(),
                }),
        );
        entry
            .deps
            .extend(bases.iter().filter_map(|base| base.entry.clone()));
        if !bases.is_empty() {
            specialization_bases.insert(key.clone(), bases);
        }
        specializations.insert(key, entry);
    }
    for entry in specializations.values_mut() {
        entry.deps.retain(|dep| !refused.contains(dep));
    }
    // A base asked about which got no entry is one the rules cannot run over.
    let forget_refused = |bases: &mut Vec<SpecializationBase>| {
        for base in bases.iter_mut() {
            if base
                .entry
                .as_ref()
                .is_some_and(|entry| !specializations.contains_key(entry))
            {
                base.entry = None;
            }
        }
    };
    for bases in specialization_bases.values_mut() {
        forget_refused(bases);
    }
    let mut real_entries = Vec::new();
    for (api, mut bases) in bases_of_structs {
        let Api::Struct {
            name,
            analysis,
            details,
            ..
        } = api
        else {
            continue;
        };
        forget_refused(&mut bases);
        let deps = api
            .field_and_base_deps()
            .cloned()
            .chain(bases.iter().filter_map(|base| base.entry.clone()))
            .collect();
        if !bases.is_empty() {
            specialization_bases.insert(name.name.clone(), bases);
        }
        real_entries.push(ClassEntry {
            name: name.clone(),
            declarations: name.name.clone(),
            kind: analysis.kind,
            instantiation_bases: &analysis.instantiation_bases,
            instantiation_base_uses: &analysis.instantiation_base_uses,
            field_info: Cow::Borrowed(&analysis.field_info),
            unconverted_fields: Cow::Borrowed(&analysis.unconverted_fields),
            bitfields: &analysis.bitfields,
            num_generics: analysis.num_generics,
            has_rvalue_reference_fields: details.has_rvalue_reference_fields,
            specialization: false,
            unchecked_initializers: false,
            deps,
        });
    }
    let used_templates = specializations
        .values()
        .map(|entry| entry.declarations.clone())
        .collect::<indexmap::IndexSet<_>>()
        .into_iter()
        .collect();
    ClassEntries {
        entries: real_entries
            .into_iter()
            .chain(specializations.into_values())
            .collect(),
        specialization_bases,
        templates: used_templates,
    }
}

/// `spelling` without whitespace or qualifiers: the form in which clang's
/// spelling of a base and the one read back from bindgen's field for it
/// compare, as clang qualifies a name as the source wrote it.
fn unqualified(spelling: &str) -> String {
    let mut out = String::with_capacity(spelling.len());
    let mut word = String::new();
    let mut chars = spelling.chars().filter(|c| !c.is_whitespace()).peekable();
    while let Some(c) = chars.next() {
        if c.is_alphanumeric() || c == '_' {
            word.push(c);
        } else if c == ':' && chars.peek() == Some(&':') {
            chars.next();
            word.clear();
        } else {
            out.push_str(&word);
            word.clear();
            out.push(c);
        }
    }
    out.push_str(&word);
    out
}

/// How a base which is a specialization is described to the user: as the
/// header names it, where bindgen could write its type as `written`, and as
/// `otherwise` says where it could not.
fn describe_specialized_base(written: Option<&Type>, otherwise: impl FnOnce() -> String) -> String {
    let spelling = match written {
        Some(Type::Path(path)) => instantiation_spelling(path),
        _ => None,
    };
    format!("base class `{}`", spelling.unwrap_or_else(otherwise))
}

/// [`describe_specialized_base`] for a base bindgen reports.
fn describe_instantiation_base(base: &InstantiationBase) -> String {
    describe_specialized_base(rendered_base(base).as_ref(), || {
        base.spelling
            .as_ref()
            .map(SpecializationSpelling::as_str)
            .or(base.rendered.as_deref())
            .unwrap_or_default()
            .to_owned()
    })
}

/// The type of a base which is a specialization, as bindgen writes its field,
/// without the specialization marker.
fn rendered_base(base: &InstantiationBase) -> Option<Type> {
    base.rendered
        .as_deref()
        .and_then(|rendered| syn::parse_str::<Type>(rendered).ok())
        .map(|rendered| match &rendered {
            Type::Path(path) => unwrap_specialization(path).cloned().unwrap_or(rendered),
            _ => rendered,
        })
}

/// The entry for `ty`, a specialization as bindgen writes it, `root::S<u32>`,
/// where it is one of a class template bindgen wrote a generic struct for and
/// the arguments are those of its parameters; with those arguments. `None`
/// too where what the template declares is no guide to its instantiations.
fn specialization_entry<'a>(
    templates: &HashMap<&QualifiedName, Template<'a>>,
    results: &ParseCallbackResults,
    key: QualifiedName,
    ty: &Type,
) -> Option<(ClassEntry<'a>, Vec<Type>)> {
    let Type::Path(path) = ty else {
        return None;
    };
    let template = templates
        .get(&QualifiedName::from_type_path(path))
        .filter(|template| {
            !results.special_members_vary(&template.name.name)
                && !results.may_not_compile(&template.name.name, UncheckedUse::AnyObject)
        })?;
    let arguments: Vec<&Type> = match &path.path.segments.last()?.arguments {
        PathArguments::AngleBracketed(arguments) => arguments
            .args
            .iter()
            .filter_map(|argument| match argument {
                GenericArgument::Type(ty) => Some(ty),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    if arguments.len() != template.parameters.len() {
        return None;
    }
    let mut substitution = Substitution {
        namespace: &template.name.name,
        parameters: &template.parameters,
        arguments: &arguments,
    };
    let substitute =
        |fields: &[FieldInfo], substitution: &mut Substitution<'_>| -> Vec<FieldInfo> {
            fields
                .iter()
                .filter(|field| !is_phantom(&field.ty))
                .map(|field| substitution.field(field))
                .collect()
        };
    let field_info = substitute(&template.analysis.field_info, &mut substitution);
    let unconverted_fields = substitute(&template.analysis.unconverted_fields, &mut substitution);
    // Nor does anything say what a member does whose type names a parameter
    // and did not convert, such as one of `Box<T>`: `Box` may have a
    // specialization for the argument, and the field may be written without
    // part of what the argument says.
    if template
        .analysis
        .unconverted_fields
        .iter()
        .filter(|field| !is_phantom(&field.ty))
        .zip(&unconverted_fields)
        .any(|(written, substituted)| compact(&written.ty) != compact(&substituted.ty))
    {
        return None;
    }
    // A member bindgen wrote as bytes is not the bytes: nothing here says what
    // its type does when copied or destroyed.
    if field_info.iter().any(|field| field.holds_blob) {
        return None;
    }
    // An argument may make a member an rvalue reference, which deletes the
    // copy constructor ([class.copy.ctor]/10.3) as one the template declares
    // does.
    let has_rvalue_reference_fields = template.has_rvalue_reference_fields
        || field_info
            .iter()
            .any(|field| matches!(field.type_kind, TypeKind::RValueReference));
    let deps = template
        .deps
        .iter()
        .cloned()
        .chain(
            field_info
                .iter()
                .filter_map(|field| match array_element_type(&field.ty) {
                    Type::Path(path) if matches!(field.type_kind, TypeKind::Regular) => {
                        Some(QualifiedName::from_type_path(path))
                    }
                    _ => None,
                }),
        )
        .filter(|dep| *dep != key)
        .collect();
    let arguments = arguments.into_iter().cloned().collect();
    let entry = ClassEntry {
        name: ApiName::new_from_qualified_name(key),
        declarations: template.name.name.clone(),
        kind: template.analysis.kind,
        instantiation_bases: &template.analysis.instantiation_bases,
        instantiation_base_uses: &template.analysis.instantiation_base_uses,
        field_info: Cow::Owned(field_info),
        unconverted_fields: Cow::Owned(unconverted_fields),
        bitfields: &template.analysis.bitfields,
        num_generics: 0,
        has_rvalue_reference_fields,
        specialization: true,
        unchecked_initializers: results
            .may_not_compile(&template.name.name, UncheckedUse::DefaultMemberInitializer),
        deps,
    };
    Some((entry, arguments))
}

/// The tokens of `ty` without whitespace, which is how two renderings of one
/// type are compared.
fn compact(ty: &Type) -> String {
    ty.to_token_stream()
        .to_string()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect()
}

/// The field bindgen gives a generic struct for each type parameter its
/// layout does not use, which is no member.
fn is_phantom(ty: &Type) -> bool {
    matches!(ty, Type::Path(path) if path.path.segments.last().is_some_and(|last| last.ident == "PhantomData"))
}

/// Puts each argument in place of its template parameter.
struct Substitution<'s> {
    /// The template's, where conversion puts its parameters.
    namespace: &'s QualifiedName,
    parameters: &'s [syn::Ident],
    arguments: &'s [&'s Type],
}

impl Substitution<'_> {
    /// `field` in the specialization. A member whose type is the parameter
    /// takes its kind from the argument: a pointer argument makes it a
    /// pointer member, a reference one a reference member.
    fn field(&mut self, field: &FieldInfo) -> FieldInfo {
        let mut field = field.clone();
        let was_parameter = self.argument_for(&field.ty).is_some();
        self.visit_type_mut(&mut field.ty);
        if was_parameter && matches!(field.type_kind, TypeKind::Regular) {
            field.type_kind = match &field.ty {
                Type::Ptr(_) => TypeKind::Pointer,
                Type::Path(path) if unwrap_reference(path, true).is_some() => {
                    TypeKind::RValueReference
                }
                Type::Path(path) => match unwrap_reference(path, false) {
                    Some(pointer) if ptr_is_mut(&pointer.mutability) => TypeKind::MutableReference,
                    Some(_) => TypeKind::Reference,
                    None => TypeKind::Regular,
                },
                _ => TypeKind::Regular,
            };
        }
        field
    }

    /// The argument for `ty`, where it is a template parameter: conversion
    /// writes one under `output` and the template's namespace.
    fn argument_for(&self, ty: &Type) -> Option<&Type> {
        let Type::Path(TypePath {
            qself: None, path, ..
        }) = ty
        else {
            return None;
        };
        let mut segments = path.segments.iter();
        let last = segments.next_back()?;
        let in_template = path.leading_colon.is_none()
            && segments.next().is_none_or(|first| {
                first.ident == "output"
                    && segments
                        .map(|segment| segment.ident.to_string())
                        .eq(self.namespace.ns_segment_iter().map(str::to_string))
            });
        if !in_template || !last.arguments.is_none() {
            return None;
        }
        self.parameters
            .iter()
            .position(|parameter| *parameter == last.ident)
            .and_then(|position| self.arguments.get(position).copied())
    }
}

impl VisitMut for Substitution<'_> {
    fn visit_type_mut(&mut self, ty: &mut Type) {
        if let Some(argument) = self.argument_for(ty) {
            *ty = argument.clone();
            return;
        }
        visit_type_mut(self, ty);
    }
}

/// What a class template declares of its special members and constructors,
/// apart from its constructor templates.
pub(super) fn template_declarations<'r>(
    template: &QualifiedName,
    results: &'r ParseCallbackResults,
) -> impl Iterator<Item = Declaration> + 'r {
    results
        .template_member_functions(template)
        .iter()
        .filter_map(template_declaration)
}

/// The receiver of `member`, then its parameters, as
/// `assignment_operator_kind` and `source_qualifiers` read a member bindgen
/// generated.
fn member_inputs(
    member: &TemplateMemberFunction,
) -> Option<syn::punctuated::Punctuated<minisyn::FnArg, syn::token::Comma>> {
    let signature = member.signature.as_ref()?;
    let marker = make_ident(SELF_INSTANTIATION_MARKER);
    let mut inputs = syn::punctuated::Punctuated::new();
    inputs.push(minisyn::FnArg(syn::parse_quote! { this: *mut #marker }));
    for argument in &signature.arguments {
        inputs.push(minisyn::FnArg(syn::parse_str(argument).ok()?));
    }
    Some(inputs)
}

/// The declaration `member` is, if it is one the rules read.
fn template_declaration(member: &TemplateMemberFunction) -> Option<Declaration> {
    let inputs = member_inputs(member);
    let source = |rvalue| {
        inputs
            .as_ref()
            .and_then(|inputs| source_qualifiers(inputs, rvalue))
    };
    let (kind, source) = match member.special_member {
        Some(SpecialMemberKind::DefaultConstructor) => (ExplicitKind::DefaultConstructor, None),
        // A copy constructor whose source autocxx cannot read is taken as
        // `T(T&)`, which grants the least: it copies no `const` object.
        Some(SpecialMemberKind::CopyConstructor) => match source(false) {
            source @ Some(qualifiers) if qualifiers.is_const => {
                (ExplicitKind::ConstCopyConstructor, source)
            }
            _ => (ExplicitKind::NonConstCopyConstructor, None),
        },
        Some(SpecialMemberKind::MoveConstructor) => (ExplicitKind::MoveConstructor, source(true)),
        Some(SpecialMemberKind::Destructor) => (ExplicitKind::Destructor, None),
        Some(SpecialMemberKind::AssignmentOperator) => (
            assignment_operator_kind(
                inputs.as_ref()?,
                &QualifiedName::new_from_cpp_name(SELF_INSTANTIATION_MARKER),
                Clone::clone,
            )?,
            None,
        ),
        None if matches!(member.kind, MethodKind::Constructor) => {
            (ExplicitKind::OtherConstructor, None)
        }
        None => return None,
    };
    Some(Declaration {
        kind,
        found: match explicit_found(member.explicitness, member.visibility) {
            // One nobody outside may call is known not to be called.
            ExplicitFound::UserDefined(
                visibility @ (Visibility::Public | Visibility::Protected),
            ) if kind != ExplicitKind::Destructor => ExplicitFound::InstantiatedOnUse(visibility),
            found => found,
        },
        is_deprecated: member.attributes.is_deprecated(),
        source,
        // Without a signature nothing says that it has none.
        has_parameters: inputs.is_none_or(|inputs| inputs.len() > 1),
    })
}

#[cfg(test)]
mod tests {
    use syn::{parse_quote, Type};

    use super::{template_declaration, unqualified, Substitution};
    use crate::attributes::AttributeFacts;
    use crate::conversion::analysis::fun::implicit_constructors::{
        ExplicitFound, ExplicitKind, SourceQualifiers,
    };
    use crate::conversion::analysis::pod::FieldInfo;
    use crate::conversion::analysis::type_converter::TypeKind;
    use crate::conversion::calling_convention::CallingConvention;
    use crate::parse_callbacks::{TemplateMemberFunction, TemplateMemberSignature};
    use crate::types::QualifiedName;
    use crate::vendored_bindgen::callbacks::{
        Explicitness, MethodKind, RefQualifier, SpecialMemberKind, Visibility,
    };

    #[test]
    fn spellings_compare_without_qualifiers_or_whitespace() {
        assert_eq!(unqualified("ns::C1<T *>"), "C1<T*>");
        assert_eq!(unqualified("::a::b::C<x::Y, const T &>"), "C<Y,constT&>");
        assert_ne!(unqualified("C1<T *>"), unqualified("C1<T>"));
    }

    fn field(ty: Type) -> FieldInfo {
        FieldInfo {
            name: Some("w".to_owned()),
            ty,
            type_kind: TypeKind::Regular,
            is_const: false,
            is_volatile: false,
            holds_std_array: false,
            holds_blob: false,
            instantiated_template: None,
            instantiation: None,
            has_default_initializer: false,
            bindgen_opaque_data: false,
            bindgen_synthetic: false,
        }
    }

    fn substituted(ty: Type, argument: &Type) -> FieldInfo {
        let parameters: [syn::Ident; 1] = [syn::parse_quote!(T)];
        let arguments = [argument];
        let template = QualifiedName::new_from_cpp_name("ns::S");
        Substitution {
            namespace: &template,
            parameters: &parameters,
            arguments: &arguments,
        }
        .field(&field(ty))
    }

    /// A member of the parameter's type is a member of the argument's, and
    /// a pointer argument makes it a pointer member.
    #[test]
    fn parameter_members_take_the_argument() {
        let held = substituted(parse_quote! { output::ns::T }, &parse_quote! { root::A });
        assert_eq!(held.ty, parse_quote! { root::A });
        assert!(matches!(held.type_kind, TypeKind::Regular));
        let pointer = substituted(parse_quote! { T }, &parse_quote! { *mut root::A });
        assert!(matches!(pointer.type_kind, TypeKind::Pointer));
        let reference = substituted(
            parse_quote! { T },
            &parse_quote! { __bindgen_marker_Reference<*const root::A> },
        );
        assert!(matches!(reference.type_kind, TypeKind::Reference));
        let array = substituted(
            parse_quote! { [output::ns::T; 3usize] },
            &parse_quote! { u32 },
        );
        assert_eq!(array.ty, parse_quote! { [u32; 3usize] });
        let nested = substituted(
            parse_quote! { cxx::CxxVector<output::ns::T> },
            &parse_quote! { root::A },
        );
        assert_eq!(nested.ty, parse_quote! { cxx::CxxVector<root::A> });
    }

    /// Only the parameter itself is replaced, not a type which happens to
    /// end in its name.
    #[test]
    fn other_types_are_left_alone() {
        let other = substituted(parse_quote! { output::other::T }, &parse_quote! { u32 });
        assert_eq!(other.ty, parse_quote! { output::other::T });
        let generic = substituted(parse_quote! { output::ns::T<u8> }, &parse_quote! { u32 });
        assert_eq!(generic.ty, parse_quote! { output::ns::T<u8> });
    }

    fn member(
        kind: MethodKind,
        special_member: Option<SpecialMemberKind>,
        arguments: &[&str],
    ) -> TemplateMemberFunction {
        TemplateMemberFunction {
            name: "m".to_owned(),
            operator: None,
            kind,
            is_const: false,
            visibility: Visibility::Public,
            special_member,
            explicitness: None,
            attributes: AttributeFacts::default(),
            ref_qualifier: RefQualifier::None,
            explicit_object: false,
            is_consteval: false,
            is_volatile: false,
            signature: Some(TemplateMemberSignature {
                arguments: arguments
                    .iter()
                    .map(|argument| (*argument).to_owned())
                    .collect(),
                return_type: None,
                is_variadic: false,
            }),
            defaulted_parameters: 0,
            parameter_names: Vec::new(),
            usr: None,
            calling_convention: CallingConvention::default(),
        }
    }

    const CONST_SELF: &str =
        "other: __bindgen_marker_Reference<*const __bindgen_marker_SelfInstantiation>";
    const MUT_SELF: &str =
        "other: __bindgen_marker_Reference<*mut __bindgen_marker_SelfInstantiation>";
    const RVALUE_SELF: &str =
        "other: __bindgen_marker_RValueReference<*mut __bindgen_marker_SelfInstantiation>";
    const CONST_RVALUE_SELF: &str =
        "other: __bindgen_marker_RValueReference<*const __bindgen_marker_SelfInstantiation>";

    const CONST_VOLATILE_SELF: &str = "other: __bindgen_marker_Reference<*const __bindgen_marker_Volatile<__bindgen_marker_SelfInstantiation>>";

    fn kind_of(member: &TemplateMemberFunction) -> Option<ExplicitKind> {
        template_declaration(member).map(|declaration| declaration.kind)
    }

    /// A copy constructor is filed by the constness of its source, and one
    /// whose source is unknown as the one which copies no `const` object.
    #[test]
    fn copy_constructors_are_filed_by_their_source() {
        let copy = Some(SpecialMemberKind::CopyConstructor);
        assert_eq!(
            kind_of(&member(MethodKind::Constructor, copy, &[CONST_SELF])),
            Some(ExplicitKind::ConstCopyConstructor)
        );
        assert_eq!(
            kind_of(&member(MethodKind::Constructor, copy, &[MUT_SELF])),
            Some(ExplicitKind::NonConstCopyConstructor)
        );
        let mut unknown = member(MethodKind::Constructor, copy, &[]);
        unknown.signature = None;
        assert_eq!(
            kind_of(&unknown),
            Some(ExplicitKind::NonConstCopyConstructor)
        );
    }

    /// A move constructor is filed with the qualifiers of its source, as a
    /// class's is, and so is a copy constructor.
    #[test]
    fn sources_are_read_with_their_qualifiers() {
        let moves = Some(SpecialMemberKind::MoveConstructor);
        let copy = Some(SpecialMemberKind::CopyConstructor);
        let qualifiers = |is_const, is_volatile| {
            Some(SourceQualifiers {
                is_const,
                is_volatile,
            })
        };
        for (special_member, argument, expected) in [
            (moves, RVALUE_SELF, qualifiers(false, false)),
            (moves, CONST_RVALUE_SELF, qualifiers(true, false)),
            (copy, CONST_SELF, qualifiers(true, false)),
            (copy, CONST_VOLATILE_SELF, qualifiers(true, true)),
        ] {
            let declared = member(MethodKind::Constructor, special_member, &[argument]);
            assert_eq!(
                template_declaration(&declared).and_then(|declaration| declaration.source),
                expected,
                "{argument}"
            );
        }
    }

    /// An `operator=` counts only where it assigns from the class itself.
    #[test]
    fn assignment_operators_are_filed_by_their_source() {
        let assignment = Some(SpecialMemberKind::AssignmentOperator);
        assert_eq!(
            kind_of(&member(MethodKind::Normal, assignment, &[CONST_SELF])),
            Some(ExplicitKind::ConstCopyAssignmentOperator)
        );
        assert_eq!(
            kind_of(&member(MethodKind::Normal, assignment, &[RVALUE_SELF])),
            Some(ExplicitKind::MoveAssignmentOperator)
        );
        assert_eq!(
            kind_of(&member(MethodKind::Normal, assignment, &["other: u32"])),
            None
        );
    }

    /// Any other constructor is one, `= delete` is kept, and an ordinary
    /// member function is no declaration the rules read.
    #[test]
    fn other_members() {
        assert_eq!(
            kind_of(&member(MethodKind::Constructor, None, &["x: u32"])),
            Some(ExplicitKind::OtherConstructor)
        );
        let mut deleted = member(
            MethodKind::Constructor,
            Some(SpecialMemberKind::DefaultConstructor),
            &[],
        );
        deleted.explicitness = Some(Explicitness::Deleted);
        assert!(matches!(
            template_declaration(&deleted).map(|declaration| (declaration.kind, declaration.found)),
            Some((ExplicitKind::DefaultConstructor, ExplicitFound::Deleted))
        ));
        assert_eq!(kind_of(&member(MethodKind::Normal, None, &[])), None);
    }
}
