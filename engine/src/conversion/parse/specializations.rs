// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! bindgen's `__bindgen_marker_Specialization<Written, (A0, A1, ...)>`.
//!
//! bindgen writes a template instantiation as `Written`: its template applied
//! to the arguments for the parameters the definition uses, under the names
//! the header spelled them with. The marker adds every argument of the
//! specialization as clang's canonical type has them, each as
//! `__bindgen_marker_CppName<T, "spelling">`. It is a fake type, so nothing
//! which reaches rustc or the analysis may still hold one: each is either
//! written back as `Written`, which is what bindgen emits without the marker,
//! or *completed* - written as its template applied to all of the canonical
//! arguments, which C++ is then spelled from.
//!
//! An instantiation of an identity template
//! ([`crate::known_types::TypeDatabase::is_identity_template`]) is completed
//! where it is used - a parameter, a return, an alias target, the payload of
//! a `std::unique_ptr` or `std::shared_ptr` - if every argument, at every
//! depth, is one [`allowed`] lets through. Any other class template's
//! instantiation used there whose written form loses arguments - its
//! template drops a parameter, or so does one instantiated among its
//! canonical arguments at any depth - is completed too, unless it is a type
//! autocxx knows or a directive gave the template a route of its own; not in
//! the target of an alias the header declares, which keeps the identity it
//! always had, unless an argument there is a template written with none of
//! its arguments, which C++ has no spelling for: libstdc++'s `std::ostream`
//! is `basic_ostream<char, char_traits>` as written. A field, base or
//! variable is layout, which `Written` describes, and is written back -
//! except where `Written` names another specialization than the member's,
//! which is completed as such a use is, so that the analysis names the
//! member's own type: `Handle<Item, Tag>` for a member bindgen writes
//! `Handle<Item>`. Every other marker is written back, so nothing else
//! changes: an identity template's instantiation as another template's
//! argument is named in C++ by that template's arguments, which are as
//! bindgen wrote them; and any other instantiation keeps the identity it
//! always had.
//!
//! `std::basic_string<char>` with the default traits and allocator is
//! written as `std::string` wherever it is used, and
//! `std::basic_string_view<char>` with the default traits as
//! `std::string_view`.
//!
//! A map's specialization may itself be an argument of another map, in the
//! mapped type and the allocator, and of a `std::pair` or `std::vector`
//! there: never in a key, comparator, hasher or key equality. It is allowed
//! where its spelling is the one its own arguments, allowed in turn, give it;
//! it is completed with the map holding it, and C++ names it by that spelling.
//! A map holding one which is not allowed is written back, as any other map
//! over an argument outside the list is.
//!
//! bindgen also marks an instantiation written through an alias template
//! which reorders, fixes or defaults the arguments of what it aliases, as
//! `__bindgen_marker_WrittenArgumentsDiffer<T>`: its `Written` names another
//! specialization. Where `Written` is layout the mark is dropped: the
//! instantiation is completed as a use completes it, or else written back. In a
//! use, an instantiation completed as above is completed from its canonical
//! arguments; one whose templates drop no parameter is written as bindgen
//! writes that specialization spelled directly, so both spellings are one
//! type; any other keeps the mark for the type converter to refuse.

use crate::conversion::analysis::cv_type::Cv;
use crate::conversion::cpp_name::ANONYMOUS_NAMESPACE;
use crate::conversion::cpp_type::{Builtin, CppType, NamedType, TemplateArg};
use crate::conversion::{CppName, ScopeKind};
use crate::vendored_bindgen::callbacks::{
    ClassKey, CppBuiltin, CppNamedType, CppScopeKind, CppTag, CppTypeFacts, CppTypeKind,
};
use std::cell::RefCell;

use super::identity::{identity_of_marker, WrittenIdentities};
use crate::conversion::api::MapContainer;
use crate::conversion::std_containers::StdContainer;
use crate::conversion::std_kinds::{StdFunctor, StdKind};
use crate::conversion::type_helpers::unwrap_written_arguments_differ;
use crate::known_types::{known_types, TypeDatabase};
use crate::types::QualifiedName;
use syn::parse_quote;
use syn::{
    punctuated::Punctuated,
    visit_mut::{self, VisitMut},
    AngleBracketedGenericArguments, Expr, ExprLit, GenericArgument, Item, ItemMod, Lit,
    PathArguments, PointerMutability, Type, TypePath, TypePtr,
};

const MARKER: &str = "__bindgen_marker_Specialization";
const CPP_NAME: &str = "__bindgen_marker_CppName";
const CONST: &str = "__bindgen_marker_Const";

/// `Written` and the canonical arguments, if `typ` is a marker.
pub(super) fn marker_parts(typ: &TypePath) -> Option<(&Type, &Type)> {
    let args = marker_arguments(typ, MARKER)?;
    let mut args = args.iter();
    match (args.next(), args.next(), args.next()) {
        (Some(GenericArgument::Type(written)), Some(GenericArgument::Type(arguments)), None) => {
            Some((written, arguments))
        }
        _ => None,
    }
}

/// The arguments of `typ`, if it is the marker called `name`.
fn marker_arguments<'a>(
    typ: &'a TypePath,
    name: &str,
) -> Option<&'a Punctuated<GenericArgument, syn::token::Comma>> {
    if typ.qself.is_some() || typ.path.segments.len() != 1 {
        return None;
    }
    let segment = typ.path.segments.first()?;
    if segment.ident != name {
        return None;
    }
    match &segment.arguments {
        PathArguments::AngleBracketed(args) => Some(&args.args),
        _ => None,
    }
}

/// Writes every marker back as its `Written`, which is what bindgen emits
/// without the marker. The written-arguments mark is dropped too unless
/// `keep_differ`. Each marker written back for the analysis is recorded with
/// its identity.
struct Strip<'a> {
    keep_differ: bool,
    record: Option<&'a RefCell<WrittenIdentities>>,
}

/// For layout: fields, bases and variables. Each marker is written back as
/// its `Written`, except one whose `Written` names another specialization
/// than the member's - its template dropped a parameter, or it was written
/// through an alias which reorders the arguments - which is completed as a
/// use is by [`complete_any`]: the layout is the same, and the analysis names
/// the type by it.
fn strip(ty: &mut Type, cx: Cx) {
    Layout(cx).visit_type_mut(ty);
}

/// [`strip`]'s visitor.
struct Layout<'a>(Cx<'a>);

impl VisitMut for Layout<'_> {
    fn visit_type_mut(&mut self, ty: &mut Type) {
        if let Type::Path(typ) = ty {
            if let Some(inner) = unwrap_written_arguments_differ(typ) {
                let completed = match inner {
                    Type::Path(inner) => marker_parts(inner).and_then(|(written, arguments)| {
                        complete_any(written, arguments, true, self.0)
                    }),
                    _ => None,
                };
                *ty = completed.unwrap_or_else(|| inner.clone());
                self.visit_type_mut(ty);
                return;
            }
            if let Some((written, arguments)) = marker_parts(typ) {
                if let Some(completed) = complete_any(written, arguments, false, self.0) {
                    *ty = completed;
                    return;
                }
                let identity = identity_of_marker(written, arguments);
                *ty = written.clone();
                self.visit_type_mut(ty);
                self.0.record.borrow_mut().record(ty, identity);
                return;
            }
        }
        visit_mut::visit_type_mut(self, ty);
    }
}

/// For a use, where an instantiation written with the wrong arguments has to
/// stay recognisable.
fn strip_keeping_differ(ty: &mut Type, record: &RefCell<WrittenIdentities>) {
    Strip {
        keep_differ: true,
        record: Some(record),
    }
    .visit_type_mut(ty);
}

impl VisitMut for Strip<'_> {
    fn visit_type_mut(&mut self, ty: &mut Type) {
        if let Type::Path(typ) = ty {
            if let Some((written, arguments)) = marker_parts(typ) {
                let identity = identity_of_marker(written, arguments);
                *ty = written.clone();
                self.visit_type_mut(ty);
                if let Some(record) = self.record {
                    record.borrow_mut().record(ty, identity);
                }
                return;
            }
            if !self.keep_differ {
                if let Some(inner) = unwrap_written_arguments_differ(typ) {
                    *ty = inner.clone();
                    self.visit_type_mut(ty);
                    return;
                }
            }
        }
        visit_mut::visit_type_mut(self, ty);
    }
}

/// The bindgen mod as bindgen writes it without the marker: what is emitted
/// verbatim.
pub fn strip_specialization_markers(module: &mut ItemMod) {
    Strip {
        keep_differ: false,
        record: None,
    }
    .visit_item_mod_mut(module);
}

/// The C++ name bindgen reported for the class or enum it calls by a
/// [`QualifiedName`], qualified by its enclosing classes if it is a member
/// of one: `Outer::Value` for bindgen's `Outer_Value`.
pub type ReportedCppName<'a> = &'a dyn Fn(&QualifiedName) -> Option<String>;

/// What marker resolution is told about the class templates in the bindgen
/// mod, beyond the items themselves.
pub struct TemplateFacts<'a> {
    pub(crate) names: ReportedCppName<'a>,
    /// Whether bindgen dropped a parameter of the class template it calls by
    /// this name.
    pub(crate) drops_parameter: &'a dyn Fn(&QualifiedName) -> bool,
    /// Whether a directive gave the class template of this name a route of
    /// its own, which completing its instantiations would bypass.
    pub(crate) directed: &'a dyn Fn(&QualifiedName) -> bool,
    /// Whether the alias of this name is autocxx's own rather than the
    /// header's.
    pub(crate) generated_alias: &'a dyn Fn(&str) -> bool,
}

/// The items the analysis reads: every marker completed or written back,
/// with the identity of each written back.
pub fn items_for_analysis(items: &[Item], facts: &TemplateFacts) -> (Vec<Item>, WrittenIdentities) {
    let mut items = items.to_vec();
    let record = RefCell::new(WrittenIdentities::default());
    for item in &mut items {
        Resolve(Cx {
            facts,
            any_template: true,
            record: &record,
        })
        .visit_item_mut(item);
    }
    (items, record.into_inner())
}

#[derive(Clone, Copy)]
struct Cx<'a> {
    facts: &'a TemplateFacts<'a>,
    /// Whether an instantiation of a template other than a map's may be
    /// completed here: anywhere but in the target of a header's alias.
    any_template: bool,
    record: &'a RefCell<WrittenIdentities>,
}

/// Applies [`resolve`] to every type outside a field or variable.
struct Resolve<'a>(Cx<'a>);

impl VisitMut for Resolve<'_> {
    fn visit_item_mut(&mut self, item: &mut Item) {
        match item {
            Item::Type(alias) => {
                let outer = self.0.any_template;
                self.0.any_template = (self.0.facts.generated_alias)(&alias.ident.to_string());
                visit_mut::visit_item_type_mut(self, alias);
                self.0.any_template = outer;
            }
            Item::Struct(s) => {
                for field in s.fields.iter_mut() {
                    strip(&mut field.ty, self.0);
                }
            }
            Item::Union(u) => {
                for field in &mut u.fields.named {
                    strip(&mut field.ty, self.0);
                }
            }
            // A variable's type is the layout of its storage.
            Item::Static(s) => strip(&mut s.ty, self.0),
            Item::Const(c) => strip(&mut c.ty, self.0),
            _ => visit_mut::visit_item_mut(self, item),
        }
    }

    fn visit_foreign_item_static_mut(&mut self, item: &mut syn::ForeignItemStatic) {
        strip(&mut item.ty, self.0);
    }

    fn visit_type_mut(&mut self, ty: &mut Type) {
        resolve(ty, self.0);
    }
}

