// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Forms of a function which leave out trailing arguments C++ declares
//! defaults for.
//!
//! A function bound as `f` whose last `N` parameters have defaults also gets
//! `f_omit1` ..= `f_omitN`, `f_omitK` taking all but the last `K` arguments.
//! Its wrapper calls the function by name with the arguments it has, so C++
//! supplies the defaults exactly as at any other call site: each is evaluated
//! afresh, may be a temporary or a move-only value, and for a virtual
//! function is the one the class named in the call declares.
//!
//! A call by name chooses among every declaration of the name, so a form is
//! withheld, with a note in its place, unless that choice is certain to be
//! this function:
//!
//! | Withheld where | Why |
//! |---|---|
//! | another declaration of the name accepts as many arguments | it may be selected, or make the call ambiguous; a copy or move constructor taking nothing else never is, the argument being of another type |
//! | the name also has a template, a using-declaration or a declaration bindgen did not report | nothing says what those accept |
//! | a `returns_borrow_from!` directive names a parameter left out | the result would borrow from a default |
//! | another binding already has the form's name | that one keeps it; the note is on the full form |
//!
//! Names are allocated after every real one and outside the overload
//! numbering, so no other binding's name changes.

use indexmap::map::IndexMap as HashMap;
use indexmap::set::IndexSet as HashSet;
use quote::ToTokens;

use crate::{
    conversion::{
        analysis::{
            fun::{
                declared_parameter_name,
                function_wrapper::{CppFunctionBody, CppFunctionKind},
                rust_parameter_name,
                signature_check::{declaration_scope, member_key, DeclarationScope},
                ArgumentAnalysis, FnAnalysis, FnAnalyzer, FnKind, FnPrePhase3, MethodKind,
                TypeConversionSophistication,
            },
            pod::PodPhase,
        },
        api::{Api, ApiName, FuncToConvert, NullPhase, Provenance, UnsafetyNeeded},
        apivec::ApiVec,
        convert_error::{ErrorContext, ErrorContextType},
        generated_names, ConvertErrorFromCpp, CppEffectiveName,
    },
    minisyn::{minisynize_vec, Attribute},
    types::{make_ident, Namespace, QualifiedName},
    vendored_bindgen::callbacks::{MethodKind as CppMethodKind, SpecialMemberKind},
};

use super::super::doc_label::make_doc_attrs;

/// How many arguments a declaration accepts.
#[derive(Clone, Copy)]
struct Arity {
    required: usize,
    declared: usize,
    variadic: bool,
    /// A copy or move constructor taking its source and nothing else. A
    /// construction from an argument of another type reaches it only through
    /// a conversion, which loses to the exact match every form passes.
    plain_copy_or_move: bool,
}

impl Arity {
    const fn accepts(self, count: usize) -> bool {
        self.required <= count && (self.variadic || count <= self.declared)
    }
}

/// How many arguments each declaration bindgen reported accepts, keyed as
/// [`super::signature_check::bindgen_declaration_counts`] keys them.
pub struct DeclaredArities(HashMap<(DeclarationScope, String), Vec<Arity>>);

impl DeclaredArities {
    pub fn new(apis: &ApiVec<PodPhase>) -> Self {
        let mut arities: HashMap<_, Vec<Arity>> = HashMap::new();
        for api in apis.iter() {
            let Api::Function { name, fun, .. } = api else {
                continue;
            };
            if !matches!(fun.provenance, Provenance::Bindgen)
                || name.cpp_name_if_present().is_none()
            {
                continue;
            }
            let declared = declared_parameters(fun);
            arities
                .entry((declaration_scope(name, fun), member_key(name, fun)))
                .or_default()
                .push(Arity {
                    required: declared.saturating_sub(fun.defaulted_parameters),
                    declared,
                    variadic: fun.variadic,
                    plain_copy_or_move: declared == 1
                        && matches!(
                            fun.special_member,
                            Some(
                                SpecialMemberKind::CopyConstructor
                                    | SpecialMemberKind::MoveConstructor
                            )
                        ),
                });
        }
        Self(arities)
    }
}

