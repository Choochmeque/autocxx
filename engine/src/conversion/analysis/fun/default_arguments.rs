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
//! | another declaration of the name accepts as many arguments, of types which may be the same as the form's but for references and `const`, or binds by reference one which may be | it may be selected, or make the call ambiguous: the form passes arguments of exactly its own parameter types, which only an identity conversion ties and only a reference binding of the same type beats |
//! | another declaration accepts as many arguments and one of its parameters did not convert | its type is not known |
//! | the name also has a template, a using-declaration or a declaration bindgen did not report or autocxx did not analyse | nothing says what those accept |
//! | a `returns_borrow_from!` directive names a parameter left out | the result would borrow from a default |
//! | a `callback!` directive pairs a parameter left out with one kept | the closure would have no context or no callback to reach it |
//! | another binding already has the form's name | that one keeps it; the note is on the full form |
//!
//! A function pointer, a pointer Rust spells with `c_void` and an arithmetic
//! type, class, union or enum autocxx generates are never one another's
//! type, whatever else the conversion says of them.
//!
//! A function refused for a parameter still has the forms which leave out
//! every parameter it was refused for, but for one returning a reference: no
//! `returns_borrow_from!` directive can be checked against the full function
//! to say which parameter it borrows from.
//!
//! A form leaving out every parameter a `callback!` directive pairs is bound
//! without the directive, there being nothing for it to apply to.
//!
//! Each form is as unsafe as what it passes makes it, and as the safety
//! policy makes every function: a raw pointer left out to its default makes
//! nothing unsafe.
//!
//! Names are allocated after every real one and outside the overload
//! numbering, so no other binding's name changes.

use crate::conversion::cpp_name::ClangSpelling;
use crate::conversion::refusal::Note;
use autocxx_parser::BorrowSource;
use indexmap::map::IndexMap as HashMap;
use indexmap::set::IndexSet as HashSet;

use crate::{
    conversion::{
        analysis::fun::{
            cpp_signature, declared_parameter_name, describe_arg, find_named,
            function_wrapper::{CppFunctionBody, CppFunctionKind, MemberSignature},
            overload_ambiguity::{ParamPassing, ReferenceKind},
            signature_check::{declaration_scope, declared_params, member_key, DeclarationScope},
            ArgumentAnalysis, FnAnalysis, FnAnalyzer, FnKind, FnPrePhase3, MethodKind,
            ReceiverMutability, TypeConversionSophistication,
        },
        api::{is_this, AnalysisPhase, Api, ApiName, FuncToConvert, NullPhase, Provenance},
        apivec::ApiVec,
        convert_error::{ConvertErrorWithContext, ErrorContext, ErrorContextType},
        generated_names,
        name_index::{Entry, Kind, NameIndex, Phase, Scope},
        ConvertErrorFromCpp, CppEffectiveName, CppOriginalName,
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
}

impl Arity {
    fn of(fun: &FuncToConvert) -> Self {
        let declared = fun.declared_parameters();
        Self {
            required: declared.saturating_sub(fun.facts.defaulted_parameters),
            declared,
            variadic: fun.variadic,
        }
    }

    const fn accepts(self, count: usize) -> bool {
        self.required <= count && (self.variadic || count <= self.declared)
    }
}

/// What a call passing a declaration's own parameter types can tell about a
/// parameter of another declaration of the name: its type with references,
/// `const` and `mut` taken off and every integer type made its
/// [`integer_family`], as two spellings in one family may be one C++ type. `ty` is `None` where
/// the conversion does not say, and `kind` then says what it can.
#[derive(Clone)]
pub struct ParamIdentity {
    ty: Option<String>,
    kind: ParamKind,
    /// Whether it binds by reference, which a pointer passed by value does
    /// not.
    reference: bool,
    mutable_reference: bool,
    category: Category,
}

/// Which of some groups of types, between which C++ has no implicit
/// conversion but those [`ParamIdentity::may_convert_to`] allows, a
/// parameter's type is in.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Category {
    /// An arithmetic type or `bool`.
    Arithmetic,
    /// `std::string`.
    CxxString,
    FunctionPointer,
    VoidPointer,
    /// Any other type, a class or enum among them.
    Other,
}

/// Which of some kinds of type, no two of which are one C++ type, a
/// parameter's type is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ParamKind {
    /// A pointer to a function, which the wrapper casts to exactly the type
    /// declared.
    FunctionPointer,
    /// A pointer Rust spells with `c_void`.
    VoidPointer,
    /// An arithmetic type, or a class, union or enum autocxx generates.
    NoPointer,
    /// An instantiation's concrete type: as [`Self::NoPointer`], but maybe
    /// one C++ type with another instantiation's.
    Instantiation,
    /// Any type, those included.
    Unknown,
}

/// The Rust spellings of the integer types, each of which may be the same
/// C++ type as another on some target.
const INTEGER_TYPES: &[&str] = &[
    "i8",
    "i16",
    "i32",
    "i64",
    "i128",
    "isize",
    "u8",
    "u16",
    "u32",
    "u64",
    "u128",
    "usize",
    "c_char",
    "c_schar",
    "c_uchar",
    "c_short",
    "c_ushort",
    "c_int",
    "c_uint",
    "c_long",
    "c_ulong",
    "c_longlong",
    "c_ulonglong",
    "c_wchar_t",
    "c_char8_t",
    "c_char16_t",
    "c_char32_t",
];