/// Completes the instantiations in `ty`, which is a use, that the module
/// documentation lists, and writes back every other marker.
fn resolve(ty: &mut Type, cx: Cx) {
    let names = cx.facts.names;
    match ty {
        Type::Path(typ) => {
            if let Some(inner) = unwrap_written_arguments_differ(typ) {
                // Completing from the canonical arguments does not read the
                // written ones.
                let parts = match inner {
                    Type::Path(inner) => marker_parts(inner),
                    _ => None,
                };
                let resolved = parts.and_then(|(written, arguments)| {
                    if completable(written, arguments, names) {
                        Some(complete(written, arguments))
                    } else {
                        complete_any(written, arguments, true, cx)
                    }
                });
                match resolved {
                    Some(resolved) => *ty = resolved,
                    None => strip_keeping_differ(ty, cx.record),
                }
                return;
            }
            if let Some((written, arguments)) = marker_parts(typ) {
                if let Some(string) = standard_string(written, arguments) {
                    *ty = string;
                    return;
                }
                if completable(written, arguments, names) {
                    *ty = complete(written, arguments);
                } else if let Some(resolved) = complete_any(written, arguments, false, cx) {
                    *ty = resolved;
                } else {
                    let identity = identity_of_marker(written, arguments);
                    let misnamed = written_argument_misnamed(written, arguments);
                    // Where the written form keeps every argument, the
                    // generated C++ names a hidden class by its alias.
                    let hidden = hidden_class_argument(arguments)
                        .filter(|_| written_form_drops_a_parameter(written, cx.facts));
                    *ty = written.clone();
                    resolve(ty, cx);
                    cx.record.borrow_mut().record(ty, identity);
                    if misnamed {
                        *ty = parse_quote! { __bindgen_marker_WrittenArgumentsDiffer<#ty> };
                    }
                    if let Some(hidden) = hidden {
                        *ty = parse_quote! { __bindgen_marker_HiddenClassArgument<#ty, #hidden> };
                    }
                }
                return;
            }
            let holds_a_use = holds_a_use(typ);
            for segment in &mut typ.path.segments {
                if let PathArguments::AngleBracketed(args) = &mut segment.arguments {
                    for arg in &mut args.args {
                        if let GenericArgument::Type(arg) = arg {
                            if holds_a_use {
                                resolve(arg, cx);
                            } else {
                                strip_keeping_differ(arg, cx.record);
                            }
                        }
                    }
                }
            }
        }
        Type::Ptr(p) => resolve(&mut p.elem, cx),
        Type::Reference(r) => resolve(&mut r.elem, cx),
        Type::Paren(p) => resolve(&mut p.elem, cx),
        Type::Group(g) => resolve(&mut g.elem, cx),
        Type::FnPtr(f) => {
            for input in &mut f.inputs {
                resolve(&mut input.ty, cx);
            }
            if let syn::ReturnType::Type(_, ret) = &mut f.output {
                resolve(ret, cx);
            }
        }
        _ => strip_keeping_differ(ty, cx.record),
    }
}

/// The marker `written`, `arguments` resolved as an instantiation of a
/// template other than a map's, where [`Cx::any_template`] allows: completed
/// if its written form loses arguments - see
/// [`written_form_drops_a_parameter`] - written as bindgen writes it spelled
/// directly if it is `differ`ently written or holds such an argument, else
/// `None`. Every argument has to be a `__bindgen_marker_CppName`, so a kind
/// of argument the marker does not spell leaves it alone. Where
/// [`Cx::any_template`] does not allow, only one holding an argument written
/// as a bare template is completed: see [`argument_written_bare`].
fn complete_any(written: &Type, arguments: &Type, differ: bool, cx: Cx) -> Option<Type> {
    if !cx.any_template && !argument_written_bare(written, cx.facts) {
        return None;
    }
    let Type::Path(written_path) = written else {
        return None;
    };
    let template = template_in_bindgen_mod(written_path)?;
    let known = known_types();
    if known.is_known_type(&template)
        || TypeDatabase::is_identity_template(&template)
        || is_template_of_a_known_type(&template)
        || (cx.facts.directed)(&template)
    {
        return None;
    }
    let Type::Tuple(tuple) = arguments else {
        return None;
    };
    let rendered: Vec<&Type> = tuple
        .elems
        .iter()
        .map(|element| cpp_name_parts(element).map(|(ty, _)| ty))
        .collect::<Option<_>>()?;
    if rendered.is_empty() {
        return None;
    }
    if written_form_drops_a_parameter(written, cx.facts) {
        return Some(complete(written, arguments));
    }
    if differ {
        return written_directly(written_path, &rendered);
    }
    // The arguments as written hold an instantiation through such an alias.
    if mentions(written, DIFFER) {
        return written_directly(written_path, &rendered);
    }
    None
}

const DIFFER: &str = "__bindgen_marker_WrittenArgumentsDiffer";

/// `written`'s template applied to `rendered`, its canonical arguments, each
/// as bindgen writes it spelled directly: what bindgen writes for the
/// specialization spelled directly, given that no template involved drops a
/// parameter. `None` for an argument bindgen's spelling loses a qualifier of.
fn written_directly(written: &TypePath, rendered: &[&Type]) -> Option<Type> {
    let args: Punctuated<GenericArgument, syn::token::Comma> = rendered
        .iter()
        .map(|ty| {
            let mut ty = (*ty).clone();
            let mut rewrite = WriteDirectly(true);
            rewrite.visit_type_mut(&mut ty);
            (rewrite.0 && !mentions(&ty, CONST)).then_some(GenericArgument::Type(ty))
        })
        .collect::<Option<_>>()?;
    let mut rewritten = written.clone();
    rewritten.path.segments.last_mut()?.arguments =
        PathArguments::AngleBracketed(AngleBracketedGenericArguments {
            colon2_token: None,
            lt_token: syn::token::Lt::default(),
            args,
            gt_token: syn::token::Gt::default(),
        });
    Some(Type::Path(rewritten))
}

/// Writes every marker as bindgen writes its specialization spelled
/// directly: by [`written_directly`], or as its `Written` for a type autocxx
/// knows. `.0` is cleared if one cannot be.
struct WriteDirectly(bool);

impl VisitMut for WriteDirectly {
    fn visit_type_mut(&mut self, ty: &mut Type) {
        if let Type::Path(typ) = ty {
            if let Some(Type::Path(inner)) = unwrap_written_arguments_differ(typ) {
                match marker_parts(inner) {
                    Some((Type::Path(written), Type::Tuple(tuple))) => {
                        let rendered: Option<Vec<&Type>> = tuple
                            .elems
                            .iter()
                            .map(|element| cpp_name_parts(element).map(|(ty, _)| ty))
                            .collect();
                        match rendered.and_then(|rendered| written_directly(written, &rendered)) {
                            Some(directly) => *ty = directly,
                            None => self.0 = false,
                        }
                    }
                    _ => self.0 = false,
                }
                return;
            }
            if let Some((Type::Path(written), Type::Tuple(tuple))) = marker_parts(typ) {
                // bindgen writes a type it knows in full; any other marker's
                // `Written` may be its bare template, the arguments being in
                // the marker alone.
                if template_in_bindgen_mod(written)
                    .is_some_and(|template| known_types().is_known_type(&template))
                {
                    *ty = Type::Path(written.clone());
                    self.visit_type_mut(ty);
                    return;
                }
                let rendered: Option<Vec<&Type>> = tuple
                    .elems
                    .iter()
                    .map(|element| cpp_name_parts(element).map(|(ty, _)| ty))
                    .collect();
                match rendered.and_then(|rendered| written_directly(written, &rendered)) {
                    Some(directly) => *ty = directly,
                    None => self.0 = false,
                }
                return;
            }
        }
        visit_mut::visit_type_mut(self, ty);
    }
}

/// Whether `template` is one of the standard library templates whose
/// specializations autocxx knows by another name, `std::basic_string` and
/// `std::basic_string_view`, in `std` or a namespace a standard library nests
/// within it. A specialization of one spelled through its template keeps the
/// route that spelling always had rather than becoming a second Rust type for
/// the same C++ type.
fn is_template_of_a_known_type(template: &QualifiedName) -> bool {
    matches!(
        StdKind::within_std(template),
        Some(StdKind::BasicString | StdKind::BasicStringView)
    )
}

/// `std::string` or `std::string_view`, where the marker `written`,
/// `arguments` is `std::basic_string<char>` with the default traits and
/// allocator or `std::basic_string_view<char>` with the default traits: the
/// type each names however a header spells it.
fn standard_string(written: &Type, arguments: &Type) -> Option<Type> {
    let Type::Path(written) = written else {
        return None;
    };
    let template = StdKind::of(&template_in_bindgen_mod(written)?)?;
    let spelling = format!(
        "{}<{}>",
        template.cpp_name(),
        argument_spellings(arguments)?.join(", ")
    );
    match StdKind::of_spelling(&spelling)? {
        StdKind::String => Some(syn::parse_quote! { root::std::string }),
        StdKind::StringView => Some(syn::parse_quote! { root::std::string_view }),
        _ => None,
    }
}

/// The template a marker's `Written` instantiates, if it is in the bindgen
/// mod.
fn template_in_bindgen_mod(written: &TypePath) -> Option<QualifiedName> {
    (written.qself.is_none()
        && written
            .path
            .segments
            .first()
            .is_some_and(|segment| segment.ident == "root"))
    .then(|| QualifiedName::from_type_path(written))
}

/// Whether `written`, as bindgen wrote an instantiation, names at any depth a
/// template which drops a parameter, other than a type autocxx knows or its
/// template: the
/// arguments that template had are lost. A marker within it is read as its
/// own `Written`.
fn written_form_drops_a_parameter(written: &Type, facts: &TemplateFacts) -> bool {
    struct Find<'a> {
        facts: &'a TemplateFacts<'a>,
        found: bool,
    }
    impl VisitMut for Find<'_> {
        fn visit_type_path_mut(&mut self, typ: &mut TypePath) {
            if let Some((written, _)) = marker_parts(typ) {
                self.visit_type_mut(&mut written.clone());
                return;
            }
            if let Some(template) = template_in_bindgen_mod(typ) {
                if is_template_of_a_known_type(&template) {
                    return;
                }
                if !known_types().is_known_type(&template)
                    && (self.facts.drops_parameter)(&template)
                {
                    self.found = true;
                }
            }
            visit_mut::visit_type_path_mut(self, typ);
        }
    }
    let mut find = Find {
        facts,
        found: false,
    };
    find.visit_type_mut(&mut written.clone());
    find.found
}

/// Whether an argument of the instantiation `written`, at any depth, is a
/// template which drops every parameter, written bare: C++ is spelled from
/// the written form, and a bare template names no type. Types autocxx knows,
/// their templates and identity templates are left to their own routes. A
/// marker within it is read as its own `Written`.
fn argument_written_bare(written: &Type, facts: &TemplateFacts) -> bool {
    struct Find<'a> {
        facts: &'a TemplateFacts<'a>,
        found: bool,
    }
    impl VisitMut for Find<'_> {
        fn visit_type_path_mut(&mut self, typ: &mut TypePath) {
            if let Some((written, _)) = marker_parts(typ) {
                self.visit_type_mut(&mut written.clone());
                return;
            }
            if let Some(template) = template_in_bindgen_mod(typ) {
                if typ.path.segments.iter().all(|s| s.arguments.is_empty())
                    && !is_template_of_a_known_type(&template)
                    && !known_types().is_known_type(&template)
                    && !TypeDatabase::is_identity_template(&template)
                    && (self.facts.drops_parameter)(&template)
                {
                    self.found = true;
                }
            }
            visit_mut::visit_type_path_mut(self, typ);
        }
    }
    let Type::Path(written) = written else {
        return false;
    };
    let mut find = Find {
        facts,
        found: false,
    };
    for segment in &written.path.segments {
        if let PathArguments::AngleBracketed(args) = &segment.arguments {
            for arg in &args.args {
                if let GenericArgument::Type(arg) = arg {
                    find.visit_type_mut(&mut arg.clone());
                }
            }
        }
    }
    find.found
}