/// The parameters C++ declares, without bindgen's `this`.
fn declared_parameters(fun: &FuncToConvert) -> usize {
    fun.inputs.iter().filter(|arg| !is_this(&arg.0)).count()
}

fn is_this(arg: &syn::FnArg) -> bool {
    matches!(arg, syn::FnArg::Typed(pt) if matches!(&*pt.pat, syn::Pat::Ident(i) if i.ident == "this"))
}

/// The Rust names already given in each scope a form could be bound in.
struct TakenNames {
    /// Methods and method stubs, by class.
    methods: HashSet<(QualifiedName, String)>,
    /// Everything named in a namespace.
    items: HashSet<QualifiedName>,
}

impl TakenNames {
    fn new(apis: &ApiVec<FnPrePhase3>, extra_apis: &ApiVec<NullPhase>) -> Self {
        let mut methods = HashSet::new();
        let mut items: HashSet<QualifiedName> =
            extra_apis.iter().map(|api| api.name().clone()).collect();
        for api in apis.iter() {
            let ns = api.name().get_namespace();
            items.insert(api.name().clone());
            // Each namespace is a module, whose name a note's stub would meet.
            let mut parent = Namespace::new();
            for segment in ns.iter() {
                items.insert(QualifiedName::new(&parent, make_ident(segment)));
                parent = parent.push(segment.to_string());
            }
            match api {
                Api::Function { analysis, .. } => match &analysis.kind {
                    FnKind::Method { impl_for, .. } | FnKind::TraitMethod { impl_for, .. } => {
                        methods.insert((impl_for.clone(), analysis.rust_name.clone()));
                    }
                    FnKind::Function => {
                        items.insert(QualifiedName::new(ns, make_ident(&analysis.rust_name)));
                    }
                },
                Api::IgnoredItem { ctx: Some(ctx), .. } => {
                    if let ErrorContextType::Method { self_ty, method } = ctx.get_type() {
                        methods
                            .insert((QualifiedName::new(ns, self_ty.clone()), method.to_string()));
                    }
                }
                _ => {}
            }
        }
        Self { methods, items }
    }

    /// Takes `rust_name` in the scope of `kind`, `false` where it was taken.
    fn take(&mut self, kind: &FnKind, ns_of: &QualifiedName, rust_name: &str) -> bool {
        match kind {
            FnKind::Method { impl_for, .. } | FnKind::TraitMethod { impl_for, .. } => self
                .methods
                .insert((impl_for.clone(), rust_name.to_string())),
            FnKind::Function => self.items.insert(QualifiedName::new(
                ns_of.get_namespace(),
                make_ident(rust_name),
            )),
        }
    }

    /// A name for a note's own item, `stem` or the first numbered form of it
    /// which is free.
    fn item_for_note(&mut self, ns_of: &QualifiedName, stem: &str) -> QualifiedName {
        let mut ident = stem.to_string();
        let mut suffix = 1;
        loop {
            let name = QualifiedName::new(ns_of.get_namespace(), make_ident(&ident));
            if self.items.insert(name.clone()) {
                return name;
            }
            ident = generated_names::numbered(stem, suffix);
            suffix += 1;
        }
    }
}

/// A form to generate: its name, the function, its Rust name and the
/// unsafety of the full function.
type Form = (ApiName, Box<FuncToConvert>, String, UnsafetyNeeded);