/// The group of integer types the Rust spelling `token` names one of, no
/// two groups sharing a C++ type: `char`, `wchar_t` and the `charN_t` are each
/// their own type, and a fixed-width or `size_t`-like type is one of the
/// standard integer types of its signedness.
fn integer_family(token: &str) -> Option<&'static str> {
    Some(match token {
        "c_char" => "char",
        "c_wchar_t" => "wchar_t",
        "c_char8_t" => "char8_t",
        "c_char16_t" => "char16_t",
        "c_char32_t" => "char32_t",
        "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "c_schar" | "c_short" | "c_int"
        | "c_long" | "c_longlong" => "signed integer",
        "u8" | "u16" | "u32" | "u64" | "u128" | "usize" | "c_uchar" | "c_ushort" | "c_uint"
        | "c_ulong" | "c_ulonglong" => "unsigned integer",
        _ => return None,
    })
}

/// The classes, unions and enums autocxx generates, by whether another of
/// their names may be the same C++ type.
pub struct GeneratedTypes {
    /// Those C++ declares, each a C++ type no other name is.
    declared: HashSet<QualifiedName>,
    /// Instantiations' concrete types: two spellings of one instantiation may
    /// be given two.
    instantiations: HashSet<QualifiedName>,
}

impl GeneratedTypes {
    pub fn of<P: AnalysisPhase>(apis: &ApiVec<P>) -> Self {
        let mut types = Self {
            declared: HashSet::new(),
            instantiations: HashSet::new(),
        };
        for api in apis.iter() {
            match api {
                Api::Struct { .. } | Api::Enum { .. } | Api::ForwardDeclaration { .. } => {
                    types.declared.insert(api.name().clone());
                }
                Api::ConcreteType { .. } => {
                    types.instantiations.insert(api.name().clone());
                }
                _ => {}
            }
        }
        types
    }
}

impl ParamIdentity {
    /// The declared parameters of `fun`, `None` where one did not convert.
    pub fn of_declaration(
        fun: &FuncToConvert,
        analysis: &FnAnalysis,
        types: &GeneratedTypes,
    ) -> Option<Vec<Self>> {
        declared_params(fun, analysis).map(|params| {
            params
                .into_iter()
                .map(|param| Self::of(param, types))
                .collect()
        })
    }

    /// Whether the two are certainly different C++ types: each of a kind the
    /// conversion vouches for, and not possibly one type.
    pub fn differs_from(&self, other: &Self) -> bool {
        self.kind != ParamKind::Unknown
            && other.kind != ParamKind::Unknown
            && !(self.kind == ParamKind::Instantiation && other.kind == ParamKind::Instantiation)
            && !self.may_match(other)
    }

    fn of(param: &ArgumentAnalysis, types: &GeneratedTypes) -> Self {
        let (spelled, reference, mutable_reference) = match &param.passing {
            ParamPassing::Value(spelled) => (Some(spelled), false, false),
            ParamPassing::Reference(spelled, kind) => {
                (Some(spelled), true, matches!(kind, ReferenceKind::Mutable))
            }
            ParamPassing::Other(_) => (None, false, false),
        };
        let kind = if param.conversion.function_pointer_cpp().is_some() {
            ParamKind::FunctionPointer
        } else {
            match &param.passing {
                ParamPassing::Other(spelled) if is_void_pointer(spelled) => ParamKind::VoidPointer,
                ParamPassing::Value(spelled) | ParamPassing::Reference(spelled, _) => {
                    no_pointer_kind(spelled, types).unwrap_or(ParamKind::Unknown)
                }
                ParamPassing::Other(_) => ParamKind::Unknown,
            }
        };
        let category = match kind {
            ParamKind::FunctionPointer => Category::FunctionPointer,
            ParamKind::VoidPointer => Category::VoidPointer,
            ParamKind::NoPointer | ParamKind::Instantiation | ParamKind::Unknown => {
                spelled.map_or(Category::Other, |spelled| category_of(spelled))
            }
        };
        let ty = spelled.map(|spelled| {
            let mut tokens: Vec<&str> = Vec::new();
            for token in spelled
                .split_whitespace()
                .filter(|token| !matches!(*token, "const" | "mut"))
            {
                let Some(family) = integer_family(token) else {
                    tokens.push(token);
                    continue;
                };
                // `::std::os::raw::c_int` is in its family as `i32` is.
                while tokens.last() == Some(&"::") {
                    tokens.pop();
                    if tokens
                        .last()
                        .is_some_and(|t| t.chars().all(|c| c.is_alphanumeric() || c == '_'))
                    {
                        tokens.pop();
                    }
                }
                tokens.push(family);
            }
            tokens.join(" ")
        });
        Self {
            ty,
            kind,
            reference,
            mutable_reference,
            category,
        }
    }

    /// Whether the two may be one C++ type, but for references and `const`.
    fn may_match(&self, other: &Self) -> bool {
        match (&self.ty, &other.ty) {
            (Some(ty), Some(other)) => ty == other,
            _ => {
                self.kind == other.kind
                    || self.kind == ParamKind::Unknown
                    || other.kind == ParamKind::Unknown
            }
        }
    }
}

