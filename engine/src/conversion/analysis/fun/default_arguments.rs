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
//! | a `callback!` directive pairs a parameter left out with one kept | the closure would have no context or no callback to reach it |
//! | another binding already has the form's name | that one keeps it; the note is on the full form |
//!
//! A function refused for a parameter still has the forms which leave out
//! every parameter it was refused for, but for one returning a reference: no
//! `returns_borrow_from!` directive can be checked against the full function
//! to say which parameter it borrows from.
//!
//! A form leaving out every parameter a `callback!` directive pairs is bound
//! without the directive, there being nothing for it to apply to.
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
                signature_check::{declaration_scope, member_key, DeclarationScope},
                FnAnalysis, FnAnalyzer, FnKind, FnPrePhase3, MethodKind,
                TypeConversionSophistication,
            },
            pod::PodPhase,
        },
        api::{Api, ApiName, FuncToConvert, NullPhase, Provenance, UnsafetyNeeded},
        apivec::ApiVec,
        convert_error::{ConvertErrorWithContext, ErrorContext, ErrorContextType},
        generated_names, ConvertErrorFromCpp, CppEffectiveName, CppOriginalName,
    },
    minisyn::{minisynize_vec, Attribute, Ident},
    types::{make_ident, Namespace, QualifiedName},
    vendored_bindgen::callbacks::SpecialMemberKind,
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