impl FnAnalyzer<'_> {
    /// Adds the forms of each function which leave out arguments C++ has
    /// defaults for, or the notes withholding them. Run after every other
    /// binding is named, so that the forms take no name one of those would
    /// have had.
    pub(super) fn add_omitted_argument_forms(
        &mut self,
        apis: ApiVec<FnPrePhase3>,
        arities: &DeclaredArities,
    ) -> ApiVec<FnPrePhase3> {
        let mut taken = TakenNames::new(&apis, &self.extra_apis);
        let mut forms: Vec<Form> = Vec::new();
        let mut notes = Vec::new();
        let mut results = ApiVec::new();
        for mut api in apis.into_iter() {
            if let Api::Function {
                name,
                fun,
                analysis,
            } = &mut api
            {
                for omitted in 1..=omittable(fun, analysis) {
                    let rust_name =
                        generated_names::omitted_arguments(&analysis.rust_name, omitted);
                    if !taken.take(&analysis.kind, &name.name, &rust_name) {
                        fun.doc_attrs.extend(minisynize_vec(make_doc_attrs(&format!(
                            " No `{rust_name}` leaves out the {} of this function: another binding already has that name.",
                            last(omitted)
                        ))));
                        continue;
                    }
                    if let Some(err) = self.omission_refusal(name, fun, analysis, omitted, arities)
                    {
                        notes.push(note(name, analysis, &rust_name, err, &mut taken));
                    } else if let Some((name, form)) =
                        // `omittable` admits nothing this declines.
                        shortened(name, fun, analysis, omitted, &rust_name)
                    {
                        forms.push((
                            name,
                            Box::new(form),
                            rust_name,
                            analysis.requires_unsafe.clone(),
                        ));
                    }
                }
            }
            results.push(api);
        }
        for (name, form, rust_name, full_unsafety) in forms {
            let (mut analysis, name) = self.analyze_foreign_fn(
                &name,
                &form,
                TypeConversionSophistication::Regular,
                Some(rust_name),
            );
            analysis.requires_unsafe = stricter(analysis.requires_unsafe, &full_unsafety);
            results.push(Api::Function {
                fun: form,
                analysis,
                name,
            });
        }
        results.extend(notes.into_iter());
        results
    }

    /// Why a call by name leaving out the last `omitted` arguments of the
    /// function may not reach it, if it may not.
    fn omission_refusal(
        &self,
        name: &ApiName,
        fun: &FuncToConvert,
        analysis: &FnAnalysis,
        omitted: usize,
        arities: &DeclaredArities,
    ) -> Option<ConvertErrorFromCpp> {
        let full = analysis.rust_name.clone();
        let hidden = |full| {
            Some(
                ConvertErrorFromCpp::OmittedArgumentsReachHiddenDeclarations {
                    full,
                    left_out: last(omitted),
                },
            )
        };
        let params: Vec<(usize, &ArgumentAnalysis)> = analysis
            .param_details
            .iter()
            .enumerate()
            .filter(|(_, p)| p.self_type.is_none() && !p.is_placement_return_destination)
            .collect();
        // `omittable` counts no more than there are.
        let Some(kept) = params.len().checked_sub(omitted) else {
            return hidden(full);
        };
        if let Some((index, source)) = params
            .iter()
            .skip(kept)
            .find(|(_, param)| param.is_borrow_source)
        {
            let parameter = declared_parameter_name(&fun.cpp_param_names, *index)
                .map(str::to_string)
                .or_else(|| rust_parameter_name(source))
                .unwrap_or_else(|| source.name.to_token_stream().to_string());
            return Some(ConvertErrorFromCpp::OmittedArgumentIsBorrowSource {
                full,
                parameter,
                left_out: last(omitted),
            });
        }
        let scope = declaration_scope(name, fun);
        let key_name = member_key(name, fun);
        let is_constructor = matches!(
            analysis.kind,
            FnKind::Method {
                method_kind: MethodKind::Constructor { .. },
                ..
            }
        );
        let Some(siblings) = arities.0.get(&(scope.clone(), key_name.clone())) else {
            return hidden(full);
        };
        let unseen = match &scope {
            DeclarationScope::Namespace(ns) => {
                let found = self
                    .parse_callback_results
                    .namespace_scope_name(ns, &key_name);
                found.has_other_than_functions
                    || found.in_unnamed_namespace
                    || found.declarations != siblings.len()
            }
            DeclarationScope::Class(class) => {
                self.parse_callback_results
                    .member_address_facts(class, &key_name)
                    .is_none_or(|facts| facts.declarations != siblings.len())
                    || self.class_shares_member_name(class, &key_name)
                    || (is_constructor
                        && self
                            .parse_callback_results
                            .member_function_templates(class)
                            .iter()
                            .any(|t| matches!(t.kind, CppMethodKind::Constructor)))
            }
        };
        if unseen {
            return hidden(full);
        }
        let reaching = siblings
            .iter()
            .filter(|arity| !(is_constructor && arity.plain_copy_or_move) && arity.accepts(kept))
            .count();
        // One of them is this function.
        (reaching > 1).then(
            || ConvertErrorFromCpp::OmittedArgumentsReachAnotherOverload {
                full,
                accepted: count_of_arguments(kept),
                left_out: last(omitted),
            },
        )
    }
}