impl ParamIdentity {
    /// Whether an argument of this type may convert implicitly to `param`'s,
    /// as far as their categories tell: `false` only where C++ has no such
    /// conversion.
    fn may_convert_to(&self, param: &Self) -> bool {
        if self.may_match(param) {
            return true;
        }
        let to_bool = param.ty.as_deref() == Some("bool");
        match (self.category, param.category) {
            // A temporary of another type does not bind a non-`const` lvalue
            // reference.
            (Category::Arithmetic, Category::Arithmetic) => !param.mutable_reference,
            // Only a pointer converts to `bool`, and none to another number.
            (Category::FunctionPointer | Category::VoidPointer, Category::Arithmetic) => {
                to_bool && !param.mutable_reference
            }
            (
                Category::Arithmetic,
                Category::FunctionPointer | Category::VoidPointer | Category::CxxString,
            )
            | (
                Category::CxxString,
                Category::Arithmetic | Category::FunctionPointer | Category::VoidPointer,
            )
            | (Category::FunctionPointer | Category::VoidPointer, Category::CxxString)
            | (Category::VoidPointer, Category::FunctionPointer) => false,
            _ => true,
        }
    }
}

/// The [`Category`] of a parameter's Rust spelling.
fn category_of(spelled: &str) -> Category {
    let Ok(syn::Type::Path(p)) = syn::parse_str::<syn::Type>(spelled) else {
        return Category::Other;
    };
    let Some(last) = p.path.segments.last() else {
        return Category::Other;
    };
    let cpp = p
        .path
        .segments
        .first()
        .is_some_and(|first| first.ident == "root" || first.ident == "output");
    if p.qself.is_some() || !last.arguments.is_none() {
        Category::Other
    } else if last.ident == "CxxString" && !cpp {
        Category::CxxString
    } else if !cpp
        && (INTEGER_TYPES.iter().any(|integer| last.ident == integer)
            || last.ident == "bool"
            || last.ident == "f32"
            || last.ident == "f64")
    {
        Category::Arithmetic
    } else {
        Category::Other
    }
}

/// Whether `spelled` is a Rust pointer to `c_void`, or to a pointer to it.
fn is_void_pointer(spelled: &str) -> bool {
    let Ok(mut ty) = syn::parse_str::<syn::Type>(spelled) else {
        return false;
    };
    let mut pointer = false;
    while let syn::Type::Ptr(ptr) = ty {
        pointer = true;
        ty = *ptr.elem;
    }
    pointer
        && matches!(&ty, syn::Type::Path(p) if p.path.segments.last().is_some_and(|s| s.ident == "c_void"))
}

/// The kind of `spelled` where it names an arithmetic type or one of `types`.
fn no_pointer_kind(spelled: &str, types: &GeneratedTypes) -> Option<ParamKind> {
    let Ok(syn::Type::Path(p)) = syn::parse_str::<syn::Type>(spelled) else {
        return None;
    };
    if p.qself.is_some()
        || p.path
            .segments
            .iter()
            .any(|segment| !segment.arguments.is_none())
    {
        return None;
    }
    let (Some(first), Some(last)) = (p.path.segments.first(), p.path.segments.last()) else {
        return None;
    };
    // A C++ name is under `root` or `output`; a Rust one is not.
    let cpp = first.ident == "root" || first.ident == "output";
    if cpp && p.path.segments.len() < 2 {
        return None;
    }
    let arithmetic = INTEGER_TYPES.iter().any(|integer| last.ident == integer)
        || last.ident == "bool"
        || last.ident == "f32"
        || last.ident == "f64";
    let name = QualifiedName::from_type_path(&p);
    if (arithmetic && !cpp) || types.declared.contains(&name) {
        Some(ParamKind::NoPointer)
    } else if types.instantiations.contains(&name) {
        Some(ParamKind::Instantiation)
    } else {
        None
    }
}

/// The C++ signature of an analysed function, for a note.
fn signature_of(name: &ApiName, fun: &FuncToConvert, analysis: &FnAnalysis) -> Option<String> {
    declared_params(fun, analysis)?;
    let receiver = analysis
        .param_details
        .iter()
        .find_map(|param| param.self_type.as_ref().map(|(_, mutability)| *mutability));
    cpp_signature(
        &member_key(name, fun),
        &analysis.param_details,
        receiver,
        fun.facts.object.ref_qualifier,
    )
}

/// A declaration bindgen reported, as analysis left it.
struct Overload {
    api: QualifiedName,
    arity: Arity,
    /// `None` where a parameter did not convert.
    params: Option<Vec<ParamIdentity>>,
    signature: Option<String>,
    rust_name: String,
}

impl Overload {
    /// Whether a call passing `args`, of exactly the types they say, may
    /// select this instead of the declaration they are the parameters of,
    /// or be ambiguous between the two. The call reaches the other by an
    /// identity conversion at each argument, which only an identity
    /// conversion here ties, and only a reference binding of the same type
    /// better-qualified or of the other value category beats
    /// ([over.ics.rank]). So this may be selected, or tie, where every
    /// argument's type may match; and where some does not, may still make
    /// the call ambiguous by being better at an argument both bind by
    /// reference, provided it is viable at all: every argument converts to
    /// its parameter here.
    fn may_take(&self, args: &[ParamIdentity]) -> bool {
        if !self.arity.accepts(args.len()) {
            return false;
        }
        let Some(params) = &self.params else {
            return true;
        };
        // A variadic declaration's ellipsis loses to every parameter.
        if params.len() < args.len() {
            return false;
        }
        let pairs = || args.iter().zip(params.iter());
        pairs().all(|(arg, param)| arg.may_match(param))
            || (pairs()
                .any(|(arg, param)| arg.may_match(param) && arg.reference && param.reference)
                && pairs().all(|(arg, param)| arg.may_convert_to(param)))
    }
}

/// The declarations bindgen reported of each name, as analysis left them,
/// keyed as [`super::signature_check::bindgen_declaration_counts`] keys them,
/// and the classes, unions and enums autocxx generates.
struct Overloads(
    HashMap<(DeclarationScope, String), Vec<Overload>>,
    GeneratedTypes,
);