/// A form to analyse, with what deciding on it needs of the full function.
struct Candidate {
    name: ApiName,
    form: Box<FuncToConvert>,
    rust_name: String,
    /// The full function's name and kind, which a note is filed under.
    full: (ApiName, FnKind),
    /// Whether the full function was refused for one of its parameters,
    /// which the form may leave out.
    full_refused: bool,
    /// Why the form is withheld, where that was settled before analysing it.
    refusal: Option<ConvertErrorFromCpp>,
    full_unsafety: UnsafetyNeeded,
}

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
        let mut candidates = Vec::new();
        let mut results = ApiVec::new();
        for mut api in apis.into_iter() {
            if let Api::Function {
                name,
                fun,
                analysis,
            } = &mut api
            {
                let Some(call) = omittable(name, fun, analysis) else {
                    results.push(api);
                    continue;
                };
                // Each form keeps one argument fewer: the arguments it passes,
                // and the inputs it keeps, receiver included.
                let shorter = (0..declared_parameters(fun))
                    .rev()
                    .zip((0..fun.inputs.len()).rev())
                    .take(fun.defaulted_parameters)
                    .enumerate();
                for (index, (kept, keep)) in shorter {
                    let omitted = index + 1;
                    let rust_name =
                        generated_names::omitted_arguments(&analysis.rust_name, omitted);
                    if !taken.take(&analysis.kind, &name.name, &rust_name) {
                        fun.doc_attrs.extend(minisynize_vec(make_doc_attrs(&format!(
                            " No `{rust_name}` leaves out the {} of this function: another binding already has that name.",
                            last(omitted)
                        ))));
                        continue;
                    }
                    let refusal =
                        self.omission_refusal(name, fun, analysis, kept, keep, omitted, arities);
                    let (form_name, form) =
                        shortened(name, fun, analysis, &call, keep, omitted, &rust_name);
                    if matches!(callback_parts(analysis, keep), CallbackParts::LeftOut) {
                        self.forms_leaving_out_callbacks
                            .insert(form_name.name.clone());
                    }
                    candidates.push(Candidate {
                        name: form_name,
                        form: Box::new(form),
                        rust_name,
                        full: (name.clone(), analysis.kind.clone()),
                        full_refused: analysis.ignore_reason.is_err(),
                        refusal,
                        full_unsafety: analysis.requires_unsafe.clone(),
                    });
                }
            }
            results.push(api);
        }
        let mut notes = Vec::new();
        for candidate in candidates {
            let Candidate {
                name,
                form,
                rust_name,
                full: (full_name, full_kind),
                full_refused,
                refusal,
                full_unsafety,
            } = candidate;
            if !full_refused {
                if let Some(err) = refusal {
                    notes.push(note(&full_name, &full_kind, &rust_name, err, &mut taken));
                    continue;
                }
            }
            let (mut analysis, name) = self.analyze_foreign_fn(
                &name,
                &form,
                TypeConversionSophistication::Regular,
                Some(rust_name.clone()),
            );
            // The full function's refusal stands for every form which keeps
            // what it was refused for. A reference it returns may borrow from
            // a parameter left out, which no directive could be checked
            // against on a function whose parameters did not all convert.
            if full_refused && (analysis.ignore_reason.is_err() || analysis.returns_reference) {
                continue;
            }
            if let Some(err) = refusal {
                notes.push(note(&full_name, &full_kind, &rust_name, err, &mut taken));
                continue;
            }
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
        kept: usize,
        keep: usize,
        omitted: usize,
        arities: &DeclaredArities,
    ) -> Option<ConvertErrorFromCpp> {
        let full = analysis.rust_name.clone();
        // By the index `cpp_param_names` has them at, receiver included. Only
        // a function whose parameters all converted has one for each input.
        let mut omitted_params = analysis
            .param_details
            .iter()
            .enumerate()
            .filter(|(_, p)| p.self_type.is_none() && !p.is_placement_return_destination)
            .skip(kept)
            .filter(|_| analysis.ignore_reason.is_ok());
        if let Some((index, _)) = omitted_params.find(|(_, param)| param.is_borrow_source) {
            return Some(ConvertErrorFromCpp::OmittedArgumentIsBorrowSource {
                full,
                parameter: parameter_name(fun, index),
                left_out: last(omitted),
            });
        }
        if let CallbackParts::Split(index) = callback_parts(analysis, keep) {
            return Some(ConvertErrorFromCpp::OmittedArgumentIsPairedByCallback {
                full,
                parameter: parameter_name(fun, index),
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
        // None only for a function bindgen did not report, which leaves the
        // counts below unequal and so the form withheld.
        let siblings = arities
            .0
            .get(&(scope.clone(), key_name.clone()))
            .map_or(&[][..], Vec::as_slice);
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
            }
        };
        if unseen {
            return Some(
                ConvertErrorFromCpp::OmittedArgumentsReachHiddenDeclarations {
                    full,
                    left_out: last(omitted),
                },
            );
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

/// How the forms of a function call it.
enum Call {
    Function,
    Method,
    Static(Ident),
    Constructor(Ident),
}

/// What the function's forms call, by name, or `None` where it has no forms:
/// it is not a function C++ declared with defaults, bound and public, which a
/// call by name reaches as it is.
fn omittable<'a>(
    name: &'a ApiName,
    fun: &FuncToConvert,
    analysis: &FnAnalysis,
) -> Option<(&'a CppOriginalName, Call)> {
    let call = match &analysis.kind {
        FnKind::Function => Call::Function,
        FnKind::Method {
            impl_for,
            method_kind: MethodKind::Constructor { .. },
        } => Call::Constructor(impl_for.get_final_ident()),
        FnKind::Method {
            impl_for,
            method_kind: MethodKind::Static,
        } => Call::Static(impl_for.get_final_ident()),
        FnKind::Method {
            method_kind: MethodKind::Normal | MethodKind::Virtual(_) | MethodKind::PureVirtual(_),
            ..
        } => Call::Method,
        FnKind::TraitMethod { .. } => return None,
    };
    let ordinary = matches!(fun.provenance, Provenance::Bindgen)
        && fun.defaulted_parameters > 0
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
    let cpp_name = name.cpp_name_if_present()?;
    // A function refused for a parameter may have forms leaving it out.
    let analysable = matches!(
        analysis.ignore_reason,
        Ok(())
            | Err(ConvertErrorWithContext(
                ConvertErrorFromCpp::Argument { .. },
                _
            ))
    );
    (ordinary && analysable && analysis.externally_callable).then_some((cpp_name, call))
}

/// Where the parameters a `callback!` directive pairs fall in a form keeping
/// the first `keep` inputs.
enum CallbackParts {
    /// It keeps every one of them, or there are none.
    Kept,
    /// It keeps none of them, so the directive has nothing to apply to.
    LeftOut,
    /// It keeps some, and leaves out the one at this index.
    Split(usize),
}

fn callback_parts(analysis: &FnAnalysis, keep: usize) -> CallbackParts {
    let paired = || {
        analysis
            .param_details
            .iter()
            .enumerate()
            .filter(|(_, param)| param.conversion.is_paired_by_callback_directive())
            .map(|(index, _)| index)
    };
    match paired().find(|index| *index >= keep) {
        None => CallbackParts::Kept,
        Some(_) if paired().all(|index| index >= keep) => CallbackParts::LeftOut,
        Some(index) => CallbackParts::Split(index),
    }
}

/// What a note or a doc comment calls the input at `index` of `fun`: its C++
/// name, or the one bindgen gives it where C++ gives none.
fn parameter_name(fun: &FuncToConvert, index: usize) -> String {
    declared_parameter_name(&fun.cpp_param_names, index).map_or_else(
        || match fun.inputs.iter().nth(index).map(|input| &input.0) {
            Some(syn::FnArg::Typed(pt)) => pt.pat.to_token_stream().to_string(),
            _ => format!("#{index}"),
        },
        str::to_string,
    )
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

/// The function keeping its first `keep` inputs, receiver included, and
/// calling the full one by name, under an [`ApiName`] of its own.
fn shortened(
    name: &ApiName,
    fun: &FuncToConvert,
    analysis: &FnAnalysis,
    (cpp_name, call): &(&CppOriginalName, Call),
    keep: usize,
    omitted: usize,
    rust_name: &str,
) -> (ApiName, FuncToConvert) {
    let callee = if fun.is_call_operator {
        CppEffectiveName::of_call_operator()
    } else {
        cpp_name.to_effective_name()
    };
    let ns = name.name.get_namespace().clone();
    let body = match call {
        Call::Function => (
            CppFunctionBody::FunctionCall(ns, callee),
            CppFunctionKind::Function,
        ),
        Call::Constructor(class) => (
            CppFunctionBody::PlacementNew(ns, class.clone()),
            CppFunctionKind::Constructor,
        ),
        Call::Static(class) => (
            CppFunctionBody::StaticMethodCall(ns, class.clone(), callee),
            CppFunctionKind::Function,
        ),
        Call::Method => (
            CppFunctionBody::FunctionCall(ns, callee),
            CppFunctionKind::Method,
        ),
    };
    let mut form = fun.clone();
    form.inputs = fun.inputs.iter().take(keep).cloned().collect();
    form.cpp_param_names.truncate(keep);
    form.function_type_params.truncate(keep);
    form.defaulted_parameters = 0;
    form.provenance = Provenance::SynthesizedOther;
    form.synthetic_cpp = Some(body);
    form.doc_attrs
        .extend(minisynize_vec::<_, Attribute>(analysis.rename_doc.clone()));
    let left_out: Vec<String> = (keep..fun.inputs.len())
        .map(|index| format!("`{}`", parameter_name(fun, index)))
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
        Some((*cpp_name).clone()),
    );
    (name, form)
}

/// The note standing in for a withheld form: a stub under its name.
fn note(
    name: &ApiName,
    kind: &FnKind,
    rust_name: &str,
    err: ConvertErrorFromCpp,
    taken: &mut TakenNames,
) -> Api<FnPrePhase3> {
    let (item, ctx) = match kind {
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