/// How many forms the function has, each leaving out one more argument: none
/// for anything but a function C++ declared, bound and public, which a call
/// by name reaches as it is.
fn omittable(fun: &FuncToConvert, analysis: &FnAnalysis) -> usize {
    let callable_by_name = match &analysis.kind {
        FnKind::Function => true,
        FnKind::Method { method_kind, .. } => matches!(
            method_kind,
            MethodKind::Normal
                | MethodKind::Static
                | MethodKind::Constructor { .. }
                | MethodKind::Virtual(_)
                | MethodKind::PureVirtual(_)
        ),
        FnKind::TraitMethod { .. } => false,
    };
    let ordinary = matches!(fun.provenance, Provenance::Bindgen)
        && fun.synthetic_cpp.is_none()
        && fun.add_to_trait.is_none()
        && fun.synthesized_this_type.is_none()
        && fun.conversion_target.is_none()
        && !fun.variadic
        && !fun.explicit_object
        && !fun.is_volatile
        && fun.is_deleted.is_none()
        && matches!(
            fun.special_member,
            None | Some(SpecialMemberKind::DefaultConstructor)
        );
    if callable_by_name
        && ordinary
        && analysis.ignore_reason.is_ok()
        && analysis.externally_callable
    {
        fun.defaulted_parameters.min(declared_parameters(fun))
    } else {
        0
    }
}

/// The form's own unsafety, made `Always` where the full function's is: what
/// made that one unsafe to call may be an argument the form leaves out.
/// `JustBridge` describes the full function's own bridge declaration and
/// says nothing about the form's.
const fn stricter(own: UnsafetyNeeded, full: &UnsafetyNeeded) -> UnsafetyNeeded {
    match full {
        UnsafetyNeeded::Always => UnsafetyNeeded::Always,
        UnsafetyNeeded::JustBridge | UnsafetyNeeded::None => own,
    }
}

/// `last argument` or `last n arguments`.
fn last(n: usize) -> String {
    if n == 1 {
        "last argument".to_string()
    } else {
        format!("last {n} arguments")
    }
}

/// `no arguments`, `1 argument` or `n arguments`.
fn count_of_arguments(n: usize) -> String {
    match n {
        0 => "no arguments".to_string(),
        1 => "1 argument".to_string(),
        n => format!("{n} arguments"),
    }
}