impl Overloads {
    fn new(apis: &ApiVec<FnPrePhase3>) -> Self {
        let types = GeneratedTypes::of(apis);
        let mut overloads: HashMap<_, Vec<Overload>> = HashMap::new();
        for api in apis.iter() {
            let Api::Function {
                name,
                fun,
                analysis,
            } = api
            else {
                continue;
            };
            if !(matches!(fun.provenance, Provenance::Bindgen) || is_instantiation_member(fun))
                || name.cpp_name_if_present().is_none()
            {
                continue;
            }
            overloads
                .entry((declaration_scope(name, fun), member_key(name, fun)))
                .or_default()
                .push(Overload {
                    api: name.name.clone(),
                    arity: Arity::of(fun),
                    params: ParamIdentity::of_declaration(fun, analysis, &types),
                    signature: signature_of(name, fun, analysis),
                    rust_name: analysis.rust_name.clone(),
                });
        }
        Self(overloads, types)
    }
}

/// Whether `fun` is a member a class template declares, bound on an
/// instantiation of it.
const fn is_instantiation_member(fun: &FuncToConvert) -> bool {
    matches!(
        fun.synthetic_cpp,
        Some((CppFunctionBody::InstantiationMemberCall { .. }, _))
    )
}

/// The parameters C++ declares, without bindgen's `this`.
/// Records in `names` every Rust name already given in each scope a form could
/// be bound in: methods and method stubs by class, and everything named in a
/// namespace, its modules included.
fn note_taken_names(
    names: &mut NameIndex,
    apis: &ApiVec<FnPrePhase3>,
    extra_apis: &ApiVec<NullPhase>,
) {
    names.forget_items();
    names.note_items(extra_apis.iter(), Phase::Functions);
    names.note_items(apis.iter(), Phase::Functions);
    for api in apis.iter() {
        let ns = api.name().get_namespace();
        // Each namespace is a module, whose name a note's stub would meet.
        let mut parent = Namespace::new();
        for segment in ns.iter() {
            names.give(
                &Scope::Types(parent.clone()),
                segment,
                Entry::from_cpp(Kind::Item, Phase::Functions, segment, Some(segment)),
            );
            parent = parent.push(segment.to_string());
        }
        let generated = Entry::generated(Kind::Method, Phase::Functions);
        match api {
            Api::Function { analysis, .. } => match &analysis.kind {
                FnKind::Method { impl_for, .. } | FnKind::TraitMethod { impl_for, .. } => {
                    names.give(&Scope::members_of(impl_for), &analysis.rust_name, generated);
                }
                FnKind::Function => {
                    names.give(&Scope::Values(ns.clone()), &analysis.rust_name, generated);
                }
            },
            Api::IgnoredItem {
                note: Note::Stub(ctx),
                ..
            } => {
                if let ErrorContextType::Method { self_ty, method } = ctx.get_type() {
                    names.give(
                        &Scope::Members(ns.clone(), self_ty.to_string()),
                        &method.to_string(),
                        generated,
                    );
                }
            }
            _ => {}
        }
    }
}

/// The scopes a free function's name in `ns` must be free in: the module's
/// items, its values and its modules.
fn item_scopes(ns: &Namespace) -> [Scope; 3] {
    [
        Scope::Items(ns.clone()),
        Scope::Values(ns.clone()),
        Scope::Types(ns.clone()),
    ]
}

/// Takes `rust_name` in the scope of `kind`, `false` where it was taken.
fn take_name(names: &mut NameIndex, kind: &FnKind, ns_of: &QualifiedName, rust_name: &str) -> bool {
    let entry = Entry::generated(Kind::Function, Phase::Functions);
    match kind {
        FnKind::Method { impl_for, .. } | FnKind::TraitMethod { impl_for, .. } => {
            names.give(&Scope::members_of(impl_for), rust_name, entry)
        }
        FnKind::Function => {
            let scopes = item_scopes(ns_of.get_namespace());
            if scopes.iter().any(|scope| names.is_given(scope, rust_name)) {
                return false;
            }
            let [items, values, _] = scopes;
            names.give(&items, rust_name, entry.clone());
            names.give(&values, rust_name, entry)
        }
    }
}

/// A name for a note's own item, `stem` or the first numbered form of it which
/// is free. The note is shown under the method it stands for, never under
/// this name, so a numbered one needs no note of its own.
fn item_for_note(names: &mut NameIndex, ns_of: &QualifiedName, stem: &str) -> QualifiedName {
    let [items, values, modules] = item_scopes(ns_of.get_namespace());
    let entry = Entry::generated(Kind::Note, Phase::Functions);
    let name = names.allocate_avoiding(&items, &[values, modules], stem, entry);
    QualifiedName::new(ns_of.get_namespace(), make_ident(name))
}

/// A form to analyse, with what deciding on it needs of the full function.
struct Candidate {
    name: ApiName,
    /// Whether the form leaves out everything a `callback!` directive pairs.
    without_callback: bool,
    form: Box<FuncToConvert>,
    rust_name: String,
    /// The full function's name and kind, which a note is filed under.
    full: (ApiName, FnKind),
    /// Whether the full function was refused for one of its parameters,
    /// which the form may leave out.
    full_refused: bool,
    /// Why the form is withheld, where that was settled before analysing it.
    refusal: Option<ConvertErrorFromCpp>,
    /// What deciding whether another declaration may take the form's call
    /// needs.
    overloads: OverloadQuestion,
}