/// Whether an argument of the instantiation `written` is a specialization of
/// another template than its canonical argument in `arguments` is: bindgen
/// writes a member type of a class template reached through a dependent name,
/// `typename Box<T>::iterator`, as `Box<T>` itself.
fn written_argument_misnamed(written: &Type, arguments: &Type) -> bool {
    let (Type::Path(written), Type::Tuple(canonical)) = (written, arguments) else {
        return false;
    };
    let Some(PathArguments::AngleBracketed(args)) = written
        .path
        .segments
        .last()
        .map(|segment| &segment.arguments)
    else {
        return false;
    };
    let written_args = args.args.iter().filter_map(|arg| match arg {
        GenericArgument::Type(ty) => Some(ty),
        _ => None,
    });
    written_args
        .zip(canonical.elems.iter())
        .any(|(written_arg, canonical_arg)| {
            let canonical_arg = cpp_name_parts(canonical_arg).map(|(ty, _)| ty);
            match (
                specialized_template(written_arg),
                canonical_arg.and_then(specialized_template),
            ) {
                (Some(written), Some(canonical)) => written != canonical,
                _ => false,
            }
        })
}

/// The template `ty` specializes, if it is a marker.
fn specialized_template(ty: &Type) -> Option<QualifiedName> {
    let Type::Path(typ) = ty else {
        return None;
    };
    match marker_parts(typ)? {
        (Type::Path(written), _) => Some(QualifiedName::from_type_path(written)),
        _ => None,
    }
}

/// Whether a path segment in `ty` is called `marker`.
fn mentions(ty: &Type, marker: &str) -> bool {
    struct Find<'a>(&'a str, bool);
    impl VisitMut for Find<'_> {
        fn visit_path_segment_mut(&mut self, segment: &mut syn::PathSegment) {
            if segment.ident == self.0 {
                self.1 = true;
            }
            visit_mut::visit_path_segment_mut(self, segment);
        }
    }
    let mut find = Find(marker, false);
    find.visit_type_mut(&mut ty.clone());
    find.1
}

/// Whether the arguments of `typ` are uses of their own: those of anything
/// outside the bindgen mod - another marker bindgen wraps a type in, or the
/// `Option` round a function pointer - and those of a type the type database
/// knows, by its Rust or its C++ name, whose [`StdKind::policy`] says so.
/// Another class template's arguments are named by writing them out as
/// bindgen wrote them.
fn holds_a_use(typ: &TypePath) -> bool {
    let in_the_bindgen_mod = typ
        .path
        .segments
        .first()
        .is_some_and(|segment| segment.ident == "root");
    !in_the_bindgen_mod || {
        let name = QualifiedName::from_type_path(typ);
        known_types().is_known_type(&name)
            && StdKind::of_cpp_name(&name).is_some_and(|kind| kind.policy().arguments_are_uses)
    }
}

/// Whether the marker `written`, `arguments` instantiates a template
/// autocxx names by all of its arguments, with every argument [`allowed`].
fn completable(written: &Type, arguments: &Type, names: ReportedCppName) -> bool {
    let Type::Path(written) = written else {
        return false;
    };
    if written
        .path
        .segments
        .first()
        .is_none_or(|segment| segment.ident != "root")
    {
        return false;
    }
    let Some(container) = map_container(written) else {
        return false;
    };
    allowed_map_arguments(arguments, container, Maps::Completed, names)
}

/// The map template `written` names, if it is one, with no arguments.
fn map_container(written: &TypePath) -> Option<MapContainer> {
    let template = QualifiedName::from_type_path(written);
    if written.qself.is_some()
        || written
            .path
            .segments
            .iter()
            .any(|s| !s.arguments.is_empty())
        || !TypeDatabase::is_identity_template(&template)
    {
        return None;
    }
    MapContainer::of(&template)
}

/// Which maps' specializations an argument may be.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Maps {
    /// None: a key, a comparator, hasher or key equality, or outside a
    /// map's mapped type and allocator.
    None,
    /// One whose arguments are allowed in turn.
    Completed,
}

/// Whether an argument may be a specialization of a class template other
/// than [`std_template_arguments`]' standard ones.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Templates {
    /// No: a key, a mapped type, or within either.
    None,
    /// One declared in a namespace, whose arguments are allowed in turn: a
    /// map's comparator, hasher, key equality or allocator, or within one.
    User,
}

/// Whether every element of a `container` specialization's tuple
/// `arguments` is [`allowed`], a map's specialization `maps` allows only in
/// the mapped type and the allocator.
fn allowed_map_arguments(
    arguments: &Type,
    container: MapContainer,
    maps: Maps,
    names: ReportedCppName,
) -> bool {
    let Type::Tuple(tuple) = arguments else {
        return false;
    };
    let count = tuple.elems.len();
    let expected = match container {
        MapContainer::Ordered => 4,
        MapContainer::Unordered => 5,
    };
    let unordered = container == MapContainer::Unordered;
    count == expected
        && tuple.elems.iter().enumerate().all(|(index, argument)| {
            let maps = if index == 1 || index == count - 1 {
                maps
            } else {
                Maps::None
            };
            // Past the key and the mapped type.
            let templates = if index >= 2 {
                Templates::User
            } else {
                Templates::None
            };
            allowed(argument, None, unordered, maps, templates, names)
        })
}

/// The number of arguments a specialization of `template` has, where it is
/// one of the standard library class templates an argument may instantiate.
/// `std::hash` and `std::equal_to`, a `std::unordered_map`'s default hasher
/// and key equality, only within one's arguments, where `unordered`.
const fn std_template_arguments(template: StdKind, unordered: bool) -> Option<usize> {
    match template {
        StdKind::BasicString => Some(3),
        StdKind::CharTraits
        | StdKind::Allocator
        | StdKind::Functor(
            StdFunctor::Less
            | StdFunctor::Greater
            | StdFunctor::LessEqual
            | StdFunctor::GreaterEqual,
        ) => Some(1),
        StdKind::Container(StdContainer::Pair) | StdKind::Vector => Some(2),
        StdKind::Functor(StdFunctor::Hash | StdFunctor::EqualTo) if unordered => Some(1),
        _ => None,
    }
}

/// The builtins an argument may be, by bindgen's rendering and C++ spelling.
const BUILTINS: &[(&str, &str)] = &[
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
];

/// Names autocxx gives meaning of its own, which a class sharing one would
/// be confused with.
const RESERVED_NAMES: &[&str] = &[
    "Pin",
    "String",
    "Box",
    "Vec",
    "Option",
    "Result",
    "UniquePtr",
    "SharedPtr",
    "WeakPtr",
    "CxxString",
    "CxxVector",
];

/// Whether every element of the marker's tuple `arguments` is [`allowed`],
/// as arguments of the standard library template `within`, if any, within
/// a `std::unordered_map`'s arguments if `unordered`.
fn allowed_arguments(
    arguments: &Type,
    within: Option<&str>,
    unordered: bool,
    maps: Maps,
    templates: Templates,
    names: ReportedCppName,
) -> bool {
    let Type::Tuple(arguments) = arguments else {
        return false;
    };
    !arguments.elems.is_empty()
        && arguments
            .elems
            .iter()
            .all(|argument| allowed(argument, within, unordered, maps, templates, names))
}

/// Whether the tuple element `argument`, `__bindgen_marker_CppName<T,
/// "spelling">`, names a type autocxx binds a map over, and `spelling`
/// is what the C++ name of that type is.
///
/// `T` is bindgen's flattened path, and the spelling built from clang's
/// declarations. They have to agree: a builtin listed in [`BUILTINS`]; a
/// class or enum whose path is its C++ name, or for a member class the
/// path's namespaces and the name bindgen reported for it - so `Outer_Inner`
/// declared as such and `Outer::Inner` are each matched only by their own
/// spelling - which is not a template's specialization and does not share a
/// name in [`RESERVED_NAMES`] or with a type autocxx knows; one of
/// the standard specializations [`std_template_arguments`] counts, with
/// arguments allowed in turn; `void`
/// as `std::less`'s argument, or as `std::equal_to`'s if `unordered`; or a
/// pointer to any but `void` and pointers, with `const` at either level; a
/// map's specialization where `maps` allows one; a specialization of a class
/// template declared in a namespace, with arguments allowed in turn, where
/// `templates` allows one. bindgen marks only classes and enums it
/// found complete, declared in a named or global namespace, directly or as
/// public members of classes which are not templates, and not hidden.
fn allowed(
    argument: &Type,
    within: Option<&str>,
    unordered: bool,
    maps: Maps,
    templates: Templates,
    names: ReportedCppName,
) -> bool {
    let Type::Path(argument) = argument else {
        return false;
    };
    let Some(args) = marker_arguments(argument, CPP_NAME) else {
        return false;
    };
    let mut args = args.iter();
    let (Some(GenericArgument::Type(ty)), Some(GenericArgument::Const(spelling)), None) =
        (args.next(), args.next(), args.next())
    else {
        return false;
    };
    let Expr::Lit(ExprLit {
        lit: Lit::Str(spelling),
        ..
    }) = spelling
    else {
        return false;
    };
    expected_spelling(ty, within, unordered, maps, templates, names)
        .is_some_and(|expected| expected == spelling.value())
}

/// How the first class or enum among `arguments`, at any depth, is spelled
/// where bindgen names it with an elaborated type specifier, `struct A`:
/// a declaration of its scope hides its plain name.
fn hidden_class_argument(arguments: &Type) -> Option<String> {
    struct Find(Option<String>);
    impl VisitMut for Find {
        fn visit_lit_str_mut(&mut self, spelling: &mut syn::LitStr) {
            if self.0.is_none() {
                self.0 = elaborated_name(&spelling.value());
            }
        }
    }
    let mut find = Find(None);
    find.visit_type_mut(&mut arguments.clone());
    find.0
}

/// The first class or enum `spelling` names with an elaborated type
/// specifier, with its keyword.
fn elaborated_name(spelling: &str) -> Option<String> {
    let starts_a_type = |before: &str| {
        before.is_empty() || before.ends_with('<') || before.ends_with(' ') || before.ends_with(',')
    };
    ["struct ", "class ", "union ", "enum "]
        .iter()
        .flat_map(|keyword| {
            spelling
                .match_indices(keyword)
                .filter(|(start, _)| starts_a_type(&spelling[..*start]))
                .map(|(start, keyword)| (start, keyword.len()))
        })
        .min()
        .map(|(start, keyword)| {
            let name_start = start + keyword;
            let name_len = spelling[name_start..]
                .find(['<', '>', ',', '*', '&', ' '])
                .unwrap_or(spelling.len() - name_start);
            spelling[start..name_start + name_len].to_string()
        })
}

/// The container and arguments, if `ty` is a map's specialization marker.
fn nested_map(ty: &Type) -> Option<(MapContainer, &Type)> {
    let Type::Path(typ) = ty else {
        return None;
    };
    let (Type::Path(written), arguments) = marker_parts(typ)? else {
        return None;
    };
    Some((map_container(written)?, arguments))
}