/// The function with its last `omitted` parameters gone, calling the full one
/// by name, under an [`ApiName`] of its own.
fn shortened(
    name: &ApiName,
    fun: &FuncToConvert,
    analysis: &FnAnalysis,
    omitted: usize,
    rust_name: &str,
) -> Option<(ApiName, FuncToConvert)> {
    let cpp_name = name.cpp_name_if_present()?;
    let callee = if fun.is_call_operator {
        CppEffectiveName::of_call_operator()
    } else {
        cpp_name.to_effective_name()
    };
    let ns = name.name.get_namespace().clone();
    let body = match &analysis.kind {
        FnKind::Function => (
            CppFunctionBody::FunctionCall(ns, callee),
            CppFunctionKind::Function,
        ),
        FnKind::Method {
            impl_for,
            method_kind: MethodKind::Constructor { .. },
        } => (
            CppFunctionBody::PlacementNew(ns, impl_for.get_final_ident()),
            CppFunctionKind::Constructor,
        ),
        FnKind::Method {
            impl_for,
            method_kind: MethodKind::Static,
        } => (
            CppFunctionBody::StaticMethodCall(ns, impl_for.get_final_ident(), callee),
            CppFunctionKind::Function,
        ),
        FnKind::Method { .. } => (
            CppFunctionBody::FunctionCall(ns, callee),
            CppFunctionKind::Method,
        ),
        FnKind::TraitMethod { .. } => return None,
    };
    let keep = fun.inputs.len().checked_sub(omitted)?;
    let mut form = fun.clone();
    form.inputs = fun.inputs.iter().take(keep).cloned().collect();
    form.cpp_param_names.truncate(keep);
    form.function_type_params.truncate(keep);
    form.defaulted_parameters = 0;
    form.provenance = Provenance::SynthesizedOther;
    form.synthetic_cpp = Some(body);
    form.doc_attrs
        .extend(minisynize_vec::<_, Attribute>(analysis.rename_doc.clone()));
    let left_out: Vec<String> = fun
        .inputs
        .iter()
        .enumerate()
        .skip(keep)
        .map(|(index, arg)| {
            declared_parameter_name(&fun.cpp_param_names, index).map_or_else(
                || match &arg.0 {
                    syn::FnArg::Typed(pt) => format!("`{}`", pt.pat.to_token_stream()),
                    syn::FnArg::Receiver(receiver) => format!("`{}`", receiver.to_token_stream()),
                },
                |name| format!("`{name}`"),
            )
        })
        .collect();
    let defaults = if omitted == 1 { "default" } else { "defaults" };
    form.doc_attrs
        .extend(minisynize_vec(make_doc_attrs(&format!(
            " `{}` without its {}, for which C++ supplies the {defaults} it declares: {}.",
            analysis.rust_name,
            last(omitted),
            left_out.join(", ")
        ))));
    if let FnKind::Method {
        impl_for,
        method_kind: MethodKind::Virtual(_) | MethodKind::PureVirtual(_),
    } = &analysis.kind
    {
        form.doc_attrs
            .extend(minisynize_vec(make_doc_attrs(&format!(
                " The {defaults} are the ones `{}` declares, whichever override the call reaches.",
                impl_for.get_final_item()
            ))));
    }
    let name = ApiName::new_from_qualified_name_and_cpp_name(
        QualifiedName::new(name.name.get_namespace(), make_ident(rust_name)),
        Some(cpp_name.clone()),
    );
    Some((name, form))
}

/// The note standing in for a withheld form: a stub under its name.
fn note(
    name: &ApiName,
    analysis: &FnAnalysis,
    rust_name: &str,
    err: ConvertErrorFromCpp,
    taken: &mut TakenNames,
) -> Api<FnPrePhase3> {
    let (item, ctx) = match &analysis.kind {
        FnKind::Method { impl_for, .. } | FnKind::TraitMethod { impl_for, .. } => (
            taken.item_for_note(
                &name.name,
                &generated_names::member_item(impl_for.get_final_item(), rust_name),
            ),
            ErrorContext::new_for_method(impl_for.get_final_ident(), make_ident(rust_name)),
        ),
        FnKind::Function => (
            QualifiedName::new(name.name.get_namespace(), make_ident(rust_name)),
            ErrorContext::new_for_item(make_ident(rust_name)),
        ),
    };
    // The C++ name, which the function's own allowlist entry names.
    Api::IgnoredItem {
        name: ApiName::new_from_qualified_name_and_cpp_name(
            item,
            name.cpp_name_if_present().cloned(),
        ),
        err,
        ctx: Some(ctx),
    }
}