/// What [`FnAnalyzer::reaching_overload`] asks about one form.
struct OverloadQuestion {
    /// Whether the function is a member imported from the base the call is
    /// made on, whose own declaration there is not another one.
    inherited: bool,
    key: (DeclarationScope, String),
    kept: usize,
    omitted: usize,
    full_rust_name: String,
    full_signature: Option<String>,
}

impl FnAnalyzer<'_> {
    /// Adds the forms of each function which leave out arguments C++ has
    /// defaults for, or the notes withholding them. Run after every other
    /// binding is named, so that the forms take no name one of those would
    /// have had.
    pub(super) fn add_omitted_argument_forms(
        &mut self,
        apis: ApiVec<FnPrePhase3>,
    ) -> ApiVec<FnPrePhase3> {
        note_taken_names(self.names, &apis, &self.extra_apis);
        let overloads = Overloads::new(&apis);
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
                let shorter = (0..fun.declared_parameters())
                    .rev()
                    .zip((0..fun.inputs.len()).rev())
                    .take(fun.facts.defaulted_parameters)
                    .enumerate();
                for (index, (kept, keep)) in shorter {
                    let omitted = index + 1;
                    let rust_name =
                        generated_names::omitted_arguments(&analysis.rust_name, omitted);
                    if !take_name(self.names, &analysis.kind, &name.name, &rust_name) {
                        fun.doc_attrs.extend(minisynize_vec(make_doc_attrs(&format!(
                            " No `{rust_name}` leaves out the {} of this function: another binding already has that name.",
                            last(omitted)
                        ))));
                        continue;
                    }
                    let scope = call
                        .1
                        .lookup_scope()
                        .unwrap_or_else(|| declaration_scope(name, fun));
                    let refusal = self
                        .omission_refusal(name, fun, analysis, omitted, &scope, &overloads)
                        .or_else(|| {
                            self.overloaded_instantiation_member(
                                &call.1, name, fun, analysis, omitted,
                            )
                        });
                    let (form_name, form) =
                        shortened(name, fun, analysis, &call, keep, omitted, &rust_name);
                    let without_callback = matches!(
                        self.callback_parts(fun, analysis, keep),
                        CallbackParts::LeftOut
                    );
                    candidates.push(Candidate {
                        name: form_name,
                        without_callback,
                        form: Box::new(form),
                        rust_name,
                        full: (name.clone(), analysis.kind.clone()),
                        full_refused: analysis.ignore_reason.is_err(),
                        refusal,
                        overloads: OverloadQuestion {
                            inherited: call.1.is_inherited(),
                            key: (scope, member_key(name, fun)),
                            kept,
                            omitted,
                            full_rust_name: analysis.rust_name.clone(),
                            full_signature: signature_of(name, fun, analysis),
                        },
                    });
                }
            }
            results.push(api);
        }
        let mut notes = Vec::new();
        let mut obeyed_by_a_form = HashSet::new();
        for candidate in candidates {
            let Candidate {
                name,
                form,
                rust_name,
                full: (full_name, full_kind),
                full_refused,
                refusal,
                overloads: question,
                without_callback,
            } = candidate;
            if !full_refused {
                if let Some(err) = refusal {
                    notes.push(note(&full_name, &full_kind, &rust_name, err, self.names));
                    continue;
                }
            }
            // A form already withheld is analysed only to see whether it keeps
            // what the full function was refused for.
            self.analysing_form_without_callback = without_callback || refusal.is_some();
            let (analysis, name) = self.analyze_foreign_fn(
                &name,
                &form,
                TypeConversionSophistication::Regular,
                Some(rust_name.clone()),
            );
            self.analysing_form_without_callback = false;
            // The full function's refusal stands for every form which keeps
            // what it was refused for. A reference it returns may borrow from
            // a parameter left out, which no directive could be checked
            // against on a function whose parameters did not all convert.
            if full_refused && (analysis.ignore_reason.is_err() || analysis.returns_reference) {
                continue;
            }
            let refusal =
                refusal.or_else(|| reaching_overload(&overloads, &question, &full_name, &analysis));
            if let Some(err) = refusal {
                notes.push(note(&full_name, &full_kind, &rust_name, err, self.names));
                continue;
            }
            if full_refused && !analysis.callback_requests.is_empty() {
                obeyed_by_a_form.insert(full_name.name.clone());
            }
            results.push(Api::Function {
                fun: form,
                analysis,
                name,
            });
        }
        // A `callback!` directive naming a function refused for a parameter
        // is obeyed by the form leaving that parameter out and taking the
        // closure, which answers to the directive itself.
        let mut results: ApiVec<FnPrePhase3> = results
            .into_iter()
            .map(|mut api| {
                if let Api::Function { name, analysis, .. } = &mut api {
                    if obeyed_by_a_form.contains(&name.name) {
                        analysis.callback_requests.clear();
                    }
                }
                api
            })
            .collect();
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
        scope: &DeclarationScope,
        overloads: &Overloads,
    ) -> Option<ConvertErrorFromCpp> {
        let full = analysis.rust_name.clone();
        let kept = fun.declared_parameters() - omitted;
        // The inputs the form keeps, receiver included.
        let keep = kept + fun.inputs.len() - fun.declared_parameters();
        // By the index `cpp_param_names` has them at, receiver included. Only
        // a function whose parameters all converted has one for each input.
        let mut omitted_params = analysis
            .param_details
            .iter()
            .enumerate()
            .filter(|(_, p)| p.is_declared())
            .skip(kept)
            .filter(|_| analysis.ignore_reason.is_ok());
        if let Some((index, _)) = omitted_params.find(|(_, param)| param.is_borrow_source) {
            return Some(ConvertErrorFromCpp::OmittedArgumentIsBorrowSource {
                full,
                parameter: parameter_name(fun, index),
                left_out: last(omitted),
            });
        }
        if let CallbackParts::Split(index) = self.callback_parts(fun, analysis, keep) {
            return Some(ConvertErrorFromCpp::OmittedArgumentIsPairedByCallback {
                full,
                parameter: parameter_name(fun, index),
                left_out: last(omitted),
            });
        }
        let key_name = member_key(name, fun);
        // Every declaration clang counts has to have been analysed, or its
        // types are unknown: the counts below are unequal and the form
        // withheld.
        let declarations = overloads
            .0
            .get(&(scope.clone(), key_name.clone()))
            .map_or(0, Vec::len);
        let unseen = match scope {
            DeclarationScope::Namespace(ns) => {
                let found = self
                    .parse_callback_results
                    .namespace_scope_name(ns, &key_name);
                found.has_other_than_functions
                    || found.in_unnamed_namespace
                    || found.declarations != declarations
            }
            DeclarationScope::Class(class) => {
                // An instantiation's declarations are its class template's.
                let class = self.instantiated_templates.get(class).unwrap_or(class);
                self.parse_callback_results
                    .member_address_facts(class, &key_name)
                    .is_none_or(|facts| facts.declarations != declarations)
                    || self.class_shares_member_name(class, &key_name)
            }
        };
        unseen.then(
            || ConvertErrorFromCpp::OmittedArgumentsReachHiddenDeclarations {
                full,
                left_out: last(omitted),
            },
        )
    }
}