/// The C++ spelling of `ty`, a tuple element's type, if it is one
/// [`allowed`] lets through.
fn expected_spelling(
    ty: &Type,
    within: Option<&str>,
    unordered: bool,
    maps: Maps,
    templates: Templates,
    names: ReportedCppName,
) -> Option<String> {
    match ty {
        Type::Ptr(TypePtr {
            mutability, elem, ..
        }) => {
            let pointee = match &**elem {
                Type::Ptr(_) => return None,
                pointee => {
                    expected_spelling(pointee, None, unordered, Maps::None, Templates::None, names)?
                }
            };
            if pointee == "void" {
                return None;
            }
            Some(match mutability {
                PointerMutability::Mut(_) => format!("{pointee}*"),
                PointerMutability::Const(_) => format!("const {pointee}*"),
            })
        }
        Type::Path(typ) => {
            if let Some(args) = marker_arguments(typ, CONST) {
                let mut args = args.iter();
                let (Some(GenericArgument::Type(inner)), None) = (args.next(), args.next()) else {
                    return None;
                };
                let inner_spelling = expected_spelling(
                    inner,
                    within,
                    unordered,
                    Maps::None,
                    Templates::None,
                    names,
                )?;
                return Some(match inner {
                    Type::Ptr(_) => format!("{inner_spelling} const"),
                    _ => format!("const {inner_spelling}"),
                });
            }
            if let Some((container, arguments)) = nested_map(ty) {
                if maps == Maps::None
                    || !allowed_map_arguments(arguments, container, Maps::Completed, names)
                {
                    return None;
                }
                return Some(format!(
                    "{}<{}>",
                    container.cpp_name(),
                    argument_spellings(arguments)?.join(", ")
                ));
            }
            if let Some((written, arguments)) = marker_parts(typ) {
                return std_specialization_spelling(written, arguments, unordered, maps, names)
                    .or_else(|| match templates {
                        Templates::User => {
                            user_specialization_spelling(written, arguments, unordered, names)
                        }
                        Templates::None => None,
                    });
            }
            if typ.qself.is_some() {
                return None;
            }
            let segments: Vec<_> = typ.path.segments.iter().collect();
            if segments.iter().any(|s| !s.arguments.is_empty()) {
                return None;
            }
            let idents: Vec<String> = segments.iter().map(|s| s.ident.to_string()).collect();
            match idents.as_slice() {
                [std, os, raw, builtin] if std == "std" && os == "os" && raw == "raw" => {
                    if builtin == "c_void" {
                        let transparent = match within {
                            Some("less" | "greater" | "less_equal" | "greater_equal") => true,
                            Some("equal_to") => unordered,
                            _ => false,
                        };
                        return transparent.then(|| "void".to_string());
                    }
                    builtin_spelling(builtin)
                }
                [builtin] => builtin_spelling(builtin),
                [root, path @ ..] if root == "root" && !path.is_empty() => {
                    let qn = QualifiedName::from_type_path(typ);
                    let name = path.last().expect("not empty");
                    if path.first().is_some_and(|first| first == "std")
                        || RESERVED_NAMES.contains(&name.as_str())
                        || known_types().is_known_type(&qn)
                    {
                        return None;
                    }
                    // A member class keeps its enclosing classes' names,
                    // which bindgen's path runs together into one.
                    Some(match names(&qn).filter(|cpp| cpp.contains("::")) {
                        Some(member) => CppName::in_scopes(
                            ScopeKind::Namespace,
                            &path[..path.len() - 1],
                            &member,
                        )
                        .written(),
                        None => CppName::written_path(path),
                    })
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// `T` and `spelling`, if `argument` is a completed specialization's
/// argument `__bindgen_marker_CppName<T, "spelling">`.
pub fn cpp_name_parts(argument: &Type) -> Option<(&Type, String)> {
    let Type::Path(argument) = argument else {
        return None;
    };
    let mut args = marker_arguments(argument, CPP_NAME)?.iter();
    match (args.next(), args.next(), args.next()) {
        (
            Some(GenericArgument::Type(ty)),
            Some(GenericArgument::Const(Expr::Lit(ExprLit {
                lit: Lit::Str(spelling),
                ..
            }))),
            None,
        ) => {
            let spelling = spelling.value();
            crate::conversion::clang_type_text::observe(&spelling);
            Some((ty, spelling))
        }
        _ => None,
    }
}

/// The type bindgen reports the structure of for a specialization marker's
/// argument, `facts`: see `ParseCallbacks::denote_specialization_argument`.
/// An inline namespace, named or not, is left out, as the marker's spelling
/// leaves it out: C++ finds what one declares through the namespace enclosing
/// it.
///
/// # Errors
///
/// The reason, where a class or enum whose plain name is hidden was declared
/// with no class-key or `enum` libclang reports.
pub fn marker_argument_type(facts: &CppTypeFacts) -> Result<CppType, &'static str> {
    let cv = Cv {
        is_const: facts.is_const,
        is_volatile: facts.is_volatile,
        ..Cv::default()
    };
    let ty = match &facts.kind {
        CppTypeKind::Builtin(builtin) => CppType::builtin(marker_builtin(*builtin)),
        CppTypeKind::Pointer(pointee) => marker_argument_type(pointee)?.pointer(),
        CppTypeKind::Named(named) => CppType::named(marker_named_type(named)?),
    };
    Ok(ty.qualified(cv))
}

fn marker_named_type(named: &CppNamedType) -> Result<NamedType, &'static str> {
    let class_key = if named.is_hidden {
        Some(match named.tag {
            Some(CppTag::Class(ClassKey::Struct)) => "struct",
            Some(CppTag::Class(ClassKey::Class)) => "class",
            Some(CppTag::Class(ClassKey::Union)) => "union",
            Some(CppTag::Enum) => "enum",
            None => return Err("a hidden name declared with no class-key"),
        })
    } else {
        None
    };
    let args = named
        .template_arguments
        .as_deref()
        .map(|args| {
            args.iter()
                .map(|arg| marker_argument_type(arg).map(TemplateArg::Type))
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?;
    Ok(NamedType {
        member_of: None,
        name: marker_name(named),
        args,
        class_key,
    })
}

/// The name of `named` in the scopes it is declared in.
fn marker_name(named: &CppNamedType) -> CppName {
    let scopes = named
        .scopes
        .iter()
        .filter(|scope| !scope.is_inline)
        .map(|scope| match scope.kind {
            CppScopeKind::Namespace => (ScopeKind::Namespace, scope.name.as_str()),
            CppScopeKind::AnonymousNamespace => {
                (ScopeKind::AnonymousNamespace, ANONYMOUS_NAMESPACE)
            }
            CppScopeKind::Class(_) => (ScopeKind::Class, scope.name.as_str()),
        });
    CppName::in_scopes_of(scopes, &named.name)
}

const fn marker_builtin(builtin: CppBuiltin) -> Builtin {
    match builtin {
        CppBuiltin::Void => Builtin::Void,
        CppBuiltin::Bool => Builtin::Bool,
        CppBuiltin::Char => Builtin::Char,
        CppBuiltin::SignedChar => Builtin::SignedChar,
        CppBuiltin::UnsignedChar => Builtin::UnsignedChar,
        CppBuiltin::WChar => Builtin::WChar,
        CppBuiltin::Char16 => Builtin::Char16,
        CppBuiltin::Char32 => Builtin::Char32,
        CppBuiltin::Short => Builtin::Short,
        CppBuiltin::UnsignedShort => Builtin::UnsignedShort,
        CppBuiltin::Int => Builtin::Int,
        CppBuiltin::UnsignedInt => Builtin::UnsignedInt,
        CppBuiltin::Long => Builtin::Long,
        CppBuiltin::UnsignedLong => Builtin::UnsignedLong,
        CppBuiltin::LongLong => Builtin::LongLong,
        CppBuiltin::UnsignedLongLong => Builtin::UnsignedLongLong,
        CppBuiltin::Int128 => Builtin::Int128,
        CppBuiltin::UnsignedInt128 => Builtin::UnsignedInt128,
        CppBuiltin::Float => Builtin::Float,
        CppBuiltin::Double => Builtin::Double,
        CppBuiltin::LongDouble => Builtin::LongDouble,
        CppBuiltin::Float16 => Builtin::Float16,
        CppBuiltin::Float128 => Builtin::Float128,
        CppBuiltin::Half => Builtin::Half,
        CppBuiltin::BFloat16 => Builtin::BFloat16,
    }
}

fn builtin_spelling(rendered: &str) -> Option<String> {
    BUILTINS
        .iter()
        .find(|(rs, _)| *rs == rendered)
        .map(|(_, cpp)| cpp.to_string())
}

/// The spelling of the nested marker `written`, `arguments`, if it is one of
/// the standard specializations [`std_template_arguments`] counts, with
/// allowed arguments. A map's specialization is
/// allowed as `maps` says in a `std::pair`, `std::vector` or `std::allocator`.
fn std_specialization_spelling(
    written: &Type,
    arguments: &Type,
    unordered: bool,
    maps: Maps,
    names: ReportedCppName,
) -> Option<String> {
    let Type::Path(written) = written else {
        return None;
    };
    let idents: Vec<String> = written
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect();
    if written.qself.is_some()
        || idents.len() < 3
        || idents[0] != "root"
        || idents[1] != "std"
        || written
            .path
            .segments
            .iter()
            .any(|s| !s.arguments.is_empty())
    {
        return None;
    }
    let name = idents.last()?;
    let template = StdKind::of_item(name)?;
    let count = std_template_arguments(template, unordered)?;
    let Type::Tuple(tuple) = arguments else {
        return None;
    };
    let maps = match template {
        StdKind::Container(StdContainer::Pair) | StdKind::Vector | StdKind::Allocator => maps,
        _ => Maps::None,
    };
    if tuple.elems.len() != count
        || !allowed_arguments(
            arguments,
            Some(name),
            unordered,
            maps,
            Templates::None,
            names,
        )
    {
        return None;
    }
    Some(format!(
        "std::{name}<{}>",
        argument_spellings(arguments)?.join(", ")
    ))
}

/// The spelling of the nested marker `written`, `arguments`, if it is a
/// specialization of a class template declared directly in a named or the
/// global namespace outside `std`, with arguments [`allowed`] in turn: the
/// template's path, which a member template's flattened name does not match,
/// and its arguments. `unordered` as for [`allowed`].
fn user_specialization_spelling(
    written: &Type,
    arguments: &Type,
    unordered: bool,
    names: ReportedCppName,
) -> Option<String> {
    let Type::Path(written) = written else {
        return None;
    };
    let segments: Vec<_> = written.path.segments.iter().collect();
    let (last, enclosing) = segments.split_last()?;
    if written.qself.is_some()
        || enclosing.first().is_none_or(|first| first.ident != "root")
        || enclosing.iter().any(|s| !s.arguments.is_empty())
    {
        return None;
    }
    let path: Vec<String> = segments[1..].iter().map(|s| s.ident.to_string()).collect();
    let template = QualifiedName::from_type_path(written);
    if path.first().is_none_or(|first| first == "std")
        || RESERVED_NAMES.contains(&last.ident.to_string().as_str())
        || known_types().is_known_type(&template)
        || TypeDatabase::is_identity_template(&template)
        || names(&template).is_some_and(|cpp| cpp.contains("::"))
    {
        return None;
    }
    if !allowed_arguments(
        arguments,
        None,
        unordered,
        Maps::None,
        Templates::User,
        names,
    ) {
        return None;
    }
    Some(format!(
        "{}<{}>",
        CppName::written_path(&path),
        argument_spellings(arguments)?.join(", ")
    ))
}

/// The spelling of each element of the marker's tuple `arguments`.
fn argument_spellings(arguments: &Type) -> Option<Vec<String>> {
    let Type::Tuple(tuple) = arguments else {
        return None;
    };
    tuple
        .elems
        .iter()
        .map(|element| cpp_name_parts(element).map(|(_, spelling)| spelling))
        .collect()
}

/// `written`'s template applied to every one of `arguments`, each a
/// `__bindgen_marker_CppName` its C++ is spelled from, and every marker
/// within them completed in turn.
fn complete(written: &Type, arguments: &Type) -> Type {
    let (Type::Path(written), Type::Tuple(arguments)) = (written, arguments) else {
        return written.clone();
    };
    let mut completed = written.clone();
    let args: Punctuated<GenericArgument, syn::token::Comma> = arguments
        .elems
        .iter()
        .map(|arg| {
            let mut arg = arg.clone();
            CompleteAll.visit_type_mut(&mut arg);
            GenericArgument::Type(arg)
        })
        .collect();
    if let Some(last) = completed.path.segments.last_mut() {
        last.arguments = PathArguments::AngleBracketed(AngleBracketedGenericArguments {
            colon2_token: None,
            lt_token: syn::token::Lt::default(),
            args,
            gt_token: syn::token::Gt::default(),
        });
    }
    Type::Path(completed)
}

/// Completes every marker.
struct CompleteAll;

impl VisitMut for CompleteAll {
    fn visit_type_mut(&mut self, ty: &mut Type) {
        if let Type::Path(typ) = ty {
            if let Some((written, arguments)) = marker_parts(typ) {
                *ty = complete(written, arguments);
                return;
            }
        }
        visit_mut::visit_type_mut(self, ty);
    }
}

#[cfg(test)]
mod tests {
    use super::{items_for_analysis, strip_specialization_markers, ReportedCppName, TemplateFacts};
    use crate::types::QualifiedName;
    use quote::ToTokens;
    use syn::{parse_quote, Item, ItemMod};

    fn analysed(item: Item) -> String {
        analysed_with(item, &|_| None)
    }

    /// With `names` as what bindgen reported each class's C++ name to be.
    fn analysed_with(item: Item, names: &dyn Fn(&QualifiedName) -> Option<String>) -> String {
        analysed_with_facts(item, &facts(names))
    }

    fn analysed_with_facts(item: Item, facts: &TemplateFacts) -> String {
        items_for_analysis(&[item], facts).0[0]
            .to_token_stream()
            .to_string()
    }

    /// A `std::map<int, V>` with `value` as the tuple's second element.
    fn map(value: &syn::Type) -> syn::Type {
        let spelling = spelling_of(value);
        let pair = format!("std::pair<const int, {spelling}>");
        let allocator = format!("std::allocator<{pair}>");
        parse_quote! {
            __bindgen_marker_Specialization<root::std::map, (
                __bindgen_marker_CppName<::std::os::raw::c_int, "int">,
                #value,
                __bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::less,
                    (__bindgen_marker_CppName<::std::os::raw::c_int, "int">,)>, "std::less<int>">,
                __bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::allocator,
                    (__bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::pair, (
                        __bindgen_marker_CppName<__bindgen_marker_Const<::std::os::raw::c_int>, "const int">,
                        #value,
                    )>, #pair>,)>, #allocator>,
            )>
        }
    }

    /// The spelling in the tuple element `element`.
    fn spelling_of(element: &syn::Type) -> String {
        let text = element.to_token_stream().to_string();
        let start = text.rfind(", \"").expect("a spelling") + 3;
        text[start..text.len() - 3].to_string()
    }

    /// `f` taking `ty`.
    fn taker(ty: &syn::Type) -> Item {
        parse_quote! {
            extern "C" {
                pub fn f(m: #ty);
            }
        }
    }

    fn map_taker(value: &syn::Type) -> Item {
        let map = map(value);
        taker(&parse_quote! { *const #map })
    }

    const INT: &str = "__bindgen_marker_CppName<::std::os::raw::c_int, \"int\">";

    fn completed(value: &str) -> bool {
        let text = analysed(map_taker(&syn::parse_str(value).unwrap()));
        assert!(!text.contains("__bindgen_marker_Specialization"), "{text}");
        text.contains("root :: std :: map <")
    }

    #[test]
    fn elaborated_arguments_are_found_at_any_depth() {
        assert_eq!(
            super::elaborated_name("std::pair<const int, struct o3::D>"),
            Some("struct o3::D".to_string())
        );
        assert_eq!(super::elaborated_name("enum E"), Some("enum E".to_string()));
        assert_eq!(
            super::elaborated_name("std::vector<structure::S, class C<int>>"),
            Some("class C".to_string())
        );
        assert_eq!(super::elaborated_name("o3::D"), None);
    }

    #[test]
    fn verbatim_mod_has_no_marker() {
        let mut module: ItemMod = parse_quote! {
            mod bindgen {
                pub struct S { pub m: __bindgen_marker_Specialization<root::M, (__bindgen_marker_CppName<c_int, "int">,)> }
                extern "C" {
                    pub fn f(w: *const __bindgen_marker_Specialization<
                        root::W<c_int, __bindgen_marker_Specialization<root::E, (__bindgen_marker_CppName<c_int, "int">,)>>,
                        (__bindgen_marker_CppName<c_int, "int">,)>);
                }
            }
        };
        strip_specialization_markers(&mut module);
        let text = module.to_token_stream().to_string();
        assert!(!text.contains("__bindgen_marker"), "{text}");
        assert!(text.contains("root :: W < c_int , root :: E >"), "{text}");
    }

    #[test]
    fn map_of_allowed_arguments_is_completed() {
        assert!(completed(INT));
        assert!(completed(
            "__bindgen_marker_CppName<root::ns::Value, \"ns::Value\">"
        ));
        assert!(completed(
            "__bindgen_marker_CppName<*const root::Value, \"const Value*\">"
        ));
        assert!(completed(
            "__bindgen_marker_CppName<__bindgen_marker_Const<*mut root::Value>, \"Value* const\">"
        ));
    }

    #[test]
    fn map_of_arguments_outside_the_list_is_written_back() {
        // A nested class bindgen did not report as one.
        assert!(!completed(
            "__bindgen_marker_CppName<root::Outer_Inner, \"Outer::Inner\">"
        ));
        // A user template's specialization.
        assert!(!completed(
            "__bindgen_marker_CppName<root::W<::std::os::raw::c_int>, \"W<int>\">"
        ));
        assert!(!completed(
            "__bindgen_marker_CppName<__bindgen_marker_Specialization<root::W, (__bindgen_marker_CppName<::std::os::raw::c_int, \"int\">,)>, \"W<int>\">"
        ));
        // A name autocxx gives a meaning of its own.
        assert!(!completed("__bindgen_marker_CppName<root::Pin, \"Pin\">"));
        // A pointer to a pointer, and to void.
        assert!(!completed(
            "__bindgen_marker_CppName<*mut *mut ::std::os::raw::c_int, \"int**\">"
        ));
        assert!(!completed(
            "__bindgen_marker_CppName<*mut ::std::os::raw::c_void, \"void*\">"
        ));
        // A builtin which is not listed.
        assert!(!completed("__bindgen_marker_CppName<u128, \"__int128\">"));
    }

    /// bindgen's report of `Outer_Inner` and `ns::Outer_Inner_Deep`: member
    /// classes `Outer::Inner` and `ns::Outer::Inner::Deep`.
    fn member_names(name: &QualifiedName) -> Option<String> {
        match name.to_cpp_name().as_str() {
            "Outer_Inner" => Some("Outer::Inner".to_string()),
            "ns::Outer_Inner_Deep" => Some("Outer::Inner::Deep".to_string()),
            _ => None,
        }
    }

    fn completed_with_member_names(value: &str) -> bool {
        let text = analysed_with(map_taker(&syn::parse_str(value).unwrap()), &member_names);
        assert!(!text.contains("__bindgen_marker_Specialization"), "{text}");
        text.contains("root :: std :: map <")
    }

    #[test]
    fn map_of_member_classes_is_completed_by_their_reported_names() {
        assert!(completed_with_member_names(
            "__bindgen_marker_CppName<root::Outer_Inner, \"Outer::Inner\">"
        ));
        assert!(completed_with_member_names(
            "__bindgen_marker_CppName<root::ns::Outer_Inner_Deep, \"ns::Outer::Inner::Deep\">"
        ));
        assert!(completed_with_member_names(
            "__bindgen_marker_CppName<*const root::Outer_Inner, \"const Outer::Inner*\">"
        ));
    }

    /// A spelling which is not the reported name of the class at that path
    /// names another class: one declared under the flattened name, or a
    /// member of other enclosing classes.
    #[test]
    fn map_of_classes_spelled_otherwise_than_reported_is_written_back() {
        for value in [
            "__bindgen_marker_CppName<root::Outer_Inner, \"Outer_Inner\">",
            "__bindgen_marker_CppName<root::ns::Outer_Inner_Deep, \"ns::Outer_Inner_Deep\">",
            "__bindgen_marker_CppName<root::ns::Outer_Inner_Deep, \"ns::Outer_Inner::Deep\">",
            "__bindgen_marker_CppName<root::ns::Outer_Inner_Deep, \"Outer::Inner::Deep\">",
            "__bindgen_marker_CppName<root::Outer_Other, \"Outer::Other\">",
        ] {
            assert!(!completed_with_member_names(value), "{value}");
        }
    }

    #[test]
    fn map_as_another_templates_argument_is_written_back() {
        let map = map(&syn::parse_str(INT).unwrap());
        let text = analysed(taker(&parse_quote! { *const root::W<#map> }));
        assert!(text.contains("root :: W < root :: std :: map >"), "{text}");
        let text = analysed(taker(&parse_quote! { root::std::unique_ptr<#map> }));
        assert!(
            text.contains("root :: std :: unique_ptr < root :: std :: map <"),
            "{text}"
        );
        assert!(!text.contains("__bindgen_marker_Specialization"), "{text}");
    }

    /// A path the type database knows by its Rust name holds a use as the
    /// standard template it stands for does.
    #[test]
    fn map_inside_a_cxx_type_by_its_rust_name_is_completed() {
        let map = map(&syn::parse_str(INT).expect("an int marker parses"));
        for holder in ["UniquePtr", "SharedPtr", "WeakPtr", "CxxVector"] {
            let holder = syn::Ident::new(holder, proc_macro2::Span::call_site());
            let text = analysed(taker(&parse_quote! { root::cxx::#holder<#map> }));
            assert!(
                text.contains(&format!("root :: cxx :: {holder} < root :: std :: map <")),
                "{text}"
            );
            assert!(!text.contains("__bindgen_marker_Specialization"), "{text}");
        }
    }

    /// Every name the type database knows holds a use exactly where its
    /// entry is one of cxx's generic containers.
    #[test]
    fn known_names_hold_a_use_where_cxx_has_a_container() {
        use super::holds_a_use;
        use crate::known_types::{known_types, CxxGenericType};
        for name in known_types().all_names() {
            let mut segments = vec!["root".to_string()];
            segments.extend(name.ns_segment_iter().map(str::to_string));
            segments.push(name.get_final_item().to_string());
            // A C++ name such as `unsigned int` is no path bindgen writes.
            let Ok(path) = syn::parse_str::<syn::TypePath>(&segments.join("::")) else {
                continue;
            };
            let container = matches!(
                known_types().cxx_generic_behavior(name),
                CxxGenericType::CppUniquePtr
                    | CxxGenericType::CppSharedPtr
                    | CxxGenericType::CppVector
            );
            assert_eq!(holds_a_use(&path), container, "{name}");
        }
    }

    /// A path outside the bindgen mod holds a use, whatever it names: no
    /// name is made of it.
    #[test]
    fn paths_outside_the_bindgen_mod_hold_a_use() {
        use super::holds_a_use;
        let paths: [syn::TypePath; 4] = [
            parse_quote! { output },
            parse_quote! { output::X },
            parse_quote! { cxx::UniquePtr },
            parse_quote! { Option },
        ];
        for path in &paths {
            assert!(holds_a_use(path), "{}", path.to_token_stream());
        }
    }

    /// A standard template under a namespace the type database does not
    /// know is written out like any other class template.
    #[test]
    fn map_inside_an_unknown_std_namespace_is_written_back() {
        let map = map(&syn::parse_str(INT).expect("an int marker parses"));
        let text = analysed(taker(&parse_quote! { root::std::__1::unique_ptr<#map> }));
        assert!(
            text.contains("root :: std :: __1 :: unique_ptr < root :: std :: map >"),
            "{text}"
        );
    }

    /// `map(value)` as a tuple element, spelled as its arguments are, or as
    /// `spelling` says.
    fn map_element(value: &syn::Type, spelling: Option<&str>) -> syn::Type {
        let value_spelling = spelling_of(value);
        let own = format!(
            "std::map<int, {value_spelling}, std::less<int>, std::allocator<std::pair<const int, {value_spelling}>>>"
        );
        let spelling = spelling.map_or(own, str::to_string);
        let map = map(value);
        parse_quote! { __bindgen_marker_CppName<#map, #spelling> }
    }

    /// `f` taking a `std::map<int, value>`, as analysed.
    fn map_of(value: &syn::Type) -> String {
        let text = analysed(map_taker(value));
        assert!(!text.contains("__bindgen_marker_Specialization"), "{text}");
        text
    }

    const COMPLETED_INNER: &str =
        "__bindgen_marker_CppName < root :: std :: map < __bindgen_marker_CppName < :: std :: os :: raw :: c_int , \"int\" >";

    #[test]
    fn map_of_maps_is_completed_at_any_depth() {
        let int: syn::Type = syn::parse_str(INT).unwrap();
        let inner = map_element(&int, None);
        let text = map_of(&inner);
        assert!(text.contains("m : * const root :: std :: map < "), "{text}");
        assert!(text.contains(COMPLETED_INNER), "{text}");
        let deep = map_element(&inner, None);
        let text = map_of(&deep);
        assert!(!text.contains("root :: std :: map ,"), "{text}");
    }

    /// An inner map spelled otherwise than its arguments, or over an argument
    /// outside the list, leaves the map holding it written back, as does one
    /// holding such a map in turn.
    #[test]
    fn map_over_a_refused_inner_map_is_written_back() {
        let int: syn::Type = syn::parse_str(INT).unwrap();
        let misspelled = map_element(&int, Some("std::map<int, int>"));
        let off_list = map_element(
            &syn::parse_str("__bindgen_marker_CppName<root::Pin, \"Pin\">").unwrap(),
            None,
        );
        for inner in [&misspelled, &off_list, &map_element(&off_list, None)] {
            let text = analysed(map_taker(inner));
            assert!(text.contains("m : * const root :: std :: map)"), "{text}");
            assert!(!text.contains("__bindgen_marker"), "{text}");
        }
    }

    /// A map as a key, or a comparator's argument, leaves the map holding it
    /// written back.
    #[test]
    fn map_as_a_key_or_comparator_argument_is_written_back() {
        let int: syn::Type = syn::parse_str(INT).unwrap();
        let inner = map_element(&int, None);
        let keyed: syn::Type = parse_quote! {
            __bindgen_marker_Specialization<root::std::map, (
                #inner,
                __bindgen_marker_CppName<::std::os::raw::c_int, "int">,
                __bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::less, (#inner,)>, "std::less<int>">,
                __bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::allocator,
                    (__bindgen_marker_CppName<::std::os::raw::c_int, "int">,)>, "std::allocator<int>">,
            )>
        };
        let compared: syn::Type = parse_quote! {
            __bindgen_marker_Specialization<root::std::map, (
                __bindgen_marker_CppName<::std::os::raw::c_int, "int">,
                __bindgen_marker_CppName<::std::os::raw::c_int, "int">,
                __bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::less, (#inner,)>, "std::less<int>">,
                __bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::allocator,
                    (__bindgen_marker_CppName<::std::os::raw::c_int, "int">,)>, "std::allocator<int>">,
            )>
        };
        for map in [keyed, compared] {
            let text = analysed(taker(&parse_quote! { *const #map }));
            assert!(text.contains("m : * const root :: std :: map)"), "{text}");
        }
    }

    /// A `std::vector` of maps as the mapped type is completed with the maps
    /// it holds.
    #[test]
    fn vector_of_maps_value_is_completed() {
        let int: syn::Type = syn::parse_str(INT).unwrap();
        let inner = map_element(&int, None);
        let inner_spelling = spelling_of(&inner);
        let vector = format!("std::vector<{inner_spelling}, std::allocator<{inner_spelling}>>");
        let allocator = format!("std::allocator<{inner_spelling}>");
        let value: syn::Type = parse_quote! {
            __bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::vector, (
                #inner,
                __bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::allocator, (#inner,)>, #allocator>,
            )>, #vector>
        };
        let text = map_of(&value);
        assert!(text.contains("root :: std :: vector < "), "{text}");
        assert!(text.contains(COMPLETED_INNER), "{text}");
    }

    #[test]
    fn other_templates_are_written_back() {
        let text = analysed(parse_quote! {
            extern "C" {
                pub fn f(w: *const __bindgen_marker_Specialization<
                    root::W<::std::os::raw::c_int>,
                    (__bindgen_marker_CppName<::std::os::raw::c_int, "int">,
                     __bindgen_marker_CppName<root::X, "X">,)>);
            }
        });
        assert!(
            text.contains("w : * const root :: W < :: std :: os :: raw :: c_int >"),
            "{text}"
        );
        assert!(!text.contains("__bindgen_marker"), "{text}");
    }

    /// `E<Y, X>` written `root::E<root::X, root::Y>`, marked as such.
    const FLIPPED: &str = "__bindgen_marker_WrittenArgumentsDiffer<__bindgen_marker_Specialization<
        root::E<root::X, root::Y>,
        (__bindgen_marker_CppName<root::Y, \"Y\">, __bindgen_marker_CppName<root::X, \"X\">,)>>";

    const KEPT: &str =
        "__bindgen_marker_WrittenArgumentsDiffer < root :: E < root :: X , root :: Y > >";

    fn flipped() -> syn::Type {
        syn::parse_str(FLIPPED).unwrap()
    }

    /// The mark is dropped everywhere; a data member is completed as a use
    /// is, so it names `E<Y, X>`.
    #[test]
    fn written_arguments_differ_is_dropped_from_layout() {
        let flipped = flipped();
        let mut module: ItemMod = parse_quote! {
            mod bindgen {
                pub struct S { pub m: #flipped }
                pub type T = #flipped;
                extern "C" {
                    pub fn f(w: *const #flipped);
                    pub static mut v: #flipped;
                }
            }
        };
        strip_specialization_markers(&mut module);
        let text = module.to_token_stream().to_string();
        assert!(!text.contains("__bindgen_marker"), "{text}");
        let text = analysed(parse_quote! {
            pub struct S { pub m: #flipped }
        });
        assert!(text.contains(&format!("pub m : {DIRECT} }}")), "{text}");
        let text = analysed(parse_quote! {
            extern "C" { pub static mut v: #flipped; }
        });
        assert!(!text.contains("__bindgen_marker"), "{text}");
    }

    const DIRECT: &str = "root :: E < root :: Y , root :: X >";

    /// A use of an instantiation written through a reordering alias, whose
    /// templates drop no parameter, is written as `E<Y, X>` spelled directly
    /// is, at any depth; but not in an array, which is never one autocxx
    /// binds, nor in a header's alias.
    #[test]
    fn written_arguments_differ_is_written_directly_in_uses() {
        let flipped = flipped();
        let uses: [syn::Type; 4] = [
            parse_quote! { *const #flipped },
            parse_quote! { *const __bindgen_marker_Specialization<
            root::W<#flipped>,
            (__bindgen_marker_CppName<root::E<root::Y, root::X>, "E<Y, X>">,)> },
            parse_quote! { root::std::unique_ptr<#flipped> },
            parse_quote! { ::std::option::Option<unsafe extern "C" fn(a: *const #flipped)> },
        ];
        for ty in uses {
            let text = analysed(taker(&ty));
            assert!(text.contains(DIRECT), "{text}");
            assert!(!text.contains("__bindgen_marker"), "{text}");
        }
        let text = analysed(taker(&parse_quote! { [#flipped; 2] }));
        assert!(text.contains(KEPT), "{text}");
        let text = analysed(parse_quote! { pub type T = #flipped; });
        assert!(text.contains(KEPT), "{text}");
        let text = analysed_with_facts(
            parse_quote! { pub type T = #flipped; },
            &TemplateFacts {
                generated_alias: &|name| name == "T",
                ..facts(&|_| None)
            },
        );
        assert!(text.contains(DIRECT), "{text}");
    }

    /// `Flip<Cell<int>, char>` is `Pair<char, Cell<int>>`, whose nested
    /// `Cell<int>` bindgen marks with its `Written` as the bare template: its
    /// arguments come from its own canonical ones, at every depth.
    #[test]
    fn written_arguments_differ_over_nested_instantiations_keeps_their_arguments() {
        let cell = |inner: &str, spelling: &str| -> String {
            format!(
                "__bindgen_marker_CppName<__bindgen_marker_Specialization<root::Cell, ({inner},)>, \"{spelling}\">"
            )
        };
        let int = "__bindgen_marker_CppName<::std::os::raw::c_int, \"int\">";
        let char_ = "__bindgen_marker_CppName<::std::os::raw::c_char, \"char\">";
        for (nested, direct) in [
            (
                cell(int, "Cell<int>"),
                "root :: Pair < :: std :: os :: raw :: c_char , root :: Cell < :: std :: os :: raw :: c_int > >",
            ),
            (
                cell(&cell(int, "Cell<int>"), "Cell<Cell<int>>"),
                "root :: Pair < :: std :: os :: raw :: c_char , root :: Cell < root :: Cell < :: std :: os :: raw :: c_int > > >",
            ),
        ] {
            let flipped: syn::Type = syn::parse_str(&format!(
                "__bindgen_marker_WrittenArgumentsDiffer<__bindgen_marker_Specialization<
                    root::Pair<root::Cell, ::std::os::raw::c_char>, ({char_}, {nested},)>>"
            ))
            .unwrap();
            let text = analysed(taker(&parse_quote! { *const #flipped }));
            assert!(text.contains(direct), "{text}");
            assert!(!text.contains("__bindgen_marker"), "{text}");
        }
    }

    /// bindgen writes a `const` argument without its qualifier, so no direct
    /// spelling names the specialization.
    #[test]
    fn written_arguments_differ_over_a_const_argument_is_kept() {
        let flipped: syn::Type = syn::parse_str(
            "__bindgen_marker_WrittenArgumentsDiffer<__bindgen_marker_Specialization<
                root::E<root::X, root::Y>,
                (__bindgen_marker_CppName<__bindgen_marker_Const<root::Y>, \"const Y\">,
                 __bindgen_marker_CppName<root::X, \"X\">,)>>",
        )
        .unwrap();
        let text = analysed(taker(&parse_quote! { *const #flipped }));
        assert!(text.contains(KEPT), "{text}");
    }

    /// No template drops a parameter, no directive names one and no alias
    /// is autocxx's own.
    fn facts(names: ReportedCppName<'_>) -> TemplateFacts<'_> {
        TemplateFacts {
            names,
            drops_parameter: &|_| false,
            directed: &|_| false,
            generated_alias: &|_| false,
        }
    }

    /// A `std::set<Item>`'s marker, as clang's canonical type has it.
    fn set_of_item() -> syn::Type {
        parse_quote! {
            __bindgen_marker_Specialization<root::std::set, (
                __bindgen_marker_CppName<root::Item, "Item">,
                __bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::less,
                    (__bindgen_marker_CppName<root::Item, "Item">,)>, "std::less<Item>">,
                __bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::allocator,
                    (__bindgen_marker_CppName<root::Item, "Item">,)>, "std::allocator<Item>">,
            )>
        }
    }

    fn drops_set(name: &QualifiedName) -> bool {
        name.to_cpp_name() == "std::set"
    }

    const COMPLETED_SET: &str =
        "root :: std :: set < __bindgen_marker_CppName < root :: Item , \"Item\" >";

    /// An instantiation of a template which drops a parameter is completed
    /// in a use and in a data member.
    #[test]
    fn instantiation_of_a_dropping_template_is_completed() {
        let set = set_of_item();
        let dropping = TemplateFacts {
            drops_parameter: &drops_set,
            ..facts(&|_| None)
        };
        let text = analysed_with_facts(taker(&parse_quote! { *const #set }), &dropping);
        assert!(text.contains(COMPLETED_SET), "{text}");
        assert!(!text.contains("__bindgen_marker_Specialization"), "{text}");
        let text = analysed_with_facts(parse_quote! { pub struct S { pub m: #set } }, &dropping);
        assert!(text.contains(&format!("pub m : {COMPLETED_SET}")), "{text}");
        let text = analysed(taker(&parse_quote! { *const #set }));
        assert!(text.contains("m : * const root :: std :: set)"), "{text}");
    }

    /// An instantiation holding one of a template which drops a parameter,
    /// at any depth, is completed with it.
    #[test]
    fn instantiation_holding_a_dropping_one_is_completed() {
        let set = set_of_item();
        let range: syn::Type = parse_quote! {
            __bindgen_marker_Specialization<root::MyRange<root::std::set>, (
                __bindgen_marker_CppName<#set, "std::set<Item, std::less<Item>, std::allocator<Item>>">,
            )>
        };
        let text = analysed_with_facts(
            taker(&parse_quote! { *const #range }),
            &TemplateFacts {
                drops_parameter: &drops_set,
                ..facts(&|_| None)
            },
        );
        assert!(
            text.contains("root :: MyRange < __bindgen_marker_CppName < root :: std :: set <"),
            "{text}"
        );
        assert!(!text.contains("__bindgen_marker_Specialization"), "{text}");
    }

    /// An instantiation whose written form names a type autocxx knows, such
    /// as `std::string_view`, is written back however that type's canonical
    /// arguments went.
    #[test]
    fn known_type_in_the_written_form_is_not_a_lost_argument() {
        let wrapper: syn::Type = parse_quote! {
            __bindgen_marker_Specialization<root::Wrapper<root::std::string_view>, (
                __bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::basic_string_view, (
                    __bindgen_marker_CppName<::std::os::raw::c_char, "char">,
                    __bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::char_traits,
                        (__bindgen_marker_CppName<::std::os::raw::c_char, "char">,)>,
                        "std::char_traits<char>">,
                )>, "std::basic_string_view<char, std::char_traits<char>>">,
            )>
        };
        let text = analysed_with_facts(
            taker(&parse_quote! { *const #wrapper }),
            &TemplateFacts {
                drops_parameter: &|name| name.to_cpp_name() != "Wrapper",
                ..facts(&|_| None)
            },
        );
        assert!(
            text.contains("m : * const root :: Wrapper < root :: std :: string_view >)"),
            "{text}"
        );
    }

    /// `std::basic_string<char>` and `std::basic_string_view<char>` are
    /// `std::string` and `std::string_view`, which autocxx binds its own way:
    /// such a spelling is written back, alone or as an argument, whatever the
    /// standard library's namespace for it.
    #[test]
    fn templates_of_known_types_are_written_back() {
        let string = |path: &str| -> syn::Type {
            syn::parse_str(&format!(
                "__bindgen_marker_Specialization<{path}<::std::os::raw::c_char, root::std::allocator>, (
                    __bindgen_marker_CppName<::std::os::raw::c_char, \"char\">,
                    __bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::char_traits,
                        (__bindgen_marker_CppName<::std::os::raw::c_char, \"char\">,)>, \"std::char_traits<char>\">,
                    __bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::allocator,
                        (__bindgen_marker_CppName<::std::os::raw::c_char, \"char\">,)>, \"std::allocator<char>\">,
                )>"
            ))
            .unwrap()
        };
        let dropping = TemplateFacts {
            drops_parameter: &|_| true,
            ..facts(&|_| None)
        };
        for path in [
            "root::std::basic_string",
            "root::std::__cxx11::basic_string",
        ] {
            let s = string(path);
            let text = analysed_with_facts(taker(&parse_quote! { *const #s }), &dropping);
            assert!(!text.contains("__bindgen_marker_CppName"), "{text}");
            let w: syn::Type = parse_quote! {
                __bindgen_marker_Specialization<root::W<#s>, (
                    __bindgen_marker_CppName<#s, "std::basic_string<char>">,
                )>
            };
            let text = analysed_with_facts(
                taker(&parse_quote! { *const #w }),
                &TemplateFacts {
                    drops_parameter: &|name| name.to_cpp_name() != "W",
                    ..facts(&|_| None)
                },
            );
            assert!(!text.contains("__bindgen_marker_CppName"), "{text}");
        }
    }

    /// A header's alias keeps what it always named; autocxx's own aliases
    /// name what a use does.
    #[test]
    fn only_generated_aliases_are_completed() {
        let set = set_of_item();
        let alias: Item = parse_quote! { pub type ItemSet = #set; };
        let header = analysed_with_facts(
            alias.clone(),
            &TemplateFacts {
                drops_parameter: &drops_set,
                ..facts(&|_| None)
            },
        );
        assert!(header.contains("= root :: std :: set ;"), "{header}");
        let generated = analysed_with_facts(
            alias,
            &TemplateFacts {
                drops_parameter: &drops_set,
                generated_alias: &|name| name == "ItemSet",
                ..facts(&|_| None)
            },
        );
        assert!(generated.contains(COMPLETED_SET), "{generated}");
    }

    /// A header's alias of an instantiation holding a bare argument is
    /// completed: C++ has no spelling for the written form. One whose own
    /// template drops a parameter keeps it.
    #[test]
    fn header_alias_with_bare_argument_is_completed() {
        let traits: syn::Type = parse_quote! {
            __bindgen_marker_Specialization<root::Traits, (
                __bindgen_marker_CppName<::std::os::raw::c_char, "char">,
            )>
        };
        let stream: syn::Type = parse_quote! {
            __bindgen_marker_Specialization<root::Stream<::std::os::raw::c_char, #traits>, (
                __bindgen_marker_CppName<::std::os::raw::c_char, "char">,
                __bindgen_marker_CppName<#traits, "Traits<char>">,
            )>
        };
        let drops_traits = |name: &QualifiedName| name.to_cpp_name() == "Traits";
        let alias: Item = parse_quote! { pub type stream_t = #stream; };
        let text = analysed_with_facts(
            alias,
            &TemplateFacts {
                drops_parameter: &drops_traits,
                ..facts(&|_| None)
            },
        );
        assert!(
            text.contains("root :: Traits < __bindgen_marker_CppName"),
            "{text}"
        );
        let narrowed: syn::Type = parse_quote! {
            __bindgen_marker_Specialization<root::Stream<::std::os::raw::c_char>, (
                __bindgen_marker_CppName<::std::os::raw::c_char, "char">,
                __bindgen_marker_CppName<#traits, "Traits<char>">,
            )>
        };
        let alias: Item = parse_quote! { pub type stream_t = #narrowed; };
        let text = analysed_with_facts(
            alias,
            &TemplateFacts {
                drops_parameter: &|name| name.to_cpp_name() == "Stream",
                ..facts(&|_| None)
            },
        );
        assert!(
            text.contains("= root :: Stream < :: std :: os :: raw :: c_char > ;"),
            "{text}"
        );
    }

    /// A template a directive routes, and one autocxx knows, are written
    /// back however their parameters went.
    #[test]
    fn directed_and_known_templates_are_written_back() {
        let set = set_of_item();
        let text = analysed_with_facts(
            taker(&parse_quote! { *const #set }),
            &TemplateFacts {
                drops_parameter: &drops_set,
                directed: &drops_set,
                ..facts(&|_| None)
            },
        );
        assert!(text.contains("m : * const root :: std :: set)"), "{text}");
        let vector: syn::Type = parse_quote! {
            __bindgen_marker_Specialization<root::std::vector<root::Item>, (
                __bindgen_marker_CppName<root::Item, "Item">,
                __bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::allocator,
                    (__bindgen_marker_CppName<root::Item, "Item">,)>, "std::allocator<Item>">,
            )>
        };
        let text = analysed_with_facts(
            taker(&parse_quote! { *const #vector }),
            &TemplateFacts {
                drops_parameter: &|_| true,
                ..facts(&|_| None)
            },
        );
        assert!(
            text.contains("m : * const root :: std :: vector < root :: Item >)"),
            "{text}"
        );
    }

    /// An argument which is not a type the marker spells leaves the
    /// instantiation written back.
    #[test]
    fn unspelled_argument_is_written_back() {
        let fixed: syn::Type = parse_quote! {
            __bindgen_marker_Specialization<root::Fixed, (
                __bindgen_marker_CppName<root::Item, "Item">,
                root::Item,
            )>
        };
        let text = analysed_with_facts(
            taker(&parse_quote! { *const #fixed }),
            &TemplateFacts {
                drops_parameter: &|_| true,
                ..facts(&|_| None)
            },
        );
        assert!(text.contains("m : * const root :: Fixed)"), "{text}");
    }

    #[test]
    fn written_arguments_differ_on_a_map_is_completed() {
        let allowed = map(&syn::parse_str(INT).unwrap());
        let text = analysed(taker(&parse_quote! {
            *const __bindgen_marker_WrittenArgumentsDiffer<#allowed>
        }));
        assert!(text.contains("root :: std :: map <"), "{text}");
        assert!(!text.contains("__bindgen_marker_Specialization"), "{text}");
        assert!(!text.contains("WrittenArgumentsDiffer"), "{text}");
        let outside = map(&syn::parse_str(
            "__bindgen_marker_CppName<root::Outer_Inner, \"Outer::Inner\">",
        )
        .unwrap());
        let text = analysed(taker(&parse_quote! {
            *const __bindgen_marker_WrittenArgumentsDiffer<#outside>
        }));
        assert!(
            text.contains("__bindgen_marker_WrittenArgumentsDiffer < root :: std :: map >"),
            "{text}"
        );
    }

    #[test]
    fn fields_are_written_back() {
        let text = analysed(parse_quote! {
            pub struct S { pub m: __bindgen_marker_Specialization<root::std::map, (
                __bindgen_marker_CppName<::std::os::raw::c_int, "int">,)> }
        });
        assert!(text.contains("pub m : root :: std :: map }"), "{text}");
    }

    /// A one-argument `std::<template><int>` tuple element.
    fn std_int_functor(template: &str, argument: &str) -> String {
        let (ty, spelling) = match argument {
            "int" => ("::std::os::raw::c_int", "int"),
            _ => ("::std::os::raw::c_void", "void"),
        };
        format!(
            "__bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::{template}, \
             (__bindgen_marker_CppName<{ty}, \"{spelling}\">,)>, \"std::{template}<{spelling}>\">"
        )
    }

    /// `template<int, int, ...>` with `functors` between the value and the
    /// allocator.
    fn int_map(template: &str, functors: &[String]) -> syn::Type {
        let allocator = "__bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::allocator, \
            (__bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::pair, ( \
                __bindgen_marker_CppName<__bindgen_marker_Const<::std::os::raw::c_int>, \"const int\">, \
                __bindgen_marker_CppName<::std::os::raw::c_int, \"int\">,)>, \"std::pair<const int, int>\">,)>, \
            \"std::allocator<std::pair<const int, int>>\">";
        syn::parse_str(&format!(
            "__bindgen_marker_Specialization<root::std::{template}, ({INT}, {INT}, {}, {allocator},)>",
            functors.join(", ")
        ))
        .unwrap()
    }

    fn completed_map(template: &str, functors: &[String]) -> bool {
        let map = int_map(template, functors);
        let text = analysed(taker(&parse_quote! { *const #map }));
        assert!(!text.contains("__bindgen_marker_Specialization"), "{text}");
        text.contains(&format!("root :: std :: {template} <"))
    }

    #[test]
    fn unordered_map_with_hash_and_equal_to_is_completed() {
        assert!(completed_map(
            "unordered_map",
            &[
                std_int_functor("hash", "int"),
                std_int_functor("equal_to", "int")
            ]
        ));
    }

    #[test]
    fn transparent_equal_to_is_completed() {
        assert!(completed_map(
            "unordered_map",
            &[
                std_int_functor("hash", "int"),
                std_int_functor("equal_to", "void")
            ]
        ));
    }

    /// `void` is allowed as `std::equal_to`'s argument in a
    /// `std::unordered_map`'s arguments alone, and never as `std::hash`'s.
    #[test]
    fn transparent_hash_and_equal_to_elsewhere_are_written_back() {
        for functors in [
            [
                std_int_functor("hash", "void"),
                std_int_functor("equal_to", "int"),
            ],
            [
                std_int_functor("hash", "void"),
                std_int_functor("equal_to", "void"),
            ],
        ] {
            assert!(!completed_map("unordered_map", &functors));
        }
        assert!(!completed_map(
            "map",
            &[std_int_functor("equal_to", "void")]
        ));
        assert!(completed_map("map", &[std_int_functor("less", "void")]));
    }

    /// The standard library's other ordering function objects are allowed as
    /// a comparator, over the key or transparent.
    #[test]
    fn standard_ordering_functors_are_completed() {
        for template in ["greater", "less_equal", "greater_equal"] {
            for argument in ["int", "void"] {
                assert!(
                    completed_map("map", &[std_int_functor(template, argument)]),
                    "{template}<{argument}>"
                );
            }
        }
        assert!(!completed_map(
            "map",
            &[std_int_functor("not_equal_to", "int")]
        ));
    }

    /// `std::hash` and `std::equal_to` are allowed in a `std::unordered_map`'s
    /// arguments alone.
    #[test]
    fn hash_and_equal_to_outside_an_unordered_map_are_written_back() {
        assert!(!completed_map("map", &[std_int_functor("equal_to", "int")]));
        assert!(!completed_map("map", &[std_int_functor("hash", "int")]));
        assert!(completed_map("map", &[std_int_functor("less", "int")]));
    }

    /// `path<arguments>`, a specialization of a class template, spelled
    /// `spelling`.
    fn user_template(path: &str, arguments: &[&str], spelling: &str) -> String {
        format!(
            "__bindgen_marker_CppName<__bindgen_marker_Specialization<{path}, ({},)>, \"{spelling}\">",
            arguments.join(", ")
        )
    }

    /// A specialization of a class template declared in a namespace, over
    /// arguments allowed in turn, may be a map's comparator, hasher, key
    /// equality or allocator: with every argument spelled as clang spells it.
    #[test]
    fn user_template_functors_are_completed() {
        let less = std_int_functor("less", "int");
        let hash = std_int_functor("hash", "int");
        let equal_to = std_int_functor("equal_to", "int");
        assert!(completed_map(
            "map",
            &[user_template("root::Desc", &[INT], "Desc<int>")]
        ));
        assert!(completed_map(
            "map",
            &[user_template("root::ns::Desc", &[INT], "ns::Desc<int>")]
        ));
        // Written with the arguments bindgen keeps.
        assert!(completed_map(
            "map",
            &[user_template(
                "root::Desc<::std::os::raw::c_int>",
                &[INT],
                "Desc<int>"
            )]
        ));
        assert!(completed_map(
            "unordered_map",
            &[
                user_template("root::MyHash", &[INT], "MyHash<int>"),
                user_template("root::MyEq", &[INT], "MyEq<int>"),
            ]
        ));
        // Nested: a user template's and a standard functor's specialization
        // as arguments.
        let wrapped = user_template("root::Wrap", &[INT], "Wrap<int>");
        assert!(completed_map(
            "map",
            &[user_template(
                "root::Reverse",
                &[&wrapped],
                "Reverse<Wrap<int>>"
            )]
        ));
        assert!(completed_map(
            "map",
            &[user_template(
                "root::Reverse",
                &[&less],
                "Reverse<std::less<int>>"
            )]
        ));
        assert!(completed_map(
            "unordered_map",
            &[
                user_template("root::Salted", &[&hash], "Salted<std::hash<int>>"),
                equal_to,
            ]
        ));
    }

    /// What the marker cannot vouch for stays refused: a spelling other than
    /// the path's, as a member template's is; an argument which is no
    /// spelled type; `void`; a template in `std` outside the list; a user
    /// template as the key or the mapped type.
    #[test]
    fn other_template_functors_are_written_back() {
        for functor in [
            user_template("root::Outer_Desc", &[INT], "Outer::Desc<int>"),
            user_template("root::Desc", &[INT], "Desc<long>"),
            user_template("root::Desc", &[INT], "Other<int>"),
            user_template("root::Desc", &["::std::os::raw::c_int"], "Desc<int>"),
            user_template(
                "root::Desc",
                &["__bindgen_marker_CppName<::std::os::raw::c_void, \"void\">"],
                "Desc<void>",
            ),
            user_template("root::std::function", &[INT], "std::function<int>"),
        ] {
            assert!(
                !completed_map("map", std::slice::from_ref(&functor)),
                "{functor}"
            );
        }
        // As the key or the mapped type.
        let wrapped = user_template("root::Wrap", &[INT], "Wrap<int>");
        for (key, value) in [(wrapped.as_str(), INT), (INT, wrapped.as_str())] {
            let map: syn::Type = syn::parse_str(&format!(
                "__bindgen_marker_Specialization<root::std::map, ({key}, {value}, {}, {},)>",
                std_int_functor("less", "int"),
                user_template("root::Alloc", &[INT], "Alloc<int>"),
            ))
            .unwrap();
            let text = analysed(taker(&parse_quote! { *const #map }));
            assert!(!text.contains("root :: std :: map <"), "{text}");
        }
    }
}

#[cfg(test)]
mod marker_argument_type_tests {
    use super::marker_argument_type;
    use crate::conversion::cpp_type::Style;
    use crate::vendored_bindgen::callbacks::{
        ClassKey, CppBuiltin, CppNamedType, CppScope, CppScopeKind, CppTag, CppTypeFacts,
        CppTypeKind,
    };

    fn level(kind: CppTypeKind) -> CppTypeFacts {
        CppTypeFacts {
            is_const: false,
            is_volatile: false,
            kind,
        }
    }

    fn constant(mut ty: CppTypeFacts) -> CppTypeFacts {
        ty.is_const = true;
        ty
    }

    fn builtin(builtin: CppBuiltin) -> CppTypeFacts {
        level(CppTypeKind::Builtin(builtin))
    }

    fn pointer(pointee: CppTypeFacts) -> CppTypeFacts {
        level(CppTypeKind::Pointer(Box::new(pointee)))
    }

    fn scope(kind: CppScopeKind, name: &str) -> CppScope {
        CppScope {
            kind,
            name: name.to_string(),
            is_inline: false,
        }
    }

    fn inline(mut scope: CppScope) -> CppScope {
        scope.is_inline = true;
        scope
    }

    fn named(scopes: Vec<CppScope>, name: &str, args: Option<Vec<CppTypeFacts>>) -> CppNamedType {
        CppNamedType {
            scopes,
            name: name.to_string(),
            tag: Some(CppTag::Class(ClassKey::Struct)),
            is_hidden: false,
            template_arguments: args,
        }
    }

    fn of(named: CppNamedType) -> CppTypeFacts {
        level(CppTypeKind::Named(named))
    }

    fn marker(ty: &CppTypeFacts) -> String {
        marker_argument_type(ty)
            .expect("the facts describe a type")
            .render(Style::MARKER)
    }

    #[test]
    fn writes_the_marker_s_spelling() {
        let ns = || scope(CppScopeKind::Namespace, "ns");
        let std = || scope(CppScopeKind::Namespace, "std");
        let a = of(named(
            vec![ns(), scope(CppScopeKind::Class(ClassKey::Class), "Outer")],
            "A",
            None,
        ));
        let pair = of(named(
            vec![std(), inline(scope(CppScopeKind::Namespace, "__1"))],
            "pair",
            Some(vec![
                constant(builtin(CppBuiltin::Int)),
                constant(pointer(constant(a.clone()))),
            ]),
        ));
        for (ty, expected) in [
            (builtin(CppBuiltin::UnsignedLongLong), "unsigned long long"),
            (constant(pointer(builtin(CppBuiltin::Char))), "char* const"),
            (pointer(constant(a.clone())), "const ns::Outer::A*"),
            (pair, "std::pair<const int, const ns::Outer::A* const>"),
            (
                of(named(
                    vec![
                        scope(CppScopeKind::Namespace, "n"),
                        scope(CppScopeKind::AnonymousNamespace, ""),
                    ],
                    "S",
                    None,
                )),
                "n::(anonymous namespace)::S",
            ),
            (
                of(named(
                    vec![
                        scope(CppScopeKind::Namespace, "n"),
                        inline(scope(CppScopeKind::AnonymousNamespace, "")),
                    ],
                    "T",
                    None,
                )),
                "n::T",
            ),
            (of(named(vec![], "Global", Some(vec![]))), "Global<>"),
        ] {
            assert_eq!(marker(&ty), expected, "{ty:?}");
        }
    }

    #[test]
    fn a_hidden_name_takes_its_class_key() {
        let mut hidden = named(vec![scope(CppScopeKind::Namespace, "ns")], "A", None);
        hidden.is_hidden = true;
        assert_eq!(marker(&of(hidden.clone())), "struct ns::A");
        hidden.tag = Some(CppTag::Enum);
        assert_eq!(marker(&constant(of(hidden.clone()))), "const enum ns::A");
        hidden.tag = None;
        assert_eq!(
            marker_argument_type(&of(hidden)),
            Err("a hidden name declared with no class-key")
        );
    }

    /// Forms the marker does not spell yet are described all the same.
    #[test]
    fn describes_more_than_the_marker_spells() {
        let mut cv = builtin(CppBuiltin::UnsignedInt128);
        cv.is_const = true;
        cv.is_volatile = true;
        for (ty, expected) in [
            (cv, "const volatile unsigned __int128"),
            (pointer(pointer(builtin(CppBuiltin::Char16))), "char16_t**"),
            (builtin(CppBuiltin::LongDouble), "long double"),
            (builtin(CppBuiltin::WChar), "wchar_t"),
        ] {
            assert_eq!(marker(&ty), expected, "{ty:?}");
        }
    }
}