impl FnAnalyzer<'_> {
    /// Why a form of a class template's member may not be called by name on
    /// the instantiation: the template declares others of its name, which the
    /// check beside the call would refuse to compile.
    fn overloaded_instantiation_member(
        &self,
        call: &Call,
        name: &ApiName,
        fun: &FuncToConvert,
        analysis: &FnAnalysis,
        omitted: usize,
    ) -> Option<ConvertErrorFromCpp> {
        let Call::Instantiation { class, .. } = call else {
            return None;
        };
        let template = self.instantiated_templates.get(class)?;
        let sole = self
            .parse_callback_results
            .member_address_facts(template, &member_key(name, fun))
            .is_some_and(|facts| facts.declarations == 1);
        (!sole).then(
            || ConvertErrorFromCpp::OmittedArgumentsOfOverloadedInstantiationMember {
                full: analysis.rust_name.clone(),
                left_out: last(omitted),
            },
        )
    }
}

/// Why another declaration of the name may take the call a form makes, if
/// one may: the form passes its first `kept` parameters, each of exactly its
/// own type.
fn reaching_overload(
    overloads: &Overloads,
    question: &OverloadQuestion,
    full_name: &ApiName,
    form_analysis: &FnAnalysis,
) -> Option<ConvertErrorFromCpp> {
    // The hidden declarations refusal has made sure every declaration of
    // the name was analysed.
    let args: Vec<ParamIdentity> = form_analysis
        .param_details
        .iter()
        .filter(|param| param.is_declared())
        .map(|param| ParamIdentity::of(param, &overloads.1))
        .collect();
    let other = overloads.0.get(&question.key)?.iter().find(|other| {
        other.api != full_name.name
                // A member imported from a base is called there, where its
                // own declaration is the one with its signature.
                && !(question.inherited
                    && other.signature.is_some()
                    && other.signature == question.full_signature)
                && other.may_take(&args)
    })?;
    let accepts = format!("which accepts {}", count_of_arguments(question.kept));
    let other = other.signature.as_ref().map_or_else(
        || format!(", bound as {}, {accepts}", other.rust_name),
        |signature| format!(", `{signature}`, {accepts}"),
    );
    let signature = question
        .full_signature
        .as_ref()
        .map_or_else(String::new, |signature| format!(" (`{signature}`)"));
    Some(ConvertErrorFromCpp::OmittedArgumentsReachAnotherOverload {
        full: question.full_rust_name.clone(),
        signature,
        other,
        left_out: last(question.omitted),
    })
}

/// How the forms of a function call it.
enum Call {
    Function,
    Method,
    /// A static member, called on `class`: the class declaring it, or for one
    /// an instantiation's derived class inherits, the instantiation.
    Static {
        class: QualifiedName,
        inherited: bool,
    },
    Constructor(Ident),
    /// A static member a using-declaration brings into `importer`, called by
    /// name there. `lookup` is the class whose declarations of the name that
    /// call may reach: the declaring base's where lookup in the importer finds
    /// those alone, otherwise the importer, whose using-declaration of the
    /// name withholds every form.
    UsingStatic {
        importer: QualifiedName,
        lookup: QualifiedName,
    },
    /// A member of a class template on an instantiation, called by name
    /// beside a check that the instantiation declares only the member of
    /// `signature` under that name.
    Instantiation {
        class: QualifiedName,
        method: CppEffectiveName,
        is_static: bool,
        signature: Box<MemberSignature>,
    },
    /// A member a class inherits, called on the receiver cast to the base
    /// declaring it, so that C++ looks the name up there; or, with
    /// `named_through`, cast to the receiver's class, whose using-declaration
    /// brings in the base's members of the name and nothing else.
    Base {
        base: QualifiedName,
        base_cpp_spelling: ClangSpelling,
        receiver_mutability: ReceiverMutability,
        named_through: Option<(QualifiedName, ClangSpelling)>,
    },
}

impl Call {
    /// The scope a call by name looks the function up in, where that is not
    /// the one it is declared in as bound.
    fn lookup_scope(&self) -> Option<DeclarationScope> {
        match self {
            Self::Base { base, .. }
            | Self::UsingStatic { lookup: base, .. }
            | Self::Static {
                class: base,
                inherited: true,
            } => Some(DeclarationScope::Class(base.clone())),
            Self::Function
            | Self::Method
            | Self::Static { .. }
            | Self::Constructor(_)
            | Self::Instantiation { .. } => None,
        }
    }

    /// Whether the call reaches a member of a base, where the function's own
    /// declaration is the one with its signature.
    const fn is_inherited(&self) -> bool {
        matches!(
            self,
            Self::Base { .. }
                | Self::UsingStatic { .. }
                | Self::Static {
                    inherited: true,
                    ..
                }
        )
    }
}

/// What the function's forms call, by name, or `None` where it has no forms:
/// it is not a function C++ declared with defaults, bound and public, which a
/// call by name reaches as it is.
fn omittable<'a>(
    name: &'a ApiName,
    fun: &FuncToConvert,
    analysis: &FnAnalysis,
) -> Option<(&'a CppOriginalName, Call)> {
    let inherited = match &fun.synthetic_cpp {
        Some((
            CppFunctionBody::BaseClassMethodCall {
                base,
                base_cpp_spelling,
                receiver_mutability,
                named_through,
                ..
            }
            | CppFunctionBody::InheritedOverloadCall {
                base,
                base_cpp_spelling,
                receiver_mutability,
                named_through,
                ..
            },
            CppFunctionKind::Method,
        )) if fun.synthesized_this_type.is_some() => Some(Call::Base {
            base: base.clone(),
            base_cpp_spelling: base_cpp_spelling.clone(),
            receiver_mutability: *receiver_mutability,
            named_through: named_through.clone(),
        }),
        _ => None,
    };
    // As bound, with the signature its analysis filled in.
    let instantiation = match (
        &fun.synthetic_cpp,
        analysis
            .cpp_wrapper
            .as_ref()
            .map(|wrapper| &wrapper.payload),
    ) {
        (
            Some((CppFunctionBody::InstantiationMemberCall { class, .. }, _)),
            Some(CppFunctionBody::InstantiationMemberCall {
                method,
                is_static,
                signature: Some(signature),
                by_name: false,
                ..
            }),
        ) if fun.self_ty.as_ref() == Some(class) => Some(Call::Instantiation {
            class: class.clone(),
            method: method.clone(),
            is_static: *is_static,
            signature: signature.clone(),
        }),
        _ => None,
    };
    let call = match (&analysis.kind, inherited, instantiation) {
        (_, None, Some(instantiation)) => instantiation,
        (
            FnKind::Method {
                impl_for,
                method_kind: MethodKind::Static,
            },
            None,
            None,
        ) if analysis.using_static.is_some() => Call::UsingStatic {
            importer: impl_for.clone(),
            lookup: analysis
                .using_static
                .as_ref()
                .filter(|import| import.alone)
                .map_or_else(|| impl_for.clone(), |import| import.base.clone()),
        },
        (
            FnKind::Method {
                method_kind:
                    MethodKind::Normal | MethodKind::Virtual(_) | MethodKind::PureVirtual(_),
                ..
            },
            Some(inherited),
            _,
        ) => inherited,
        (kind, _, _) => match kind {
            FnKind::Function => Call::Function,
            FnKind::Method {
                impl_for,
                method_kind: MethodKind::Constructor { .. },
            } => Call::Constructor(impl_for.get_final_ident()),
            FnKind::Method {
                impl_for,
                method_kind: MethodKind::Static,
            } => match &fun.synthetic_cpp {
                Some((CppFunctionBody::InstantiationMemberCall { class, .. }, _))
                    if class != impl_for =>
                {
                    Call::Static {
                        class: class.clone(),
                        inherited: true,
                    }
                }
                _ => Call::Static {
                    class: impl_for.clone(),
                    inherited: false,
                },
            },
            FnKind::Method {
                method_kind:
                    MethodKind::Normal | MethodKind::Virtual(_) | MethodKind::PureVirtual(_),
                ..
            } => Call::Method,
            FnKind::TraitMethod { .. } => return None,
        },
    };
    // A member imported from a base is bindgen's declaration in the base. A
    // class template's member is called by name only beside its own binding,
    // whose pointer to member fails to compile for an instantiation declaring
    // it otherwise.
    let declared = if matches!(call, Call::Base { .. } | Call::UsingStatic { .. }) {
        matches!(fun.provenance, Provenance::SynthesizedOther)
    } else if is_instantiation_member(fun) {
        analysis.ignore_reason.is_ok()
    } else {
        matches!(fun.provenance, Provenance::Bindgen)
            && fun.synthetic_cpp.is_none()
            && fun.synthesized_this_type.is_none()
    };
    let ordinary = declared
        && fun.facts.defaulted_parameters > 0
        && fun.add_to_trait.is_none()
        && fun.facts.conversion_target().is_none()
        && !fun.variadic
        && !fun.facts.object.explicit_object
        && !super::receiver_is_refused(fun.facts.object.is_volatile)
        && fun.facts.is_deleted.is_none()
        && matches!(
            fun.facts.special_member,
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

impl FnAnalyzer<'_> {
    /// Where the parameters a `callback!` directive pairs fall in a form of
    /// `fun` keeping the first `keep` inputs.
    fn callback_parts(
        &self,
        fun: &FuncToConvert,
        analysis: &FnAnalysis,
        keep: usize,
    ) -> CallbackParts {
        let paired: Vec<usize> = if analysis.ignore_reason.is_ok() {
            analysis
                .param_details
                .iter()
                .enumerate()
                .filter(|(_, param)| param.conversion.is_paired_by_callback_directive())
                .map(|(index, _)| index)
                .collect()
        } else {
            // The directive was not applied to a function whose parameters
            // did not all convert, so read what it names off the declaration.
            // Where it names nothing - the short form, which needs the
            // parameters' types - the form's own analysis applies it.
            self.named_by_callback_directive(fun, analysis)
                .unwrap_or_default()
        };
        match paired.iter().find(|index| **index >= keep) {
            None => CallbackParts::Kept,
            Some(_) if paired.iter().all(|index| *index >= keep) => CallbackParts::LeftOut,
            Some(index) => CallbackParts::Split(*index),
        }
    }

    /// The inputs of `fun` a `callback!` directive covering it names, by
    /// name or position, or `None` where it names them in no way the
    /// declaration alone resolves.
    fn named_by_callback_directive(
        &self,
        fun: &FuncToConvert,
        analysis: &FnAnalysis,
    ) -> Option<Vec<usize>> {
        let reach = analysis.callback_requests.first()?;
        let (_, request) = self.config.callback_requests().iter().nth(reach.request)?;
        let declared: Vec<usize> = fun
            .inputs
            .iter()
            .enumerate()
            .filter(|(_, input)| !is_this(&input.0))
            .map(|(index, _)| index)
            .collect();
        let bindgen_names: Vec<Option<String>> = fun
            .inputs
            .iter()
            .map(|input| Some(describe_arg(&input.0)))
            .collect();
        let resolve = |source: &BorrowSource| match source {
            BorrowSource::Named(name) => find_named(
                name,
                &fun.facts.cpp_param_names,
                &bindgen_names,
                declared.iter().copied(),
            ),
            BorrowSource::Position(position) => declared.get(*position).copied(),
            // The parser refuses `self` in a `callback!` directive.
            BorrowSource::Receiver => None,
        };
        let mut paired = vec![
            resolve(request.callback.as_ref()?)?,
            resolve(request.context.as_ref()?)?,
        ];
        if let Some(destroy) = &request.destroy {
            paired.push(resolve(destroy)?);
        }
        Some(paired)
    }
}

/// What a note or a doc comment calls the input at `index` of `fun`: its C++
/// name, or the one bindgen gives it where C++ gives none.
fn parameter_name(fun: &FuncToConvert, index: usize) -> String {
    // Every caller's `index` is one of `fun`'s inputs, so the name C++ or
    // bindgen gives it is always there.
    declared_parameter_name(&fun.facts.cpp_param_names, index)
        .map(str::to_string)
        .or_else(|| {
            fun.inputs
                .iter()
                .nth(index)
                .map(|input| describe_arg(&input.0))
        })
        .unwrap_or_default()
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
pub(super) fn count_of_arguments(n: usize) -> String {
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
    let callee = if fun.facts.is_call_operator() {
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
        Call::Static { class, .. }
        | Call::UsingStatic {
            importer: class, ..
        } => (
            CppFunctionBody::StaticMethodCall(
                class.get_namespace().clone(),
                class.get_final_ident(),
                callee,
            ),
            CppFunctionKind::Function,
        ),
        Call::Method => (
            CppFunctionBody::FunctionCall(ns, callee),
            CppFunctionKind::Method,
        ),
        Call::Instantiation {
            class,
            method,
            is_static,
            signature,
        } => (
            CppFunctionBody::InstantiationMemberCall {
                class: class.clone(),
                method: method.clone(),
                is_static: *is_static,
                signature: Some(signature.clone()),
                by_name: true,
                postfix: false,
            },
            if *is_static {
                CppFunctionKind::Function
            } else {
                CppFunctionKind::Method
            },
        ),
        Call::Base {
            base,
            base_cpp_spelling,
            receiver_mutability,
            named_through,
        } => (
            CppFunctionBody::BaseClassMethodCall {
                base: base.clone(),
                base_cpp_spelling: base_cpp_spelling.clone(),
                named_through: named_through.clone(),
                method: callee,
                receiver_mutability: *receiver_mutability,
            },
            CppFunctionKind::Method,
        ),
    };
    let mut form = fun.clone();
    form.inputs = fun.inputs.iter().take(keep).cloned().collect();
    form.facts.cpp_param_names.truncate(keep);
    form.function_type_params.truncate(keep);
    form.facts.defaulted_parameters = 0;
    form.omitted_argument_form_of = Some(analysis.rust_name.clone());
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
        let impl_for = match call {
            Call::Base { base, .. } => base,
            Call::Function
            | Call::Method
            | Call::Static { .. }
            | Call::UsingStatic { .. }
            | Call::Constructor(_)
            | Call::Instantiation { .. } => impl_for,
        };
        form.doc_attrs
            .extend(minisynize_vec(make_doc_attrs(&format!(
                " {} `{}` declares, whichever override the call reaches.",
                if omitted == 1 {
                    "The default is the one"
                } else {
                    "The defaults are the ones"
                },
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
    names: &mut NameIndex,
) -> Api<FnPrePhase3> {
    let (item, ctx) = match kind {
        FnKind::Method { impl_for, .. } | FnKind::TraitMethod { impl_for, .. } => (
            item_for_note(
                names,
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
        note: Note::Stub(ctx),
    }
}
