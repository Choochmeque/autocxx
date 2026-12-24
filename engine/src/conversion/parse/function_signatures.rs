// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! bindgen's `__bindgen_marker_FunctionSignature<T, "template", "qualifiers",
//! "canonical", F>` and `__bindgen_marker_FunctionPointer<T, "kind",
//! "qualifiers", "canonical", F, "written", "return", "parameter"...>`.
//!
//! bindgen puts the first on an instantiation of a class template whose only
//! template argument is a function type: `T` is what it emits for the
//! instantiation without the marker, `template` the qualified name of the class
//! template, `qualifiers` what the function type has beyond `R(Args...)`,
//! `canonical` clang's spelling of the canonical function type and `F` the
//! function type as `unsafe extern "C" fn(..) -> R`. It puts the second on a
//! pointer or reference to a function and on a pointer to member function,
//! wherever one is written: `kind` says which, `written` is the type as
//! written and the rest are the canonical C++ spellings of the function
//! type's return and parameter types. Each marker is recorded against the
//! place it was found and written back as `T`, so nothing after
//! [`read_and_strip_function_signatures`] sees one.

use crate::conversion::refusal::Note;
use std::fmt::{self, Display};

use quote::ToTokens;
use syn::{
    parse_quote,
    visit_mut::{self, VisitMut},
    Expr, GenericArgument, ItemMod, Lit, PathArguments, ReturnType, Type, TypeFnPtr,
};

use itertools::Itertools;

use crate::conversion::analysis::cv_policy::{
    self, CvPosition, CvRefusal, CvShape, Decision, Object,
};
use crate::conversion::analysis::cv_type::Cv;
use crate::conversion::calling_convention::CallingConvention as Convention;
use crate::conversion::clang_type_text::{self, AsWritten, Unparsed};
use crate::conversion::cpp_name::NamePosition;
use crate::conversion::cpp_type::{
    CppType, ExceptionSpec, FunctionType, GeneratedStyle, NamedType, Style, TemplateArg,
    Unestablished,
};
use crate::conversion::parse::CppRefQualifier;
use crate::conversion::std_kinds::StdKind;
use crate::{
    conversion::{
        access::AccessGate,
        api::{AnalysisPhase, Api, NullPhase, OpaqueTypedefReason, Provenance},
        apivec::ApiVec,
        convert_error::{ConvertErrorFromCpp, ErrorContext},
        type_helpers::{mentions_volatile, ptr_is_mut},
    },
    parse_callbacks::ParseCallbackResults,
    types::{strip_bindgen_original_suffix, Namespace, QualifiedName},
};
use indexmap::map::IndexMap as HashMap;
use indexmap::set::IndexSet as HashSet;

/// The markers' names.
const MARKER: &str = "__bindgen_marker_FunctionSignature";
const POINTER_MARKER: &str = "__bindgen_marker_FunctionPointer";

/// Where a marker was found, within the namespace [`FoundSignature::ns`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignaturePosition {
    /// Parameter `index` of the function bindgen calls `function`, counting
    /// a method's receiver.
    Parameter {
        function: String,
        index: usize,
        passing: Passing,
    },
    /// The return type of the function bindgen calls `function`.
    Return { function: String, passing: Passing },
    /// The target of the typedef bindgen calls `name`.
    Typedef { name: String },
    /// The type of field `field` of the class bindgen calls `class`.
    Field { class: String, field: String },
    /// The type of the variable bindgen calls `name`, which C++ may write to
    /// where `mutable`.
    Static { name: String, mutable: bool },
    /// Anywhere else: a template argument, inside another signature, a layout
    /// check.
    Other,
}

/// How a parameter or return holds the instantiation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Passing {
    Value,
    ConstReference,
    MutableReference,
    RValueReference,
    /// Behind a pointer, or deeper than one reference.
    Other,
}

/// A marker and where it was.
#[derive(Debug, Clone)]
pub struct FoundSignature {
    pub(crate) ns: Namespace,
    pub(crate) position: SignaturePosition,
    pub(crate) signature: FunctionSignature,
}

/// What one marker says.
#[derive(Debug, Clone)]
pub struct FunctionSignature {
    /// The qualified name of the class template, empty where bindgen could
    /// not establish one, and for a function pointer.
    pub(crate) template: String,
    /// What the function pointer marker says beyond the signature; `None`
    /// for an instantiation.
    pub(crate) pointer: Option<FunctionPointerFacts>,
    /// The canonical function type: one for `int(int)` and
    /// `int32_t(int32_t)` where `int32_t` is `int`. Empty where bindgen gave
    /// none.
    pub(crate) canonical: ReadType,
    pub(crate) shape: SignatureShape,
}

/// A C++ type clang printed, read.
#[derive(Debug, Clone)]
pub enum ReadType {
    Read(CppType),
    /// A text the model does not read, kept for the refusal which says so.
    Unread {
        text: String,
        why: Unparsed,
    },
}

impl ReadType {
    /// `text`, checked as [`clang_type_text::observe`] does, and read.
    #[track_caller]
    fn read(text: String) -> Self {
        clang_type_text::observe(&text);
        match CppType::parse_clang(&text) {
            Ok(ty) => Self::Read(ty),
            Err(why) => Self::Unread { text, why },
        }
    }

    /// The type, or the refusal of the function pointer `written` with it.
    fn ty(&self, written: &str) -> Result<&CppType, ConvertErrorFromCpp> {
        match self {
            Self::Read(ty) => Ok(ty),
            Self::Unread { text, why } => Err(ConvertErrorFromCpp::UnreadFunctionPointerType(
                written.to_string(),
                format!("the part `{text}` ({why})"),
            )),
        }
    }

    /// clang's spelling of the type.
    fn spelling(&self) -> String {
        match self {
            Self::Read(ty) => ty.render(Style::CLANG),
            Self::Unread { text, .. } => text.clone(),
        }
    }
}

/// What a function type has beyond `R(Args...)`, as a marker says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Qualifiers {
    pub(crate) variadic: bool,
    /// `None` for a `noexcept(expr)` whose value clang did not give.
    pub(crate) exception: Option<ExceptionSpec>,
    pub(crate) object_cv: Cv,
    pub(crate) ref_qualifier: CppRefQualifier,
}

impl Qualifiers {
    /// The qualifiers bindgen writes as `words`: `None` where one is none
    /// of `variadic`, `noexcept`, `noexcept(computed)`, `const`, `volatile`,
    /// `&` and `&&`.
    fn read(words: &str) -> Option<Self> {
        let mut qualifiers = Self {
            variadic: false,
            exception: Some(ExceptionSpec::None),
            object_cv: Cv::default(),
            ref_qualifier: CppRefQualifier::None,
        };
        for word in words.split_whitespace() {
            match word {
                "variadic" => qualifiers.variadic = true,
                "noexcept" => qualifiers.exception = Some(ExceptionSpec::Noexcept),
                "noexcept(computed)" => qualifiers.exception = None,
                "const" => qualifiers.object_cv.is_const = true,
                "volatile" => qualifiers.object_cv.is_volatile = true,
                "&" => qualifiers.ref_qualifier = CppRefQualifier::LValue,
                "&&" => qualifiers.ref_qualifier = CppRefQualifier::RValue,
                _ => return None,
            }
        }
        Some(qualifiers)
    }

    /// The qualifiers of the object a member function is called on, as
    /// bindgen writes them: `const &`. Empty for none.
    fn object_words(self) -> String {
        let cv = [
            (self.object_cv.is_const, "const"),
            (self.object_cv.is_volatile, "volatile"),
        ];
        let reference = match self.ref_qualifier {
            CppRefQualifier::None => None,
            CppRefQualifier::LValue => Some("&"),
            CppRefQualifier::RValue => Some("&&"),
        };
        cv.into_iter()
            .filter_map(|(present, word)| present.then_some(word))
            .chain(reference)
            .join(" ")
    }
}

/// A pointer or reference to a function, or a pointer to member function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FunctionPointerKind {
    Pointer,
    Reference,
    RValueReference,
    MemberPointer,
}

/// What the function pointer marker says of the pointer.
#[derive(Debug, Clone)]
pub struct FunctionPointerFacts {
    pub(crate) kind: FunctionPointerKind,
    /// The function type's qualifiers, with its exception specification,
    /// which from C++17 is part of the pointer's type, settled where it can
    /// be.
    pub(crate) qualifiers: Qualifiers,
    /// The type as written, for messages and documentation.
    pub(crate) written: String,
    /// bindgen's function type, with every alias resolved.
    pub(crate) function: Type,
    /// The canonical return type and parameter types.
    pub(crate) ret: ReadType,
    pub(crate) params: Vec<ReadType>,
}

impl FunctionPointerFacts {
    /// The function type.
    ///
    /// # Errors
    ///
    /// Where a part was not read, or the exception specification is a
    /// `noexcept(expr)` clang gave no value for.
    fn function_type(&self) -> Result<FunctionType, ConvertErrorFromCpp> {
        let exception = self.qualifiers.exception.ok_or_else(|| {
            ConvertErrorFromCpp::UnreadFunctionPointerType(
                self.written.clone(),
                "a `noexcept(expr)` whose value clang did not give".to_string(),
            )
        })?;
        Ok(FunctionType {
            ret: self.ret.ty(&self.written)?.clone(),
            params: self
                .params
                .iter()
                .map(|param| param.ty(&self.written).cloned())
                .collect::<Result<_, _>>()?,
            variadic: self.qualifiers.variadic,
            object_cv: self.qualifiers.object_cv,
            ref_qualifier: self.qualifiers.ref_qualifier,
            exception,
            calling_convention: match &self.function {
                Type::FnPtr(TypeFnPtr { abi: Some(abi), .. }) => Convention::from_abi(abi),
                _ => Convention::Default,
            },
        })
    }

    /// `R (*)(Args...)`, with `noexcept` where the function type has it:
    /// before C++17 an exception specification is allowed there and
    /// ignored by the type system, from C++17 it is part of the type.
    ///
    /// # Errors
    ///
    /// As [`Self::function_type`], and where a part has no spelling C++
    /// accepts outside its scope.
    pub(crate) fn cpp_type(&self) -> Result<String, ConvertErrorFromCpp> {
        let function = CppType::Function(Box::new(self.function_type()?));
        // Written as clang spells it, which names no type generated C++
        // could not.
        if function
            .try_render(GeneratedStyle::generated(NamePosition::Type))
            .is_err()
        {
            return Err(ConvertErrorFromCpp::UnspellableFunctionPointer(
                self.written.clone(),
            ));
        }
        Ok(function.pointer().render(Style::CLANG))
    }

    /// Makes the function type one which may throw.
    pub(crate) fn make_potentially_throwing(&mut self) {
        self.qualifiers.exception = Some(ExceptionSpec::None);
    }
}

/// Whether `reason` is how a `std::function` itself is refused, which
/// depends on how its standard library spells it: an opaque blob where the
/// library hides it behind reserved names (libc++, libstdc++), or refused by
/// name where bindgen keeps it as a named class (MSVC's library). Which one
/// it is says nothing more: [`FunctionSignature::is_closure_target`] decides
/// that a typedef names a `std::function`.
const fn is_std_function_refusal(reason: &ConvertErrorFromCpp) -> bool {
    matches!(
        reason,
        ConvertErrorFromCpp::BindgenOpaqueBlob(_) | ConvertErrorFromCpp::UnsupportedStdFunction
    )
}

impl FunctionSignature {
    /// Whether this instantiation is one a Rust closure can stand in for:
    /// `std::function`, and no other template over a function type.
    pub(crate) fn is_closure_target(&self) -> bool {
        StdKind::of_spelling(&self.template) == Some(StdKind::Function) && self.pointer.is_none()
    }

    /// Whether this is a pointer to a function, the one kind of
    /// [`FunctionPointerKind`] a Rust function or closure can stand in for.
    pub(crate) fn is_function_pointer(&self) -> bool {
        self.pointer
            .as_ref()
            .is_some_and(|p| p.kind == FunctionPointerKind::Pointer)
    }

    /// The same for two `std::function`s, or function pointers, of one
    /// canonical function type, whose function value type they share; `None`
    /// for any other.
    pub(crate) fn identity(&self) -> Option<String> {
        match &self.shape {
            SignatureShape::Supported { .. }
                if (self.is_closure_target() || self.is_function_pointer())
                    && !self.canonical.spelling().is_empty() =>
            {
                Some(self.canonical_key())
            }
            SignatureShape::Supported { params, ret } if self.is_closure_target() => Some(format!(
                "{} -> {}",
                params
                    .iter()
                    .map(|param| param.ty.to_token_stream().to_string())
                    .join(", "),
                ret.as_ref()
                    .map(|ret| ret.ty.to_token_stream().to_string())
                    .unwrap_or_default()
            )),
            _ => None,
        }
    }

    /// Whether a parameter or the return type of the canonical function type
    /// has a `__restrict` beneath its top level: see [`buried_restrict`].
    pub(crate) fn has_buried_restrict(&self) -> bool {
        matches!(&self.canonical, ReadType::Read(CppType::Function(function))
            if buried_restrict(function).is_some())
    }

    /// The canonical function type, a function pointer's without its
    /// `noexcept`: the function value of a function pointer's signature is
    /// one `std::function` of the type without its exception specification.
    /// A text the model does not read is its own key.
    fn canonical_key(&self) -> String {
        let pointer = self.pointer.is_some();
        if let ReadType::Read(CppType::Function(function)) = &self.canonical {
            let mut function = function.clone();
            if pointer && function.exception == ExceptionSpec::Noexcept {
                function.exception = ExceptionSpec::None;
            }
            return CppType::Function(function).render(Style::CLANG);
        }
        let text = self.canonical.spelling();
        match text.strip_suffix(" noexcept") {
            Some(plain) if pointer => plain.to_string(),
            _ => text,
        }
    }
}

/// The function type, split into what a closure would take and return, or
/// why it cannot be.
#[derive(Debug, Clone)]
pub enum SignatureShape {
    Supported {
        params: Vec<SignatureType>,
        /// `None` for `void`.
        ret: Option<Box<SignatureType>>,
    },
    Unsupported(UnsupportedSignature),
}

/// One parameter or the return type of a supported signature, as bindgen
/// rendered it.
#[derive(Debug, Clone)]
pub struct SignatureType {
    pub(crate) kind: SignatureTypeKind,
    pub(crate) ty: Type,
}

impl Display for SignatureType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} {}", self.kind, self.ty.to_token_stream())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureTypeKind {
    /// `bool`, an integer or a floating-point type.
    Scalar,
    /// A raw pointer.
    Pointer,
    /// A `const` lvalue reference.
    ConstReference,
    /// A non-`const` lvalue reference, which only a function pointer's raw
    /// form passes on, as a raw pointer.
    MutableReference,
    /// A named type by value, which only an enum holding every value of its
    /// underlying type may be: the analysis, which knows the names, decides.
    Named,
}

/// Why a signature is out of reach of a closure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnsupportedSignature {
    CVariadic,
    Noexcept,
    /// A `noexcept(expr)` whose value bindgen could not say.
    ComputedNoexcept,
    /// The calling convention bindgen wrote, other than the default `C` one.
    CallingConvention(String),
    /// Plain `char` by value, which a function pointer cannot take or return:
    /// whether it is signed is a compiler option Rust cannot see, and the
    /// caller widens it to a register by that answer.
    CharByValueParameter(usize),
    CharByValueReturn,
    /// bindgen's Rust function type has parameters the C++ one does not.
    MisreadParameters,
    QualifiedFunctionType(String),
    NestedFunction,
    ClassByValueParameter(usize),
    ClassByValueReturn,
    ReferenceReturn,
    MutableReferenceParameter(usize),
    RValueReferenceParameter(usize),
    OtherParameter(usize),
    ReferenceToOtherParameter(usize),
    OtherReturn,
    /// A `volatile` the closure's types cannot carry. See
    /// [`uncarried_volatile`].
    VolatileParameter(usize),
    VolatileReturn,
    /// A part the Rust types cannot carry, as clang spells it. See
    /// [`uncarried_part`].
    UncarriedParameter(usize, String),
    UncarriedReturn(String),
}

impl Display for UnsupportedSignature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CVariadic => write!(f, "the function type is C-variadic"),
            Self::Noexcept => write!(f, "the function type is noexcept"),
            Self::ComputedNoexcept => write!(
                f,
                "the function type's exception specification is a noexcept(expr) whose value \
                 autocxx cannot read, so it cannot write the type exactly; spell it noexcept, \
                 or leave it out"
            ),
            Self::CallingConvention(abi) => write!(
                f,
                "the function type has the calling convention `{abi}`, not the default one"
            ),
            Self::CharByValueParameter(i) => write!(
                f,
                "parameter {} is a plain `char` by value, whose signedness is a compiler \
                 option Rust cannot see; `signed char`, `unsigned char` and pointers to \
                 `char` are supported",
                i + 1
            ),
            Self::MisreadParameters => write!(
                f,
                "bindgen read the function type with the parameters of the function returning \
                 it, as it may for one written out in a return type; name the function pointer \
                 type with a typedef or using alias instead"
            ),
            Self::CharByValueReturn => write!(
                f,
                "it returns a plain `char` by value, whose signedness is a compiler option \
                 Rust cannot see; `signed char` and `unsigned char` are supported"
            ),
            Self::QualifiedFunctionType(q) => {
                write!(f, "the function type is qualified ({q})")
            }
            Self::NestedFunction => write!(
                f,
                "the function type takes or returns another instantiation over a function \
                 type or a function pointer, or a pointer to either"
            ),
            Self::ClassByValueParameter(i) => write!(
                f,
                "parameter {} takes a class or enum by value, and only an enum which holds \
                 every value of its type crosses that way: a class may be passed differently \
                 by a C caller and a C++ one, by invisible reference where it is not trivially \
                 copyable and on Windows even where it is, if it has a constructor or a base",
                i + 1
            ),
            Self::ClassByValueReturn => write!(
                f,
                "it returns a class or enum by value, and only an enum which holds every value \
                 of its type crosses that way: a class may be returned differently to a C \
                 caller and a C++ one, through a hidden pointer where it is not trivially \
                 copyable and on Windows even where it is, if it has a constructor or a base"
            ),
            Self::ReferenceReturn => write!(f, "it returns a reference"),
            Self::MutableReferenceParameter(i) => {
                write!(f, "parameter {} is a non-const reference", i + 1)
            }
            Self::RValueReferenceParameter(i) => {
                write!(f, "parameter {} is an rvalue reference", i + 1)
            }
            Self::OtherParameter(i) => write!(f, "parameter {} has an unsupported type", i + 1),
            Self::ReferenceToOtherParameter(i) => {
                write!(f, "parameter {} refers to an unsupported type", i + 1)
            }
            Self::OtherReturn => write!(f, "it returns an unsupported type"),
            Self::VolatileParameter(i) => write!(f, "parameter {} {VOLATILE_REASON}", i + 1),
            Self::VolatileReturn => {
                write!(f, "its return type {VOLATILE_REASON}")
            }
            Self::UncarriedParameter(i, part) => {
                write!(f, "parameter {} has `{part}`, {UNCARRIED_REASON}", i + 1)
            }
            Self::UncarriedReturn(part) => {
                write!(f, "its return type has `{part}`, {UNCARRIED_REASON}")
            }
        }
    }
}

impl Display for FoundSignature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let canonical;
        let template = match &self.signature.pointer {
            Some(pointer) => {
                canonical = format!(
                    "{} ({})",
                    pointer.written,
                    self.signature.canonical.spelling()
                );
                &canonical
            }
            None if self.signature.template.is_empty() => "an unnamed template",
            None => &self.signature.template,
        };
        write!(f, "{template} at ")?;
        let named = |name: &str| self.ns.name_of(name);
        match &self.position {
            SignaturePosition::Parameter {
                function,
                index,
                passing,
            } => write!(
                f,
                "parameter {index} of {} ({passing:?})",
                named(function).written()
            )?,
            SignaturePosition::Return { function, passing } => {
                write!(
                    f,
                    "the return of {} ({passing:?})",
                    named(function).written()
                )?;
            }
            SignaturePosition::Typedef { name } => write!(f, "typedef {}", named(name).written())?,
            SignaturePosition::Field { class, field } => {
                write!(f, "field {}", named(class).member(field).written())?;
            }
            SignaturePosition::Static { name, .. } => {
                write!(f, "variable {}", named(name).written())?;
            }
            SignaturePosition::Other => write!(f, "another position in {}", self.ns)?,
        }
        if !self.signature.is_closure_target() && !self.signature.is_function_pointer() {
            write!(f, ", not a closure target")?;
        }
        match &self.signature.shape {
            SignatureShape::Supported { params, ret } => {
                write!(f, ": (")?;
                for (i, param) in params.iter().enumerate() {
                    let sep = if i == 0 { "" } else { ", " };
                    write!(f, "{sep}{param}")?;
                }
                match ret {
                    Some(ret) => write!(f, ") -> {ret}"),
                    None => write!(f, ")"),
                }
            }
            SignatureShape::Unsupported(reason) => write!(f, ": unsupported, {reason}"),
        }
    }
}

/// A parameter whose type is an instantiation over a function type, and how
/// it is passed.
#[derive(Debug, Clone)]
pub struct ParamSignature {
    pub(crate) signature: FunctionSignature,
    pub(crate) passing: Passing,
    /// Whether the parameter is passed a function value C++ made rather than
    /// a closure: set only on the second entry point a function taking a
    /// closure gets.
    pub(crate) function_value: bool,
    /// Whether a function pointer is passed as a non-null
    /// `unsafe extern "C" fn(..)` rather than an `Option` of one: set only on
    /// the parameter of a function value type's `from_function_pointer`.
    pub(crate) non_null: bool,
}

/// Every marker found in one bindgen mod.
pub struct FunctionSignatures(
    Vec<FoundSignature>,
    /// Each field which is a pointer to data member, by namespace, class and
    /// field.
    Vec<(Namespace, String, String)>,
    /// Each typedef of a pointer to data member, by namespace and name.
    Vec<(Namespace, String)>,
);

impl FunctionSignatures {
    /// Each function bindgen declared, with the signature each of its
    /// parameters carries: one recorded at the parameter itself, or at the
    /// target of the typedef the parameter names, by value or through a
    /// reference.
    pub(crate) fn annotate(&self, apis: ApiVec<NullPhase>) -> ApiVec<NullPhase> {
        if self.0.is_empty() {
            return apis;
        }
        apis.into_iter()
            .map(|api| match api {
                Api::Function {
                    name,
                    mut fun,
                    analysis,
                } if matches!(fun.provenance, Provenance::Bindgen) => {
                    let ns = name.name.get_namespace();
                    let ident = fun.ident.to_string();
                    let params: Vec<_> = fun
                        .inputs
                        .iter()
                        .enumerate()
                        .map(|(index, input)| match &input.0 {
                            syn::FnArg::Typed(pt) => self.for_parameter(ns, &ident, index, &pt.ty),
                            syn::FnArg::Receiver(_) => None,
                        })
                        .collect();
                    if params.iter().any(Option::is_some) {
                        fun.function_type_params = params;
                    }
                    if let syn::ReturnType::Type(_, ty) = &*fun.output {
                        fun.function_type_return = self.for_return(ns, &ident, ty);
                    }
                    Api::Function {
                        name,
                        fun,
                        analysis,
                    }
                }
                other => other,
            })
            .collect()
    }

    /// The function value types named rather than made up: each `concrete!`
    /// directive's in `directives`, then each typedef of a `std::function`
    /// whose signature none of those has, the first declared winning. Such
    /// a typedef was an opaque stand-in, to be referred to and never owned,
    /// for what bindgen wrote as a blob (libc++, libstdc++) or as the named
    /// `std::function` autocxx refuses (MSVC's library); it becomes ownable here,
    /// so that it is the function value type of its signature under the name
    /// it had. A typedef declared in a class is one too: see
    /// [`Self::class_scope_stand_in`].
    pub(crate) fn adopt_typedefs<P: AnalysisPhase>(
        &self,
        apis: ApiVec<P>,
        directives: Vec<(QualifiedName, FunctionSignature)>,
        callback_results: &ParseCallbackResults,
    ) -> (ApiVec<P>, Vec<(QualifiedName, FunctionSignature)>) {
        let mut taken: HashSet<String> = directives
            .iter()
            .filter_map(|(_, signature)| signature.identity())
            .collect();
        let mut named = directives;
        let apis = apis
            .into_iter()
            .map(|api| self.class_scope_stand_in(api, callback_results))
            .map(|api| match api {
                Api::OpaqueTypedef {
                    name,
                    forward_declaration: true,
                    reason: Some(reason),
                } => {
                    let adopted = is_std_function_refusal(&reason.reason)
                        .then(|| {
                            self.at_typedef(name.name.get_namespace(), name.name.get_final_item())
                        })
                        .flatten()
                        .filter(|signature| {
                            signature
                                .identity()
                                .is_some_and(|identity| taken.insert(identity))
                        });
                    match adopted {
                        Some(signature) => {
                            named.push((name.name.clone(), signature.clone()));
                            Api::OpaqueTypedef {
                                name,
                                forward_declaration: false,
                                reason: None,
                            }
                        }
                        None => Api::OpaqueTypedef {
                            name,
                            forward_declaration: true,
                            reason: Some(reason),
                        },
                    }
                }
                other => other,
            })
            .collect();
        (apis, named)
    }

    /// A typedef of a `std::function` declared in a class as the opaque
    /// stand-in one declared in a namespace is. Earlier phases refuse it
    /// where bindgen wrote a blob (libc++, libstdc++), unable to tell whether
    /// a nested opaque type is abstract; one carrying this marker names a
    /// `std::function`, which is not. Where bindgen named `std::function`
    /// (MSVC's library) it already is a stand-in. Either way, one generated
    /// C++ cannot name is refused, saying so.
    fn class_scope_stand_in<P: AnalysisPhase>(
        &self,
        api: Api<P>,
        callback_results: &ParseCallbackResults,
    ) -> Api<P> {
        let is_function = |name: &QualifiedName| {
            self.at_typedef(name.get_namespace(), name.get_final_item())
                .is_some_and(FunctionSignature::is_closure_target)
        };
        let out_of_reach =
            |name: &QualifiedName| !AccessGate::new(callback_results).type_reach(name).anyone();
        let (name, err, note) = match api {
            Api::OpaqueTypedef {
                name,
                forward_declaration: true,
                reason: Some(reason),
            } if name.cpp_name().is_nested()
                && is_std_function_refusal(&reason.reason)
                && is_function(&name.name)
                && out_of_reach(&name.name) =>
            {
                let note = Note::Stub(ErrorContext::new_for_item(name.name.get_final_ident()));
                return Api::IgnoredItem {
                    name,
                    err: ConvertErrorFromCpp::NonPublicNestedType,
                    note,
                };
            }
            Api::IgnoredItem { name, err, note } => (name, err, note),
            other => return other,
        };
        let reason = match err {
            ConvertErrorFromCpp::BindgenOpaqueBlob(_) => err.clone(),
            ConvertErrorFromCpp::NestedOpaqueTypedef => ConvertErrorFromCpp::UnsupportedStdFunction,
            _ => return Api::IgnoredItem { name, err, note },
        };
        if !name.cpp_name().is_nested() || !is_function(&name.name) {
            return Api::IgnoredItem { name, err, note };
        }
        if out_of_reach(&name.name) {
            return Api::IgnoredItem {
                name,
                err: ConvertErrorFromCpp::NonPublicNestedType,
                note,
            };
        }
        Api::OpaqueTypedef {
            reason: Some(OpaqueTypedefReason {
                culprit: name.name.clone(),
                reason: Box::new(reason),
            }),
            name,
            forward_declaration: true,
        }
    }

    /// Each typedef of a pointer to data member refused, its declaration in
    /// the bindgen mod being the object pointer bindgen writes for one.
    pub(crate) fn refuse_data_member_pointer_typedefs(
        &self,
        apis: ApiVec<NullPhase>,
    ) -> ApiVec<NullPhase> {
        if self.2.is_empty() {
            return apis;
        }
        apis.into_iter()
            .map(|api| match api {
                Api::Typedef { name, .. }
                    if self.2.iter().any(|(ns, typedef)| {
                        ns == name.name.get_namespace() && typedef == name.name.get_final_item()
                    }) =>
                {
                    let note = Note::Stub(ErrorContext::new_for_item(name.name.get_final_ident()));
                    Api::IgnoredItem {
                        name,
                        err: ConvertErrorFromCpp::DataMemberPointer,
                        note,
                    }
                }
                other => other,
            })
            .collect()
    }

    /// Whether field `field` of the class bindgen calls `class` in `ns` is a
    /// pointer to data member, which bindgen wrote as the blob it now is.
    pub(crate) fn is_data_member_pointer_field(
        &self,
        ns: &Namespace,
        class: &str,
        field: &str,
    ) -> bool {
        self.1
            .iter()
            .any(|(n, c, f)| n == ns && c == class && f == field)
    }

    /// The function pointer recorded at field `field` of the class bindgen
    /// calls `class` in `ns`, if one was.
    pub(crate) fn at_field(
        &self,
        ns: &Namespace,
        class: &str,
        field: &str,
    ) -> Option<ParamSignature> {
        self.0.iter().find_map(|found| match &found.position {
            SignaturePosition::Field { class: c, field: f }
                if &found.ns == ns
                    && c == class
                    && f == field
                    && found.signature.pointer.is_some() =>
            {
                Some(ParamSignature {
                    signature: found.signature.clone(),
                    passing: Passing::Value,
                    function_value: false,
                    non_null: false,
                })
            }
            _ => None,
        })
    }

    /// Every function pointer recorded at a field, with its class and
    /// field.
    pub(crate) fn function_pointer_fields(
        &self,
    ) -> impl Iterator<Item = (QualifiedName, &str, &FunctionSignature)> {
        self.0.iter().filter_map(|found| match &found.position {
            SignaturePosition::Field { class, field } if found.signature.pointer.is_some() => {
                Some((
                    QualifiedName::new(&found.ns, crate::types::make_ident(class)),
                    field.as_str(),
                    &found.signature,
                ))
            }
            _ => None,
        })
    }

    /// The function pointer recorded at the variable `name` in `ns`, and
    /// whether C++ may write to the variable, if one was.
    pub(crate) fn at_static(
        &self,
        ns: &Namespace,
        name: &str,
    ) -> Option<(&FunctionSignature, bool)> {
        self.0.iter().find_map(|found| match &found.position {
            SignaturePosition::Static { name: n, mutable }
                if &found.ns == ns && n == name && found.signature.pointer.is_some() =>
            {
                Some((&found.signature, *mutable))
            }
            _ => None,
        })
    }

    /// The signature recorded at the typedef `name` in `ns`, if one was.
    pub(crate) fn at_typedef(&self, ns: &Namespace, name: &str) -> Option<&FunctionSignature> {
        self.0.iter().find_map(|found| match &found.position {
            SignaturePosition::Typedef { name: n } if &found.ns == ns && n == name => {
                Some(&found.signature)
            }
            _ => None,
        })
    }

    fn for_parameter(
        &self,
        ns: &Namespace,
        function: &str,
        index: usize,
        ty: &Type,
    ) -> Option<ParamSignature> {
        self.0
            .iter()
            .find_map(|found| match &found.position {
                SignaturePosition::Parameter {
                    function: f,
                    index: i,
                    passing,
                } if &found.ns == ns
                    && *i == index
                    && strip_bindgen_original_suffix(f) == function =>
                {
                    Some(ParamSignature {
                        signature: found.signature.clone(),
                        passing: *passing,
                        function_value: false,
                        non_null: false,
                    })
                }
                _ => None,
            })
            .or_else(|| self.through_typedef(ty))
    }

    fn for_return(&self, ns: &Namespace, function: &str, ty: &Type) -> Option<ParamSignature> {
        self.0
            .iter()
            .find_map(|found| match &found.position {
                SignaturePosition::Return {
                    function: f,
                    passing,
                } if &found.ns == ns && strip_bindgen_original_suffix(f) == function => {
                    Some(ParamSignature {
                        signature: found.signature.clone(),
                        passing: *passing,
                        function_value: false,
                        non_null: false,
                    })
                }
                _ => None,
            })
            .or_else(|| self.through_typedef(ty))
    }

    /// The signature recorded at the typedef `ty` names, directly or through a
    /// reference.
    fn through_typedef(&self, ty: &Type) -> Option<ParamSignature> {
        let (path, passing) = match generic_argument(ty, "__bindgen_marker_Reference") {
            Some(Type::Ptr(ptr)) => (
                generic_argument(&ptr.elem, "__bindgen_marker_Const").unwrap_or(&ptr.elem),
                if ptr_is_mut(&ptr.mutability) {
                    Passing::MutableReference
                } else {
                    Passing::ConstReference
                },
            ),
            Some(_) => return None,
            None => match generic_argument(ty, "__bindgen_marker_RValueReference") {
                Some(Type::Ptr(ptr)) => (&*ptr.elem, Passing::RValueReference),
                Some(_) => return None,
                None => (ty, Passing::Value),
            },
        };
        let Type::Path(path) = path else { return None };
        if path.qself.is_some() {
            return None;
        }
        let mut segments: Vec<String> = path
            .path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect();
        if segments.first().map(String::as_str) != Some("root") {
            return None;
        }
        let name = segments.pop()?;
        let ns = segments
            .into_iter()
            .skip(1)
            .fold(Namespace::new(), |ns, segment| ns.push(segment));
        self.0.iter().find_map(|found| match &found.position {
            SignaturePosition::Typedef { name: n } if found.ns == ns && *n == name => {
                Some(ParamSignature {
                    signature: found.signature.clone(),
                    passing,
                    function_value: false,
                    non_null: false,
                })
            }
            _ => None,
        })
    }
}

/// Every marker in `module`, each replaced by what bindgen emits without it.
/// `noexcept_in_type` says whether the headers were parsed as C++17 or later,
/// where an exception specification is part of a function's type.
pub fn read_and_strip_function_signatures(
    module: &mut ItemMod,
    noexcept_in_type: bool,
) -> FunctionSignatures {
    let mut strip = Strip {
        noexcept_in_type,
        mods: Vec::new(),
        position: Vec::new(),
        found: Vec::new(),
        functions: Vec::new(),
        aliases: HashMap::new(),
        data_member_fields: Vec::new(),
        data_member_typedefs: HashMap::new(),
    };
    strip.visit_item_mod_mut(module);
    // Shaped once every alias is known: bindgen names an alias in a function
    // type as it was written, and its target is what decides the part's kind.
    for (found, (qualifiers, function)) in strip.found.iter_mut().zip(&strip.functions) {
        let mut function = function.clone();
        ResolveAliases(&strip.aliases).visit_type_mut(&mut function);
        if let Some(pointer) = &mut found.signature.pointer {
            pointer.function = function.clone();
        }
        found.signature.shape = shape_with_facts(
            *qualifiers,
            &function,
            &found.signature.canonical,
            found.signature.pointer.as_ref(),
        );
    }
    for found in &strip.found {
        log::info!("Function signature: {found}");
    }
    let found_after_strip = std::mem::take(&mut strip.found);
    // A field naming a typedef of a pointer to data member names what the
    // typedef is, which is refused as a binding of its own.
    let mut typedef_fields = Vec::new();
    UnaliasDataMemberFields {
        typedefs: &strip.data_member_typedefs,
        mods: Vec::new(),
        fields: &mut typedef_fields,
    }
    .visit_item_mod_mut(module);
    let mut data_member_fields = strip.data_member_fields;
    data_member_fields.extend(typedef_fields);
    let data_member_typedefs = strip
        .data_member_typedefs
        .into_keys()
        .filter_map(|path| {
            let mut segments: Vec<String> = path.split("::").map(str::to_string).collect();
            let name = segments.pop()?;
            let ns = segments
                .into_iter()
                .skip(1)
                .fold(Namespace::new(), |ns, segment| ns.push(segment));
            Some((ns, name))
        })
        .collect();
    FunctionSignatures(found_after_strip, data_member_fields, data_member_typedefs)
}

/// The parts of a marker: the type it stands for, the template, the
/// qualifiers, the canonical function type and bindgen's function type,
/// and for a function pointer what its marker says beyond those.
struct MarkerParts {
    inner: Type,
    template: String,
    qualifiers: Qualifiers,
    canonical: ReadType,
    function: Type,
    pointer: Option<FunctionPointerFacts>,
}

impl MarkerParts {
    fn signature(&self) -> FunctionSignature {
        FunctionSignature {
            template: self.template.clone(),
            canonical: self.canonical.clone(),
            shape: shape_with_facts(
                self.qualifiers,
                &self.function,
                &self.canonical,
                self.pointer.as_ref(),
            ),
            pointer: self.pointer.clone(),
        }
    }
}

/// A function pointer's exception specification, `exception` as its
/// qualifiers say, with a `noexcept(computed)` settled where it can be.
/// From C++17 bindgen reads the canonical type, which carries an evaluated
/// specification, so one it could not read is a `noexcept(false)`. Before
/// C++17 only a literal `noexcept(true)` or `noexcept(false)` in `written`,
/// the function pointer type as written, says.
fn settle_noexcept(
    exception: Option<ExceptionSpec>,
    written: &str,
    noexcept_in_type: bool,
) -> Option<ExceptionSpec> {
    // Spelled `noexcept(false)`, not left out: the two are one type, and
    // clang warns where a declaration and a pointer to it differ in how
    // they wrote it.
    if exception.is_some() || noexcept_in_type {
        return exception.or(Some(ExceptionSpec::NoexceptFalse));
    }
    match clang_type_text::written_noexcept_literal(written) {
        Some(ExceptionSpec::NoexceptFalse) => Some(ExceptionSpec::NoexceptFalse),
        Some(ExceptionSpec::NoexceptTrue) => Some(ExceptionSpec::Noexcept),
        Some(ExceptionSpec::None | ExceptionSpec::Noexcept | ExceptionSpec::ThrowNothing)
        | None => None,
    }
}

/// [`shape_of`], for a function pointer only where bindgen's function type
/// has as many parameters as C++'s, only where no part of `canonical` is
/// one [`uncarried_part`] finds, and for an instantiation only where none
/// has a `__restrict` [`buried_restrict`] finds. A function pointer crosses
/// as the `void*` it is, cast back to its own type.
fn shape_with_facts(
    qualifiers: Qualifiers,
    function: &Type,
    canonical: &ReadType,
    pointer: Option<&FunctionPointerFacts>,
) -> SignatureShape {
    let shape = match (pointer, function) {
        // bindgen may read a function type written out in a return type with
        // the parameters of the function returning it, receiver and all.
        (Some(pointer), Type::FnPtr(function)) if function.inputs.len() != pointer.params.len() => {
            SignatureShape::Unsupported(UnsupportedSignature::MisreadParameters)
        }
        _ => shape_of(qualifiers, function, pointer.is_some()),
    };
    let (SignatureShape::Supported { .. }, ReadType::Read(CppType::Function(canonical))) =
        (&shape, canonical)
    else {
        return shape;
    };
    let reason = first_part(canonical, uncarried_part).or_else(|| {
        pointer
            .is_none()
            .then(|| buried_restrict(canonical))
            .flatten()
    });
    reason.map_or(shape, SignatureShape::Unsupported)
}

/// The first parameter or return type of `function` in which `find` finds a
/// part, naming that part.
fn first_part(
    function: &FunctionType,
    find: fn(&CppType) -> Option<&CppType>,
) -> Option<UnsupportedSignature> {
    let part = |ty| find(ty).map(|part| part.render(Style::CLANG));
    (function.params.iter().enumerate())
        .find_map(|(index, param)| {
            part(param).map(|part| UnsupportedSignature::UncarriedParameter(index, part))
        })
        .or_else(|| part(&function.ret).map(UnsupportedSignature::UncarriedReturn))
}

/// The first parameter or return type of `function` with a part
/// [`buried_restrict_part`] finds.
fn buried_restrict(function: &FunctionType) -> Option<UnsupportedSignature> {
    first_part(function, buried_restrict_part)
}

/// The outermost part beneath the top level of `ty`, a parameter or return
/// type, which is qualified `__restrict`. g++ converts from such a type to
/// none without the qualifier, and to one only where it qualifies the level
/// just beneath the top, so C++ written from the Rust type, which has no
/// `__restrict`, does not meet this one; clang converts either way.
pub fn buried_restrict_part(ty: &CppType) -> Option<&CppType> {
    match ty {
        CppType::Builtin { .. } | CppType::Named { .. } | CppType::Unnameable(_) => None,
        CppType::Pointer { pointee, .. }
        | CppType::MemberPointer { pointee, .. }
        | CppType::LvalueReference(pointee)
        | CppType::RvalueReference(pointee) => restricted_part(pointee),
        CppType::Array { element, .. } => restricted_part(element),
        CppType::Extension { of, .. } => restricted_part(of),
        CppType::Function(function) => function
            .params
            .iter()
            .chain(std::iter::once(&function.ret))
            .find_map(restricted_part),
    }
}

/// `ty` where it is qualified `__restrict`, else [`buried_restrict_part`]
/// of it.
fn restricted_part(ty: &CppType) -> Option<&CppType> {
    let cv = match ty {
        CppType::Builtin { cv, .. }
        | CppType::Named { cv, .. }
        | CppType::Pointer { cv, .. }
        | CppType::MemberPointer { cv, .. }
        | CppType::Extension { cv, .. } => Some(cv),
        CppType::Unnameable(unnameable) => Some(&unnameable.cv),
        CppType::LvalueReference(_)
        | CppType::RvalueReference(_)
        | CppType::Array { .. }
        | CppType::Function(_) => None,
    };
    if cv.is_some_and(|cv| cv.is_restrict) {
        Some(ty)
    } else {
        buried_restrict_part(ty)
    }
}

/// Why a part [`uncarried_part`] finds keeps a signature from a closure
/// and a conversion function from being bound.
pub const UNCARRIED_REASON: &str = "which the Rust signature has no way to carry: the C++ autocxx \
     writes from it would name another type, which this one does not convert to";

/// The outermost part of `ty`, a parameter or return type, which its Rust
/// type cannot carry: an extension's type (`_Atomic(int)`, `_Complex
/// double`), or one in an address space, at any level and in any template
/// argument, which the class Rust names drops. A `__restrict` is not one: a
/// function pointer, cast back to its own type, carries it; see
/// [`buried_restrict_part`].
pub fn uncarried_part(ty: &CppType) -> Option<&CppType> {
    let own = |cv: &Cv| cv.address_space.is_some().then_some(ty);
    match ty {
        CppType::Builtin { cv, .. } => own(cv),
        CppType::Named { cv, name } => own(cv).or_else(|| uncarried_in_name(name)),
        CppType::Unnameable(unnameable) => own(&unnameable.cv),
        CppType::Extension { .. } => Some(ty),
        CppType::Pointer { cv, pointee } => own(cv).or_else(|| uncarried_part(pointee)),
        CppType::MemberPointer { cv, class, pointee } => own(cv)
            .or_else(|| uncarried_in_name(class))
            .or_else(|| uncarried_part(pointee)),
        CppType::LvalueReference(referent) | CppType::RvalueReference(referent) => {
            uncarried_part(referent)
        }
        CppType::Array { element, .. } => uncarried_part(element),
        CppType::Function(function) => function
            .params
            .iter()
            .find_map(uncarried_part)
            .or_else(|| uncarried_part(&function.ret)),
    }
}

/// [`uncarried_part`] of the template arguments of `name` and of the
/// specialization it is a member of.
fn uncarried_in_name(name: &NamedType) -> Option<&CppType> {
    let member_of = name.member_of.as_deref().and_then(uncarried_in_name);
    member_of.or_else(|| {
        name.args.iter().flatten().find_map(|arg| match arg {
            TemplateArg::Type(ty) => uncarried_part(ty),
            TemplateArg::Unestablished(Unestablished::Name(name)) => uncarried_in_name(name),
            TemplateArg::Integral { .. }
            | TemplateArg::NullPtr
            | TemplateArg::Declaration { .. }
            | TemplateArg::Opaque(_)
            | TemplateArg::Unestablished(Unestablished::Value(_) | Unestablished::Character(_)) => {
                None
            }
        })
    })
}

/// Replaces each alias bindgen declared, through any chain of them, by its
/// target, leaving the markers inside alone: a function type names a part by
/// the alias written, and only the target says what the part is.
struct ResolveAliases<'a>(&'a HashMap<String, Type>);

impl VisitMut for ResolveAliases<'_> {
    fn visit_type_mut(&mut self, ty: &mut Type) {
        if path_ident(ty).is_some_and(|name| name == MARKER || name == POINTER_MARKER) {
            return;
        }
        // Bounded, as a chain of aliases bindgen declared is.
        for _ in 0..64 {
            let Type::Path(typ) = &*ty else { break };
            if typ.qself.is_some() || typ.path.segments.iter().any(|s| !s.arguments.is_empty()) {
                break;
            }
            let key = typ
                .path
                .segments
                .iter()
                .map(|s| s.ident.to_string())
                .join("::");
            match self.0.get(&key) {
                Some(target) => *ty = target.clone(),
                None => break,
            }
        }
        visit_mut::visit_type_mut(self, ty);
    }
}

/// The marker `ty` is, read. `noexcept_in_type` says whether the headers
/// were parsed as C++17 or later.
#[track_caller]
fn marker_parts(ty: &Type, noexcept_in_type: bool) -> Option<MarkerParts> {
    let texts = marker_texts(ty)?;
    Some(texts.read(noexcept_in_type))
}

/// The texts a marker carries, as bindgen wrote them.
struct MarkerTexts<'a> {
    inner: &'a Type,
    second: Option<String>,
    qualifiers: Qualifiers,
    canonical: String,
    function: &'a Type,
    pointer: Option<PointerTexts>,
}

/// What the function pointer marker carries beyond the others.
struct PointerTexts {
    kind: FunctionPointerKind,
    written: String,
    ret: String,
    params: Vec<String>,
}

impl MarkerTexts<'_> {
    /// Each text checked as [`clang_type_text::observe`] does, and read.
    #[track_caller]
    fn read(self, noexcept_in_type: bool) -> MarkerParts {
        let mut qualifiers = self.qualifiers;
        let canonical = ReadType::read(self.canonical);
        let pointer = self.pointer.map(|pointer| {
            qualifiers.exception =
                settle_noexcept(qualifiers.exception, &pointer.written, noexcept_in_type);
            clang_type_text::observe_as_written(
                &pointer.written,
                AsWritten {
                    computed_noexcept: qualifiers.exception,
                },
            );
            FunctionPointerFacts {
                kind: pointer.kind,
                qualifiers,
                function: self.function.clone(),
                written: pointer.written,
                ret: ReadType::read(pointer.ret),
                params: pointer.params.into_iter().map(ReadType::read).collect(),
            }
        });
        MarkerParts {
            inner: self.inner.clone(),
            template: if pointer.is_some() {
                String::new()
            } else {
                self.second.unwrap_or_default()
            },
            qualifiers,
            canonical,
            function: self.function.clone(),
            pointer,
        }
    }
}

/// The texts of the marker `ty` is.
fn marker_texts(ty: &Type) -> Option<MarkerTexts<'_>> {
    let Type::Path(typ) = ty else { return None };
    if typ.qself.is_some() {
        return None;
    }
    let seg = typ.path.segments.last()?;
    let is_pointer = seg.ident == POINTER_MARKER;
    if seg.ident != MARKER && !is_pointer {
        return None;
    }
    let PathArguments::AngleBracketed(args) = &seg.arguments else {
        return None;
    };
    let string = |arg: &GenericArgument| match arg {
        GenericArgument::Const(Expr::Lit(lit)) => match &lit.lit {
            Lit::Str(s) => Some(s.value()),
            _ => None,
        },
        _ => None,
    };
    let mut it = args.args.iter();
    let (
        Some(GenericArgument::Type(inner)),
        Some(second),
        Some(qualifiers),
        Some(canonical),
        Some(GenericArgument::Type(function)),
    ) = (it.next(), it.next(), it.next(), it.next(), it.next())
    else {
        return None;
    };
    let qualifiers = Qualifiers::read(&string(qualifiers)?)?;
    let canonical = string(canonical)?;
    if !is_pointer {
        return it.next().is_none().then(|| MarkerTexts {
            inner,
            second: string(second),
            qualifiers,
            canonical,
            function,
            pointer: None,
        });
    }
    let kind = match string(second)?.as_str() {
        "pointer" => FunctionPointerKind::Pointer,
        "reference" => FunctionPointerKind::Reference,
        "rvalue reference" => FunctionPointerKind::RValueReference,
        "member pointer" => FunctionPointerKind::MemberPointer,
        _ => return None,
    };
    let written = string(it.next()?)?;
    let ret = string(it.next()?)?;
    let params = it.map(string).collect::<Option<Vec<_>>>()?;
    Some(MarkerTexts {
        inner,
        second: None,
        qualifiers,
        canonical,
        function,
        pointer: Some(PointerTexts {
            kind,
            written,
            ret,
            params,
        }),
    })
}

/// The last path segment's name, if `ty` is a path.
fn path_ident(ty: &Type) -> Option<String> {
    match ty {
        Type::Path(typ) => typ.path.segments.last().map(|s| s.ident.to_string()),
        _ => None,
    }
}

/// The single type argument of the generic path `ty`, if its last segment is
/// called `name`.
fn generic_argument<'a>(ty: &'a Type, name: &str) -> Option<&'a Type> {
    let Type::Path(typ) = ty else { return None };
    let seg = typ.path.segments.last()?;
    if seg.ident != name {
        return None;
    }
    let PathArguments::AngleBracketed(args) = &seg.arguments else {
        return None;
    };
    match args.args.first()? {
        GenericArgument::Type(t) => Some(t),
        _ => None,
    }
}

/// What the `const` lvalue reference `ty` refers to.
pub fn closure_referent(ty: &Type) -> Option<&Type> {
    match generic_argument(ty, "__bindgen_marker_Reference")? {
        Type::Ptr(ptr) => {
            Some(generic_argument(&ptr.elem, "__bindgen_marker_Const").unwrap_or(&ptr.elem))
        }
        _ => None,
    }
}

/// How `ty`, a parameter or return type, holds a marker directly under it.
fn passing_of(ty: &Type) -> Passing {
    // A top-level `const` on a parameter is no part of its type.
    if let Some(inner) = generic_argument(ty, "__bindgen_marker_Const") {
        return passing_of(inner);
    }
    if marker_texts(ty).is_some() {
        return Passing::Value;
    }
    // A named instantiation keeps its `const`; a blob has none to keep.
    let behind_pointer = |inner: &Type| match inner {
        Type::Ptr(ptr) => {
            let pointee =
                generic_argument(&ptr.elem, "__bindgen_marker_Const").unwrap_or(&ptr.elem);
            marker_texts(pointee).map(|_| !ptr_is_mut(&ptr.mutability))
        }
        _ => None,
    };
    if let Some(inner) = generic_argument(ty, "__bindgen_marker_Reference") {
        return match behind_pointer(inner) {
            Some(true) => Passing::ConstReference,
            Some(false) => Passing::MutableReference,
            None => Passing::Other,
        };
    }
    if let Some(inner) = generic_argument(ty, "__bindgen_marker_RValueReference") {
        if behind_pointer(inner).is_some() {
            return Passing::RValueReference;
        }
    }
    Passing::Other
}

/// Whether a marker appears anywhere in `ty`.
pub(crate) fn contains_marker(ty: &Type) -> bool {
    let text = ty.to_token_stream().to_string();
    text.contains(MARKER) || text.contains(POINTER_MARKER)
}

/// Whether `ty` is plain `char` as bindgen renders it.
fn is_plain_char(ty: &Type) -> bool {
    let Type::Path(typ) = ty else { return false };
    let segments: Vec<String> = typ
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect();
    typ.path.leading_colon.is_some()
        && matches!(
            segments
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .as_slice(),
            ["std", "os", "raw", "c_char"] | ["core", "ffi", "c_char"]
        )
}

/// The C and fixed-width integer, floating-point and `bool` types as bindgen
/// renders them in a signature: a Rust primitive by its bare name, or a C type
/// by its full path from the root. A class or enum is a path from `root`
/// whatever it is called, so a C++ type named `c_int` or `u32` is none of
/// these.
pub fn is_scalar(ty: &Type) -> bool {
    let Type::Path(typ) = ty else { return false };
    if typ.qself.is_some() || typ.path.segments.iter().any(|s| !s.arguments.is_empty()) {
        return false;
    }
    let segments: Vec<String> = typ
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect();
    let segments: Vec<&str> = segments.iter().map(String::as_str).collect();
    match (typ.path.leading_colon.is_some(), segments.as_slice()) {
        (
            false,
            ["bool" | "i8" | "u8" | "i16" | "u16" | "i32" | "u32" | "i64" | "u64" | "isize"
            | "usize" | "f32" | "f64"],
        ) => true,
        (true, ["std", "os", "raw", c] | ["core", "ffi", c]) => matches!(
            *c,
            "c_char"
                | "c_schar"
                | "c_uchar"
                | "c_short"
                | "c_ushort"
                | "c_int"
                | "c_uint"
                | "c_long"
                | "c_ulong"
                | "c_longlong"
                | "c_ulonglong"
                | "c_float"
                | "c_double"
        ),
        _ => false,
    }
}

/// Why a `volatile` pointee or referent keeps a signature from a closure.
const VOLATILE_REASON: &str = "points or refers to something `volatile`. A function's own \
     parameter pointing to a `volatile` built-in scalar takes an `autocxx::VolatilePtr`, whose \
     `read` and `write` are the volatile accesses; a closure is handed the plain pointer Rust \
     reads with ordinary loads, and a `std::function` autocxx writes has no place for the \
     qualifier. Only a function pointer's pointer to a `volatile` class, enum or `void` is \
     carried, as a plain pointer";

/// Whether `ty`, a parameter or return type of a closure's signature, has a
/// `volatile` the closure cannot carry: any, but for a function pointer's
/// pointer to a `volatile` class or enum, which the pointer's own C++
/// spelling keeps and which a function's parameter of that type also binds
/// as a plain pointer.
fn uncarried_volatile(ty: &Type, pointer: bool) -> bool {
    if !mentions_volatile(ty) {
        return false;
    }
    let decision = match ty {
        Type::Ptr(ptr) => {
            let pointee =
                generic_argument(&ptr.elem, "__bindgen_marker_Const").unwrap_or(&ptr.elem);
            match generic_argument(pointee, "__bindgen_marker_Volatile") {
                Some(object) if !mentions_volatile(object) => cv_policy::decide(
                    CvPosition::ClosurePointee {
                        function_pointer: pointer,
                    },
                    CvShape::volatile(closure_object(object)),
                ),
                _ => cv_policy::decide(
                    CvPosition::ClosureBuriedPointee,
                    CvShape::volatile(Object::Any),
                ),
            }
        }
        _ => cv_policy::decide(CvPosition::ClosureValue, CvShape::volatile(Object::Any)),
    };
    decision == Decision::Refuse(CvRefusal::VolatileInClosure)
}

/// What a closure's pointee is to the qualifier policy.
fn closure_object(ty: &Type) -> Object {
    match classify(ty) {
        Classified::Supported(SignatureTypeKind::Scalar) => Object::Scalar,
        Classified::Supported(SignatureTypeKind::Pointer) => Object::Pointer,
        Classified::ClassByValue => Object::Class,
        _ => Object::Any,
    }
}

/// What a parameter or return type is, for a closure.
enum Classified {
    Supported(SignatureTypeKind),
    ClassByValue,
    MutableReference,
    RValueReference,
    ReferenceToOther,
    Other,
}

fn classify(ty: &Type) -> Classified {
    if is_scalar(ty) {
        return Classified::Supported(SignatureTypeKind::Scalar);
    }
    if let Type::Ptr(_) = ty {
        return Classified::Supported(SignatureTypeKind::Pointer);
    }
    if let Some(inner) = generic_argument(ty, "__bindgen_marker_Reference") {
        return match inner {
            // A scalar, or something named which may be a class; whether it
            // is an enum is for whoever knows the names to tell.
            Type::Ptr(ptr) if !ptr_is_mut(&ptr.mutability) => {
                let referent =
                    generic_argument(&ptr.elem, "__bindgen_marker_Const").unwrap_or(&ptr.elem);
                if is_scalar(referent) || matches!(classify(referent), Classified::ClassByValue) {
                    Classified::Supported(SignatureTypeKind::ConstReference)
                } else {
                    Classified::ReferenceToOther
                }
            }
            _ => Classified::MutableReference,
        };
    }
    if generic_argument(ty, "__bindgen_marker_RValueReference").is_some() {
        return Classified::RValueReference;
    }
    match path_ident(ty).as_deref() {
        // A function pointer, and the types bindgen marks or renames which are
        // none of a class's.
        Some("Option") => Classified::Other,
        Some(
            "__bindgen_marker_Opaque"
            | "__bindgen_marker_Specialization"
            | "__bindgen_marker_WrittenArgumentsDiffer",
        ) => Classified::ClassByValue,
        Some(name) if name.starts_with("__bindgen_marker_") || name.starts_with("bindgen_c") => {
            Classified::Other
        }
        Some(_) => Classified::ClassByValue,
        None => Classified::Other,
    }
}

/// The shape of the function type `function` with `qualifiers`, for a
/// `std::function` or, where `pointer`, a function pointer. The rules are
/// one set; a function pointer differs in taking `noexcept`, which is part
/// of its type, and in refusing plain `char` by value, which a
/// `std::function` reaches through C++ compiled with the same signedness.
fn shape_of(qualifiers: Qualifiers, function: &Type, pointer: bool) -> SignatureShape {
    use UnsupportedSignature::{
        CVariadic, CallingConvention, CharByValueParameter, CharByValueReturn, ComputedNoexcept,
        MutableReferenceParameter, NestedFunction, Noexcept, OtherParameter, OtherReturn,
        QualifiedFunctionType, RValueReferenceParameter, ReferenceReturn,
        ReferenceToOtherParameter, VolatileParameter, VolatileReturn,
    };
    let unsupported = |reason| SignatureShape::Unsupported(reason);
    if qualifiers.variadic {
        return unsupported(CVariadic);
    }
    match qualifiers.exception {
        None => return unsupported(ComputedNoexcept),
        Some(
            ExceptionSpec::Noexcept | ExceptionSpec::NoexceptTrue | ExceptionSpec::ThrowNothing,
        ) if !pointer => return unsupported(Noexcept),
        Some(_) => {}
    }
    let words = qualifiers.object_words();
    if !words.is_empty() {
        return unsupported(QualifiedFunctionType(words));
    }
    let Type::FnPtr(TypeFnPtr {
        inputs,
        output,
        variadic,
        abi,
        ..
    }) = function
    else {
        return unsupported(OtherReturn);
    };
    if variadic.is_some() {
        return unsupported(CVariadic);
    }
    let abi = abi
        .as_ref()
        .and_then(|abi| abi.name.as_ref())
        .map_or_else(|| "Rust".to_string(), syn::LitStr::value);
    if abi != "C" {
        return unsupported(CallingConvention(abi));
    }
    if contains_marker(function) {
        return unsupported(NestedFunction);
    }
    let mut params = Vec::new();
    for (index, input) in inputs.iter().enumerate() {
        let ty = &input.ty;
        if pointer && is_plain_char(ty) {
            return unsupported(CharByValueParameter(index));
        }
        if uncarried_volatile(ty, pointer) {
            return unsupported(VolatileParameter(index));
        }
        let kind = match classify(ty) {
            Classified::Supported(kind) => kind,
            Classified::ClassByValue => SignatureTypeKind::Named,
            Classified::MutableReference if pointer => SignatureTypeKind::MutableReference,
            Classified::MutableReference => return unsupported(MutableReferenceParameter(index)),
            Classified::RValueReference => return unsupported(RValueReferenceParameter(index)),
            Classified::Other => return unsupported(OtherParameter(index)),
            Classified::ReferenceToOther => return unsupported(ReferenceToOtherParameter(index)),
        };
        params.push(SignatureType {
            kind,
            ty: ty.clone(),
        });
    }
    let ret = match output {
        ReturnType::Default => None,
        ReturnType::Type(_, ty) if pointer && is_plain_char(ty) => {
            return unsupported(CharByValueReturn)
        }
        ReturnType::Type(_, ty) if uncarried_volatile(ty, pointer) => {
            return unsupported(VolatileReturn)
        }
        ReturnType::Type(_, ty) => match classify(ty) {
            Classified::Supported(SignatureTypeKind::Scalar) => Some(Box::new(SignatureType {
                kind: SignatureTypeKind::Scalar,
                ty: (**ty).clone(),
            })),
            Classified::Supported(SignatureTypeKind::Pointer) => Some(Box::new(SignatureType {
                kind: SignatureTypeKind::Pointer,
                ty: (**ty).clone(),
            })),
            Classified::Supported(
                SignatureTypeKind::ConstReference | SignatureTypeKind::MutableReference,
            )
            | Classified::MutableReference
            | Classified::RValueReference
            | Classified::ReferenceToOther => return unsupported(ReferenceReturn),
            Classified::ClassByValue | Classified::Supported(SignatureTypeKind::Named) => {
                Some(Box::new(SignatureType {
                    kind: SignatureTypeKind::Named,
                    ty: (**ty).clone(),
                }))
            }
            Classified::Other => return unsupported(OtherReturn),
        },
    };
    SignatureShape::Supported { params, ret }
}

struct Strip {
    /// Whether the headers were parsed as C++17 or later.
    noexcept_in_type: bool,
    /// The modules entered, from the outermost.
    mods: Vec<String>,
    /// Where the visitor is, if at a position [`SignaturePosition`] names.
    position: Vec<SignaturePosition>,
    found: Vec<FoundSignature>,
    /// Each marker's qualifiers and function type, beside it in `found`.
    functions: Vec<(Qualifiers, Type)>,
    /// Each alias bindgen declared, by its path from `root`, and its target
    /// with the markers taken off.
    aliases: HashMap<String, Type>,
    /// Each field which is a pointer to data member, by namespace, class and
    /// field.
    data_member_fields: Vec<(Namespace, String, String)>,
    /// Each typedef of a pointer to data member, by its path from `root`,
    /// and what bindgen declared it as.
    data_member_typedefs: HashMap<String, Type>,
}

impl Strip {
    /// Notes `field` of `class` as a pointer to data member, which Rust must
    /// not read as the type bindgen wrote for it.
    fn note_data_member_field(&mut self, class: &str, field: &mut syn::Field) {
        field.attrs.push(parse_quote! {
            #[doc = "A C++ pointer to data member: an offset into an object, held as bindgen wrote it, which Rust must not dereference or otherwise interpret."]
        });
        if let Some(ident) = &field.ident {
            self.data_member_fields
                .push((self.ns(), class.to_string(), ident.to_string()));
        }
    }

    /// Puts back, in `ty`, which is storage, what bindgen wrote for each
    /// pointer to data member, saying whether there was one.
    fn visit_storage(ty: &mut Type) -> bool {
        let mut storage = DataMembersInStorage(false);
        storage.visit_type_mut(ty);
        storage.0
    }

    /// The namespace of the modules entered: those inside `root`.
    fn ns(&self) -> Namespace {
        let mut ns = Namespace::new();
        for m in self.mods.iter().skip_while(|m| *m != "root").skip(1) {
            ns = ns.push(m.clone());
        }
        ns
    }

    fn with_position(&mut self, position: SignaturePosition, f: impl FnOnce(&mut Self)) {
        self.position.push(position);
        f(self);
        self.position.pop();
    }
}

/// The marker bindgen puts on a pointer to data member, with what it emits
/// without the marker and the type as written.
const DATA_MEMBER_POINTER_MARKER: &str = "__bindgen_marker_DataMemberPointer";

/// What bindgen emits for a pointer to data member without its marker, if
/// `ty` is one.
fn data_member_pointer_blob(ty: &Type) -> Option<&Type> {
    if path_ident(ty).as_deref() != Some(DATA_MEMBER_POINTER_MARKER) {
        return None;
    }
    generic_argument(ty, DATA_MEMBER_POINTER_MARKER)
}

/// Replaces, in each field, a path naming a typedef of a pointer to data
/// member with what bindgen declared the typedef as, through any chain of
/// them, noting the field.
struct UnaliasDataMemberFields<'a> {
    typedefs: &'a HashMap<String, Type>,
    mods: Vec<String>,
    fields: &'a mut Vec<(Namespace, String, String)>,
}

impl UnaliasDataMemberFields<'_> {
    fn unalias(&self, ty: &mut Type) -> bool {
        struct Unalias<'b>(&'b HashMap<String, Type>, bool);
        impl VisitMut for Unalias<'_> {
            fn visit_type_mut(&mut self, ty: &mut Type) {
                for _ in 0..64 {
                    let Type::Path(typ) = &*ty else { break };
                    let key = typ
                        .path
                        .segments
                        .iter()
                        .map(|s| s.ident.to_string())
                        .join("::");
                    match self.0.get(&key) {
                        Some(target) => {
                            *ty = target.clone();
                            self.1 = true;
                        }
                        None => break,
                    }
                }
                visit_mut::visit_type_mut(self, ty);
            }
        }
        let mut unalias = Unalias(self.typedefs, false);
        unalias.visit_type_mut(ty);
        unalias.1
    }

    fn ns(&self) -> Namespace {
        self.mods
            .iter()
            .skip_while(|m| *m != "root")
            .skip(1)
            .fold(Namespace::new(), |ns, m| ns.push(m.clone()))
    }

    fn note(&mut self, class: &syn::Ident, field: &mut syn::Field) {
        field.attrs.push(parse_quote! {
            #[doc = "A C++ pointer to data member: an offset into an object, held as bindgen wrote it, which Rust must not dereference or otherwise interpret."]
        });
        if let Some(ident) = &field.ident {
            let ns = self.ns();
            self.fields.push((ns, class.to_string(), ident.to_string()));
        }
    }
}

impl VisitMut for UnaliasDataMemberFields<'_> {
    fn visit_item_mod_mut(&mut self, m: &mut ItemMod) {
        self.mods.push(m.ident.to_string());
        visit_mut::visit_item_mod_mut(self, m);
        self.mods.pop();
    }

    fn visit_item_struct_mut(&mut self, s: &mut syn::ItemStruct) {
        if self.typedefs.is_empty() {
            return;
        }
        for field in &mut s.fields {
            if self.unalias(&mut field.ty) {
                self.note(&s.ident, field);
            }
        }
    }

    fn visit_item_union_mut(&mut self, u: &mut syn::ItemUnion) {
        if self.typedefs.is_empty() {
            return;
        }
        for field in &mut u.fields.named {
            if self.unalias(&mut field.ty) {
                self.note(&u.ident, field);
            }
        }
    }
}

/// Storage - a field, or a typedef - keeps exactly what bindgen wrote for a
/// pointer to data member, so that every struct is laid out as it was.
struct DataMembersInStorage(bool);

impl VisitMut for DataMembersInStorage {
    fn visit_type_mut(&mut self, ty: &mut Type) {
        if let Some(inner) = data_member_pointer_blob(ty) {
            self.0 = true;
            *ty = inner.clone();
        }
        visit_mut::visit_type_mut(self, ty);
    }
}

impl VisitMut for Strip {
    fn visit_type_mut(&mut self, ty: &mut Type) {
        // Outside storage the marker stays, as the newtype the refusals look
        // for, without the spelling only the marker's reader wanted.
        if let Some(inner) = data_member_pointer_blob(ty) {
            let mut inner = inner.clone();
            self.visit_type_mut(&mut inner);
            *ty = parse_quote! { __bindgen_marker_DataMemberPointer<#inner> };
            return;
        }
        if let Some(parts) = marker_parts(ty, self.noexcept_in_type) {
            let position = self
                .position
                .last()
                .cloned()
                .unwrap_or(SignaturePosition::Other);
            self.found.push(FoundSignature {
                ns: self.ns(),
                position,
                signature: parts.signature(),
            });
            self.functions
                .push((parts.qualifiers, parts.function.clone()));
            *ty = parts.inner;
            // Whatever is inside is somewhere other than the position this
            // marker was at.
            self.with_position(SignaturePosition::Other, |s| {
                s.visit_type_mut(ty);
            });
            return;
        }
        visit_mut::visit_type_mut(self, ty);
    }

    fn visit_item_mod_mut(&mut self, m: &mut ItemMod) {
        self.mods.push(m.ident.to_string());
        visit_mut::visit_item_mod_mut(self, m);
        self.mods.pop();
    }

    fn visit_foreign_item_fn_mut(&mut self, f: &mut syn::ForeignItemFn) {
        let function = f.sig.ident.to_string();
        for (index, input) in f.sig.inputs.iter_mut().enumerate() {
            let syn::FnArg::Typed(pt) = input else {
                continue;
            };
            let passing = passing_of(&pt.ty);
            self.with_position(
                SignaturePosition::Parameter {
                    function: function.clone(),
                    index,
                    passing,
                },
                |s| s.visit_type_mut(&mut pt.ty),
            );
        }
        if let ReturnType::Type(_, ty) = &mut f.sig.output {
            let passing = passing_of(ty);
            self.with_position(SignaturePosition::Return { function, passing }, |s| {
                s.visit_type_mut(ty);
            });
        }
    }

    fn visit_foreign_item_static_mut(&mut self, s: &mut syn::ForeignItemStatic) {
        let position = if passing_of(&s.ty) == Passing::Value {
            SignaturePosition::Static {
                name: s.ident.to_string(),
                mutable: matches!(s.mutability, syn::StaticMutability::Mut(_)),
            }
        } else {
            SignaturePosition::Other
        };
        self.with_position(position, |st| st.visit_type_mut(&mut s.ty));
    }

    fn visit_item_type_mut(&mut self, t: &mut syn::ItemType) {
        if Self::visit_storage(&mut t.ty) {
            let path = self
                .mods
                .iter()
                .skip_while(|m| *m != "root")
                .cloned()
                .chain(std::iter::once(t.ident.to_string()))
                .join("::");
            self.data_member_typedefs.insert(path, (*t.ty).clone());
        }
        let position = if passing_of(&t.ty) == Passing::Value {
            SignaturePosition::Typedef {
                name: t.ident.to_string(),
            }
        } else {
            SignaturePosition::Other
        };
        self.with_position(position, |s| s.visit_type_mut(&mut t.ty));
        if t.generics.params.is_empty() {
            let path = self
                .mods
                .iter()
                .skip_while(|m| *m != "root")
                .cloned()
                .chain(std::iter::once(t.ident.to_string()))
                .join("::");
            self.aliases.insert(path, (*t.ty).clone());
        }
    }

    // bindgen renames an enum with a `use` rather than a `type`.
    fn visit_item_use_mut(&mut self, u: &mut syn::ItemUse) {
        let mut segments = Vec::new();
        let mut tree = &u.tree;
        let rename = loop {
            match tree {
                syn::UseTree::Path(path) => {
                    segments.push(path.ident.to_string());
                    tree = &path.tree;
                }
                syn::UseTree::Rename(rename) => {
                    segments.push(rename.ident.to_string());
                    break Some(rename.rename.to_string());
                }
                _ => break None,
            }
        };
        let (Some(rename), Some(root)) = (rename, segments.iter().position(|s| s == "root")) else {
            return;
        };
        let target = segments[root..].join("::");
        let Ok(target) = syn::parse_str::<Type>(&target) else {
            return;
        };
        let path = self
            .mods
            .iter()
            .skip_while(|m| *m != "root")
            .cloned()
            .chain(std::iter::once(rename))
            .join("::");
        self.aliases.insert(path, target);
    }

    fn visit_item_struct_mut(&mut self, s: &mut syn::ItemStruct) {
        let class = s.ident.to_string();
        for field in &mut s.fields {
            if Self::visit_storage(&mut field.ty) {
                self.note_data_member_field(&class, field);
            }
            let position = match &field.ident {
                Some(ident) if passing_of(&field.ty) == Passing::Value => {
                    SignaturePosition::Field {
                        class: class.clone(),
                        field: ident.to_string(),
                    }
                }
                _ => SignaturePosition::Other,
            };
            self.with_position(position, |st| st.visit_type_mut(&mut field.ty));
        }
    }

    fn visit_item_union_mut(&mut self, u: &mut syn::ItemUnion) {
        let class = u.ident.to_string();
        for field in &mut u.fields.named {
            if Self::visit_storage(&mut field.ty) {
                self.note_data_member_field(&class, field);
            }
            self.with_position(SignaturePosition::Other, |st| {
                st.visit_type_mut(&mut field.ty);
            });
        }
    }

    // Any other item puts what it holds at some other position.
    fn visit_item_mut(&mut self, item: &mut syn::Item) {
        match item {
            syn::Item::Mod(_)
            | syn::Item::ForeignMod(_)
            | syn::Item::Type(_)
            | syn::Item::Struct(_)
            | syn::Item::Union(_) => visit_mut::visit_item_mut(self, item),
            _ => self.with_position(SignaturePosition::Other, |s| {
                visit_mut::visit_item_mut(s, item);
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use syn::parse_quote;

    /// The function type a pointer, a reference or a member pointer `ty`
    /// points or refers to.
    fn pointee_function(ty: &CppType) -> Option<&FunctionType> {
        match ty {
            CppType::Pointer { pointee, .. }
            | CppType::LvalueReference(pointee)
            | CppType::RvalueReference(pointee)
            | CppType::MemberPointer { pointee, .. } => match &**pointee {
                CppType::Function(function) => Some(function),
                _ => None,
            },
            _ => None,
        }
    }

    fn read(module: ItemMod) -> (ItemMod, Vec<FoundSignature>) {
        let mut module = module;
        let found = read_and_strip_function_signatures(&mut module, true);
        (module, found.0)
    }

    #[test]
    fn records_each_position_and_writes_the_marker_back() {
        let (module, found) = read(parse_quote! {
            mod bindgen {
                pub mod root {
                    pub mod cb {
                        pub type Handler = __bindgen_marker_FunctionSignature<
                            __bindgen_marker_Opaque<[u64; 4]>, "std::function", "", "",
                            unsafe extern "C" fn(arg1: ::std::os::raw::c_int)
                        >;
                        extern "C" {
                            pub fn on_change(cb: __bindgen_marker_FunctionSignature<
                                __bindgen_marker_Opaque<[u64; 4]>, "std::function", "", "",
                                unsafe extern "C" fn(arg1: ::std::os::raw::c_int)
                            >);
                            pub fn apply(op: __bindgen_marker_Reference<*const __bindgen_marker_FunctionSignature<
                                __bindgen_marker_Opaque<[u64; 4]>, "std::function", "", "",
                                unsafe extern "C" fn(arg1: i32, arg2: *mut root::cb::Button) -> f64
                            >>, a: i32);
                            pub fn make() -> __bindgen_marker_FunctionSignature<
                                root::cb::Callback, "cb::Callback", "", "",
                                unsafe extern "C" fn(arg1: __bindgen_marker_Reference<*const root::std::string>)
                            >;
                        }
                        pub struct Button {
                            pub handler: __bindgen_marker_FunctionSignature<
                                __bindgen_marker_Opaque<[u64; 4]>, "std::function", "", "",
                                unsafe extern "C" fn()
                            >,
                        }
                    }
                }
            }
        });
        let text = module.to_token_stream().to_string();
        assert!(!text.contains(MARKER), "{text}");
        assert!(text.contains("pub type Handler = __bindgen_marker_Opaque < [u64 ; 4] >"));
        assert!(text.contains("pub fn make () -> root :: cb :: Callback"));
        let cb = Namespace::new().push("cb".into());
        assert_eq!(found.len(), 5);
        assert!(found.iter().all(|f| f.ns == cb));
        assert_eq!(
            found[0].position,
            SignaturePosition::Typedef {
                name: "Handler".into()
            }
        );
        assert_eq!(
            found[1].position,
            SignaturePosition::Parameter {
                function: "on_change".into(),
                index: 0,
                passing: Passing::Value
            }
        );
        assert!(found[1].signature.is_closure_target());
        assert_eq!(
            found[2].position,
            SignaturePosition::Parameter {
                function: "apply".into(),
                index: 0,
                passing: Passing::ConstReference
            }
        );
        let apply = &found[2].signature;
        let SignatureShape::Supported { params, ret } = &apply.shape else {
            panic!("{apply:?}")
        };
        assert_eq!(
            params.iter().map(|p| p.kind).collect::<Vec<_>>(),
            [SignatureTypeKind::Scalar, SignatureTypeKind::Pointer]
        );
        assert_eq!(ret.as_ref().unwrap().kind, SignatureTypeKind::Scalar);
        assert_eq!(
            found[3].position,
            SignaturePosition::Return {
                function: "make".into(),
                passing: Passing::Value
            }
        );
        assert!(!found[3].signature.is_closure_target());
        assert_eq!(
            found[4].position,
            SignaturePosition::Field {
                class: "Button".into(),
                field: "handler".into()
            }
        );
    }

    fn qualifiers(words: &str) -> Qualifiers {
        Qualifiers::read(words).expect("qualifiers bindgen writes")
    }

    fn shape(words: &str, function: &Type) -> SignatureShape {
        shape_of(qualifiers(words), function, false)
    }

    /// The kinds of a supported signature's parameters and return type.
    fn kinds(
        qualifiers: &str,
        function: &Type,
    ) -> (Vec<SignatureTypeKind>, Option<SignatureTypeKind>) {
        match shape(qualifiers, function) {
            SignatureShape::Supported { params, ret } => (
                params.iter().map(|param| param.kind).collect(),
                ret.map(|ret| ret.kind),
            ),
            other @ SignatureShape::Unsupported(_) => panic!("{other:?}"),
        }
    }

    fn reason(qualifiers: &str, function: &Type) -> UnsupportedSignature {
        match shape(qualifiers, function) {
            SignatureShape::Unsupported(reason) => reason,
            other @ SignatureShape::Supported { .. } => panic!("{other:?}"),
        }
    }

    #[test]
    fn classifies_unsupported_shapes() {
        use UnsupportedSignature::*;
        assert_eq!(
            reason("variadic", &parse_quote!(unsafe extern "C" fn(a: i32, ...))),
            CVariadic
        );
        assert_eq!(
            reason("noexcept", &parse_quote!(unsafe extern "C" fn())),
            Noexcept
        );
        assert_eq!(
            reason("const &", &parse_quote!(unsafe extern "C" fn())),
            QualifiedFunctionType("const &".into())
        );
        assert_eq!(
            reason(
                "",
                &parse_quote!(
                    unsafe extern "C" fn(
                        a: __bindgen_marker_FunctionSignature<
                            __bindgen_marker_Opaque<[u64; 4]>,
                            "std::function",
                            "",
                            "",
                            unsafe extern "C" fn(),
                        >,
                    )
                )
            ),
            NestedFunction
        );
        assert_eq!(
            kinds(
                "",
                &parse_quote!(unsafe extern "C" fn(a: root::demo::c_int))
            ),
            (vec![SignatureTypeKind::Named], None)
        );
        assert_eq!(
            kinds("", &parse_quote!(unsafe extern "C" fn() -> root::u32)),
            (vec![], Some(SignatureTypeKind::Named))
        );
        assert!(matches!(
            shape(
                "",
                &parse_quote!(
                    unsafe extern "C" fn(
                        a: __bindgen_marker_Reference<*const __bindgen_marker_Const<bool>>,
                    )
                )
            ),
            SignatureShape::Supported { .. }
        ));
        assert_eq!(
            reason(
                "",
                &parse_quote!(
                    unsafe extern "C" fn(a: __bindgen_marker_Reference<*const bindgen_cchar32_t>)
                )
            ),
            ReferenceToOtherParameter(0)
        );
        assert!(matches!(
            shape(
                "",
                &parse_quote!(unsafe extern "C" fn(a: ::std::os::raw::c_int, b: bool) -> f64)
            ),
            SignatureShape::Supported { .. }
        ));
        assert_eq!(
            kinds(
                "",
                &parse_quote!(unsafe extern "C" fn(a: i32, b: root::Thing))
            ),
            (
                vec![SignatureTypeKind::Scalar, SignatureTypeKind::Named],
                None
            )
        );
        assert_eq!(
            kinds("", &parse_quote!(unsafe extern "C" fn() -> root::Thing)),
            (vec![], Some(SignatureTypeKind::Named))
        );
        assert_eq!(
            reason(
                "",
                &parse_quote!(unsafe extern "C" fn() -> __bindgen_marker_Reference<*const i32>)
            ),
            ReferenceReturn
        );
        assert_eq!(
            reason(
                "",
                &parse_quote!(unsafe extern "C" fn(a: __bindgen_marker_Reference<*mut i32>))
            ),
            MutableReferenceParameter(0)
        );
        assert_eq!(
            reason(
                "",
                &parse_quote!(unsafe extern "C" fn(a: __bindgen_marker_RValueReference<*mut i32>))
            ),
            RValueReferenceParameter(0)
        );
    }

    #[test]
    fn function_pointer_marker_is_read_and_written_back() {
        let (module, found) = read(parse_quote! {
            mod bindgen { pub mod root { pub mod fp {
                extern "C" {
                    pub fn f(cb: __bindgen_marker_FunctionPointer<
                        root::fp::Transform, "pointer", "noexcept", "int (int) noexcept",
                        unsafe extern "C" fn(arg1: ::std::os::raw::c_int) -> ::std::os::raw::c_int,
                        "Transform", "int", "int"
                    >);
                }
            } } }
        });
        let text = module.to_token_stream().to_string();
        assert!(!text.contains(POINTER_MARKER), "{text}");
        assert!(text.contains("cb : root :: fp :: Transform"), "{text}");
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0].position,
            SignaturePosition::Parameter {
                function: "f".into(),
                index: 0,
                passing: Passing::Value
            }
        );
        let signature = &found[0].signature;
        assert!(signature.is_function_pointer() && !signature.is_closure_target());
        let pointer = signature.pointer.as_ref().expect("a function pointer");
        assert_eq!(pointer.qualifiers.exception, Some(ExceptionSpec::Noexcept));
        assert_eq!(signature.canonical.spelling(), "int (int) noexcept");
        assert_eq!(signature.identity().as_deref(), Some("int (int)"));
        assert_eq!(
            pointer.cpp_type().expect("a spelling"),
            "int (*)(int) noexcept"
        );
        assert!(matches!(signature.shape, SignatureShape::Supported { .. }));
    }

    #[test]
    fn function_pointer_kinds_and_unspellable_parts() {
        let facts = |kind: &str, part: &str| {
            let ty: Type = syn::parse_str(&format!(
                "__bindgen_marker_FunctionPointer<T, \"{kind}\", \"\", \"void ({part})\", \
                 unsafe extern \"C\" fn(arg1: *mut root::X), \"w\", \"void\", \"{part}\">"
            ))
            .expect("a marker");
            marker_parts(&ty, true)
                .and_then(|parts| parts.pointer)
                .expect("a function pointer marker")
        };
        assert_eq!(
            facts("reference", "X *").kind,
            FunctionPointerKind::Reference
        );
        assert_eq!(
            facts("member pointer", "X *").kind,
            FunctionPointerKind::MemberPointer
        );
        assert_eq!(
            facts("pointer", "X *").cpp_type().expect("a spelling"),
            "void (*)(X *)"
        );
        for unnameable in [
            "(anonymous namespace)::X *",
            "n::(anonymous namespace)::X *",
            "(lambda at a.h:1:2) *",
            "(unnamed struct at a.h:1:2) *",
            "ns::T<(anonymous namespace)::X> *",
            "ns::T<&(anonymous namespace)::v> *",
            "ns::T<sizeof((anonymous namespace)::X)> *",
            "const (anonymous namespace)::X &",
            "ns::T<(unnamed enum at a.h:1:2)1> *",
        ] {
            assert!(
                facts("pointer", unnameable).cpp_type().is_err(),
                "{unnameable}"
            );
        }
    }

    /// bindgen gives a function type a method returns the method's
    /// receiver; the marker's own parameter count says it was misread.
    #[test]
    fn misread_function_pointer_parameters_are_refused() {
        let ty: Type = parse_quote! {
            __bindgen_marker_FunctionPointer<
                T, "pointer", "", "int (int)",
                unsafe extern "C" fn(this: *mut root::S, arg1: i32) -> i32,
                "int (*)(int)", "int", "int"
            >
        };
        assert!(matches!(
            marker_parts(&ty, true).map(|parts| parts.signature().shape),
            Some(SignatureShape::Unsupported(
                UnsupportedSignature::MisreadParameters
            ))
        ));
    }

    #[test]
    fn function_pointer_shapes() {
        use UnsupportedSignature::*;
        let pointer_reason =
            |words: &str, function: Type| match shape_of(qualifiers(words), &function, true) {
                SignatureShape::Unsupported(reason) => reason,
                other @ SignatureShape::Supported { .. } => panic!("{other:?}"),
            };
        assert!(matches!(
            shape_of(
                qualifiers("noexcept"),
                &parse_quote!(unsafe extern "C" fn(a: i32) -> i32),
                true
            ),
            SignatureShape::Supported { .. }
        ));
        assert_eq!(
            pointer_reason(
                "",
                parse_quote!(unsafe extern "C" fn(a: ::std::os::raw::c_char))
            ),
            CharByValueParameter(0)
        );
        assert_eq!(
            pointer_reason(
                "",
                parse_quote!(unsafe extern "C" fn() -> ::core::ffi::c_char)
            ),
            CharByValueReturn
        );
        assert!(matches!(
            shape_of(
                qualifiers(""),
                &parse_quote!(unsafe extern "C" fn(a: *const ::std::os::raw::c_char)),
                true
            ),
            SignatureShape::Supported { .. }
        ));
        assert_eq!(
            pointer_reason("", parse_quote!(unsafe extern "stdcall" fn(a: i32))),
            CallingConvention("stdcall".into())
        );
        assert!(matches!(
            shape_of(
                qualifiers(""),
                &parse_quote!(
                    unsafe extern "C" fn(
                        a: __bindgen_marker_Reference<*const i32>,
                        b: __bindgen_marker_Reference<*mut root::Item>,
                    )
                ),
                true
            ),
            SignatureShape::Supported { .. }
        ));
        assert_eq!(
            pointer_reason(
                "",
                parse_quote!(unsafe extern "C" fn(a: __bindgen_marker_RValueReference<*mut i32>))
            ),
            RValueReferenceParameter(0)
        );
        assert_eq!(
            pointer_reason(
                "",
                parse_quote!(
                    unsafe extern "C" fn(
                        a: *mut __bindgen_marker_FunctionPointer<
                            root::F,
                            "pointer",
                            "",
                            "void ()",
                            unsafe extern "C" fn(),
                            "F",
                            "void",
                        >,
                    )
                )
            ),
            NestedFunction
        );
        // The same calling convention rule holds for a `std::function`.
        assert_eq!(
            reason("", &parse_quote!(unsafe extern "stdcall" fn(a: i32))),
            CallingConvention("stdcall".into())
        );
    }

    #[test]
    fn aliases_and_top_level_const_are_seen_through() {
        let (_, found) = read(parse_quote! {
            mod bindgen { pub mod root {
                pub type Word = ::std::os::raw::c_ulong;
                pub type Count = root::Word;
                pub use self::super::root::Level as Grade;
                extern "C" {
                    pub fn f(cb: __bindgen_marker_Const<__bindgen_marker_FunctionPointer<
                        ::std::option::Option<unsafe extern "C" fn(arg1: root::Count)>,
                        "pointer", "", "void (unsigned long)",
                        unsafe extern "C" fn(arg1: root::Count, arg2: *mut root::Word, arg3: root::Grade),
                        "Callback", "void", "unsigned long", "unsigned long *", "Level"
                    >>);
                }
            } }
        });
        assert_eq!(
            found[0].position,
            SignaturePosition::Parameter {
                function: "f".into(),
                index: 0,
                passing: Passing::Value
            }
        );
        let SignatureShape::Supported { params, .. } = &found[0].signature.shape else {
            panic!("{:?}", found[0].signature.shape)
        };
        assert_eq!(
            params.iter().map(|p| p.kind).collect::<Vec<_>>(),
            [
                SignatureTypeKind::Scalar,
                SignatureTypeKind::Pointer,
                SignatureTypeKind::Named
            ]
        );
        assert_eq!(params[2].ty.to_token_stream().to_string(), "root :: Level");
    }

    #[test]
    fn computed_noexcept_is_settled_where_it_can_be() {
        use ExceptionSpec::{Noexcept, NoexceptFalse};
        assert_eq!(
            settle_noexcept(None, "void (*)() noexcept(x)", true),
            Some(NoexceptFalse)
        );
        assert_eq!(
            settle_noexcept(None, "void (*)() noexcept(false)", false),
            Some(NoexceptFalse)
        );
        assert_eq!(
            settle_noexcept(None, "void (*)() noexcept( true )", false),
            Some(Noexcept)
        );
        assert_eq!(settle_noexcept(None, "Callback", false), None);
        assert_eq!(
            settle_noexcept(Some(Noexcept), "Callback", false),
            Some(Noexcept)
        );
        assert_eq!(
            settle_noexcept(Some(ExceptionSpec::None), "Callback", true),
            Some(ExceptionSpec::None)
        );
        assert_eq!(
            settle_noexcept(None, "void (*)() noexcept(sizeof(int) < 2)", false),
            None,
            "clang gave no answer"
        );
        for written in [
            "void (* _Nullable)(int * _Nonnull) noexcept(false)",
            "void (&)() noexcept(false)",
            "void (ns::C::*)() const noexcept(false)",
            "void (*const)() noexcept(false)",
            "void (*)(int *__restrict) noexcept(false)",
            "void (*)(void (*)() throw(int)) noexcept(false)",
        ] {
            assert_eq!(
                settle_noexcept(None, written, false),
                Some(NoexceptFalse),
                "{written}"
            );
        }
    }

    const CORPUS: &str = include_str!("../clang_type_corpus.txt");

    /// The C++ type texts the corpus holds, and hard cases, each as clang
    /// spells it, whether the model reads it or not.
    fn type_texts() -> Vec<&'static str> {
        let hard = [
            "void (*(*)(int))()",
            "int (*(*)(const char *))(int) noexcept",
            "void (*)(int, ...)",
            "int (*)() __attribute__((stdcall))",
            "const int *",
            "const ns::Item &",
            "ns::Item &&",
            "int (ns::C::*)(int) const &&",
            "ns::T<int (*)(int) noexcept, 3UL>",
            "int (*)[3]",
            "int (&)[2]",
            "n::(anonymous namespace)::S *",
            "(lambda at a.h:1:2) *",
            "ns::T<(anonymous namespace)::X> *",
            "ns::T<(unnamed enum at a.h:1:2)1> *",
            "int *__restrict",
            "int *__restrict *",
            "int **__restrict *",
            "_Complex float *",
            "float __attribute__((ext_vector_type(4))) *",
            "void * _Nullable",
            "_Atomic(int) *",
            "__attribute__((address_space(1))) int *",
            "int *__restrict &",
            "decltype(nullptr)",
            "type-parameter-0-0 *",
        ];
        CORPUS
            .lines()
            .filter_map(|line| line.strip_prefix("clang\t"))
            .chain(hard)
            .collect()
    }

    /// What reading a marker gave before its types were read into their
    /// structure, to compare with.
    mod as_text {
        use super::UnsupportedSignature;
        use itertools::Itertools;

        pub(super) fn settle(qualifiers: &str, written: &str, noexcept_in_type: bool) -> String {
            let words: Vec<&str> = qualifiers.split_whitespace().collect();
            if !words.contains(&"noexcept(computed)") {
                return qualifiers.to_string();
            }
            let written: String = written.chars().filter(|c| !c.is_whitespace()).collect();
            let settled = if noexcept_in_type || written.ends_with("noexcept(false)") {
                Some("noexcept(false)")
            } else if written.ends_with("noexcept(true)") {
                Some("noexcept")
            } else {
                return qualifiers.to_string();
            };
            words
                .into_iter()
                .filter_map(|word| match word {
                    "noexcept(computed)" => settled,
                    other => Some(other),
                })
                .join(" ")
        }

        pub(super) fn cpp_type(qualifiers: &str, ret: &str, params: &[&str]) -> Option<String> {
            if std::iter::once(ret)
                .chain(params.iter().copied())
                .any(|part| {
                    part.contains("(anonymous")
                        || part.contains("(unnamed")
                        || part.contains("(lambda")
                })
            {
                return None;
            }
            let words: Vec<&str> = qualifiers.split_whitespace().collect();
            let noexcept = if words.contains(&"noexcept") {
                " noexcept"
            } else if words.contains(&"noexcept(false)") {
                " noexcept(false)"
            } else {
                ""
            };
            Some(format!("{ret} (*)({}){noexcept}", params.join(", ")))
        }

        pub(super) fn identity(canonical: &str, pointer: bool) -> String {
            match canonical.strip_suffix(" noexcept") {
                Some(plain) if pointer => plain.to_string(),
                _ => canonical.to_string(),
            }
        }

        /// The refusal the qualifiers alone made.
        pub(super) fn refusal(qualifiers: &str, pointer: bool) -> Option<UnsupportedSignature> {
            let words: Vec<&str> = qualifiers.split_whitespace().collect();
            if words.contains(&"variadic") {
                return Some(UnsupportedSignature::CVariadic);
            }
            if words.contains(&"noexcept(computed)") {
                return Some(UnsupportedSignature::ComputedNoexcept);
            }
            if words.contains(&"noexcept") && !pointer {
                return Some(UnsupportedSignature::Noexcept);
            }
            let words: Vec<&str> = words
                .into_iter()
                .filter(|w| *w != "noexcept" && !(pointer && *w == "noexcept(false)"))
                .collect();
            (!words.is_empty())
                .then(|| UnsupportedSignature::QualifiedFunctionType(words.join(" ")))
        }
    }

    fn function_marker(template: &str, qualifiers: &str, canonical: &str, function: &str) -> Type {
        syn::parse_str(&format!(
            "__bindgen_marker_FunctionSignature<T, {template:?}, {qualifiers:?}, {canonical:?}, \
             {function}>"
        ))
        .expect("a marker")
    }

    fn pointer_marker(
        qualifiers: &str,
        canonical: &str,
        function: &str,
        written: &str,
        ret: &str,
        params: &[&str],
    ) -> Type {
        let parts = std::iter::once(ret)
            .chain(params.iter().copied())
            .map(|part| format!("{part:?}"))
            .join(", ");
        syn::parse_str(&format!(
            "__bindgen_marker_FunctionPointer<T, \"pointer\", {qualifiers:?}, {canonical:?}, \
             {function}, {written:?}, {parts}>"
        ))
        .expect("a marker")
    }

    /// Whether `ty` is written with a declarator of its own, which a
    /// function type returning it is written around.
    fn has_declarator(ty: &CppType) -> bool {
        let declarator = |ty: &CppType| matches!(ty, CppType::Function(_) | CppType::Array { .. });
        match ty {
            CppType::Pointer { pointee, .. }
            | CppType::LvalueReference(pointee)
            | CppType::RvalueReference(pointee)
            | CppType::MemberPointer { pointee, .. } => declarator(pointee),
            other => declarator(other),
        }
    }

    /// `old`, the C++ type the text of the parts `ret` and `params` gave, as
    /// clang spells it: no space before `(*)` after a return type ending in
    /// `*` or `&`, and a return type with a declarator of its own written
    /// around the pointer, where the text was no C++ a compiler accepts.
    fn in_clang_spelling(
        old: String,
        ret: &str,
        params: &[&str],
        exception: ExceptionSpec,
    ) -> String {
        let read = || {
            Some(FunctionType {
                ret: CppType::parse_clang(ret).ok()?,
                params: params
                    .iter()
                    .map(|param| CppType::parse_clang(param).ok())
                    .collect::<Option<_>>()?,
                variadic: false,
                object_cv: Cv::default(),
                ref_qualifier: CppRefQualifier::None,
                exception,
                calling_convention: Convention::Default,
            })
        };
        if let Some(function) = read() {
            if has_declarator(&function.ret) {
                return CppType::Function(Box::new(function))
                    .pointer()
                    .render(Style::CLANG);
            }
        }
        match old.strip_prefix(ret) {
            Some(rest) if ret.ends_with(['*', '&']) => format!("{ret}{}", rest.trim_start()),
            _ => old,
        }
    }

    /// The texts with a part Rust cannot carry, at any level and in any
    /// template argument: an extension's type or an address space. A
    /// `__restrict` is none.
    const UNCARRIED: &[&str] = &[
        "W<_Atomic(int)>",
        "W<_Complex double>",
        "_Atomic(int) *",
        "_Complex double",
        "_Complex float",
        "_Complex float *",
        "_Complex float *const",
        "_Complex int",
        "_Complex long double",
        "__attribute__((address_space(1))) IP",
        "__attribute__((address_space(1))) int *",
        "__attribute__((address_space(1))) int *const __restrict __attribute__((address_space(3))) *",
        "const _Atomic(int *) *",
        "const _Complex double *",
        "void (*)(_Atomic(S *) *, volatile _Atomic(long) *, _Atomic(_Atomic(int) *) *)",
        "void (*)(_Atomic(int) *)",
        "void (*)(_Complex double *, _Complex long double, _Complex float)",
        "void (*)(_Complex unsigned char *, _Complex long long *, _Complex int)",
        "void (*)(__attribute__((address_space(1))) S *, __attribute__((address_space(2))) S &)",
        "void (*)(__attribute__((address_space(1))) int *)",
        "void (*)(const __attribute__((address_space(1))) int *, __attribute__((address_space(2))) int *__attribute__((address_space(3))) *)",
        "void (*)(int *, const _Atomic(int) *, _Atomic(int *))",
        "void (*)(int *const volatile __attribute__((address_space(1))) *)",
        "volatile _Complex float *const",
    ];

    /// The texts of [`type_texts`] with a `__restrict` beneath the top
    /// level, which refuse a `std::function` but no function pointer.
    const RESTRICTED: &[&str] = &[
        "const __restrict IP *",
        "int **__restrict *",
        "int *__restrict &",
        "int *__restrict &&",
        "int *__restrict *",
        "int *__restrict *(*)()",
        "int *const volatile __restrict *",
        "void (*)(int *__restrict *)",
    ];

    /// Every C++ type text, read or not, as a function pointer's return type
    /// or a parameter, under each exception specification bindgen writes
    /// and each a computed one is settled by, gives the C++ type its text
    /// gave, for every signature of a supported shape, the only one whose
    /// C++ type is written. The parts which do not are listed: those the
    /// model does not read, refused, and those clang spells otherwise than
    /// the model, the same type.
    #[test]
    fn function_pointer_types_are_spelled_as_their_text_was() {
        const SETTLINGS: &[(&str, &str, bool)] = &[
            ("", "", false),
            ("noexcept", " noexcept", false),
            ("noexcept", " noexcept", true),
            ("noexcept(computed)", " noexcept(false)", false),
            ("noexcept(computed)", " noexcept(true)", false),
            ("noexcept(computed)", " noexcept(sizeof(int) > 0)", false),
            ("noexcept(computed)", " noexcept(sizeof(int) > 0)", true),
        ];
        let texts = type_texts();
        let mut unread = Vec::new();
        let mut refused = BTreeSet::new();
        let mut respelled = BTreeSet::new();
        let mut bound = BTreeSet::new();
        let mut uncarried = BTreeSet::new();
        for &text in &texts {
            if matches!(ReadType::read(text.to_string()), ReadType::Unread { .. }) {
                unread.push(text);
            }
            for (ret, params) in [
                (text, vec![]),
                ("void", vec![text]),
                ("int", vec![text, "int"]),
            ] {
                let function = format!(
                    "unsafe extern \"C\" fn({})",
                    params.iter().map(|_| "i32").join(", ")
                );
                // The written type of a function returning one with a
                // declarator of its own is not built here, so neither
                // is a computed specification it would settle.
                let around = CppType::parse_clang(ret).is_ok_and(|ret| has_declarator(&ret));
                let settlings = SETTLINGS
                    .iter()
                    .filter(|(words, ..)| !(around && *words == "noexcept(computed)"));
                for &(words, suffix, noexcept_in_type) in settlings {
                    let written = format!("{ret} (*)({}){suffix}", params.join(", "));
                    let canonical = format!("{ret} ({})", params.join(", "));
                    let marker =
                        pointer_marker(words, &canonical, &function, &written, ret, &params);
                    let parts = marker_parts(&marker, noexcept_in_type).expect("a marker");
                    let settled = as_text::settle(words, &written, noexcept_in_type);
                    let facts = parts.pointer.as_ref().expect("a function pointer");
                    let shape = parts.signature().shape;
                    let old_shape = match as_text::refusal(&settled, true) {
                        Some(reason) => SignatureShape::Unsupported(reason),
                        None => shape_of(qualifiers(""), &facts.function, true),
                    };
                    if let (
                        SignatureShape::Unsupported(
                            UnsupportedSignature::UncarriedParameter(..)
                            | UnsupportedSignature::UncarriedReturn(_),
                        ),
                        SignatureShape::Supported { .. },
                    ) = (&shape, &old_shape)
                    {
                        uncarried.insert(text);
                        continue;
                    }
                    assert_eq!(
                        format!("{shape:?}"),
                        format!("{old_shape:?}"),
                        "{written} with {words}"
                    );
                    if matches!(shape, SignatureShape::Unsupported(_)) {
                        continue;
                    }
                    let exception = facts.qualifiers.exception.expect("a supported shape's");
                    let old = as_text::cpp_type(&settled, ret, &params)
                        .map(|old| in_clang_spelling(old, ret, &params, exception));
                    match (facts.cpp_type(), old) {
                        (Ok(new), Some(old)) if new == old => {}
                        (Err(_), None) => {}
                        (Err(err), Some(_)) => {
                            assert!(
                                matches!(
                                    err,
                                    ConvertErrorFromCpp::UnreadFunctionPointerType(..)
                                        | ConvertErrorFromCpp::UnspellableFunctionPointer(_)
                                ),
                                "{written}: {err}"
                            );
                            refused.insert(text);
                        }
                        (Ok(new), Some(old)) => {
                            assert_eq!(
                                CppType::parse_clang(&new).ok(),
                                CppType::parse_clang(&old).ok(),
                                "{written}"
                            );
                            respelled.insert(text);
                        }
                        (Ok(_), None) => {
                            bound.insert(text);
                        }
                    }
                }
            }
        }
        assert!(texts.len() > 800, "{} texts", texts.len());
        assert_eq!(unread, ["float __attribute__((ext_vector_type(4))) *"]);
        // Refused: a vector type, which is not read, and types no cast can
        // name: a template's parameter, `decltype`, a `restrict` member
        // pointer. None is a part's canonical type which compiled before.
        assert_eq!(
            refused,
            BTreeSet::from([
                "basic_string_view<type-parameter-0-0, type-parameter-0-1>",
                "decltype(nullptr)",
                "float __attribute__((ext_vector_type(4))) *",
                "int S::*__restrict",
                "type-parameter-0-0",
                "type-parameter-0-0 &",
                "type-parameter-0-0 *",
            ])
        );
        // The same type, without its nullability mark.
        assert_eq!(respelled, BTreeSet::from(["void * _Nullable"]));
        assert_eq!(bound, BTreeSet::new());
        // Supported before, refused now: the C++ written from the Rust types
        // named another type, which did not compile.
        assert_eq!(uncarried, BTreeSet::from_iter(UNCARRIED.iter().copied()));
    }

    /// Each set of qualifiers bindgen writes, on a function pointer or any
    /// other function type, with each function type, says what the words
    /// said.
    #[test]
    fn qualifiers_shape_as_their_words_did() {
        let functions = [
            "unsafe extern \"C\" fn(arg1: i32)",
            "unsafe extern \"stdcall\" fn(arg1: i32)",
            "unsafe extern \"C\" fn(arg1: i32, ...)",
        ];
        for variadic in ["", "variadic"] {
            for exception in ["", "noexcept", "noexcept(computed)"] {
                for cv in ["", "const", "volatile", "const volatile"] {
                    for reference in ["", "&", "&&"] {
                        let words = [variadic, exception, cv, reference]
                            .into_iter()
                            .filter(|word| !word.is_empty())
                            .join(" ");
                        for function in functions {
                            for written in [
                                "void (*)(int)",
                                "void (*)(int) noexcept(false)",
                                "void (*)(int) noexcept(true)",
                            ] {
                                for noexcept_in_type in [false, true] {
                                    let marker = pointer_marker(
                                        &words,
                                        "void (int)",
                                        function,
                                        written,
                                        "void",
                                        &["int"],
                                    );
                                    let parts =
                                        marker_parts(&marker, noexcept_in_type).expect("a marker");
                                    let settled =
                                        as_text::settle(&words, written, noexcept_in_type);
                                    let facts = parts.pointer.as_ref().expect("a function pointer");
                                    let shape = format!("{:?}", parts.signature().shape);
                                    match as_text::refusal(&settled, true) {
                                        Some(reason) => assert_eq!(
                                            shape,
                                            format!("{:?}", SignatureShape::Unsupported(reason)),
                                            "{words} {function}"
                                        ),
                                        None => assert_eq!(
                                            shape,
                                            format!(
                                                "{:?}",
                                                shape_with_facts(
                                                    qualifiers(""),
                                                    &facts.function,
                                                    &parts.canonical,
                                                    Some(facts)
                                                )
                                            ),
                                            "{words} {function}"
                                        ),
                                    }
                                }
                            }
                            let marker =
                                function_marker("std::function", &words, "void (int)", function);
                            let parts = marker_parts(&marker, false).expect("a marker");
                            let shape = format!("{:?}", parts.signature().shape);
                            match as_text::refusal(&words, false) {
                                Some(reason) => assert_eq!(
                                    shape,
                                    format!("{:?}", SignatureShape::Unsupported(reason)),
                                    "{words} {function}"
                                ),
                                None => assert_eq!(
                                    shape,
                                    format!(
                                        "{:?}",
                                        shape_of(qualifiers(""), &parts.function, false)
                                    ),
                                    "{words} {function}"
                                ),
                            }
                        }
                    }
                }
            }
        }
    }

    /// The identities of function pointers' and `std::function`s'
    /// signatures tell them apart as their canonical texts did, for every
    /// text read or not: one identity for one old, one old for one
    /// identity. An identity may be spelled otherwise than its text, as
    /// the model writes a type. Excluded is a function returning a pointer
    /// to or reference to a function `noexcept`: the text ends in the
    /// returned type's parameters, so its `noexcept` was not seen, and such
    /// a function's shape is refused, leaving it with no identity.
    #[test]
    fn identities_are_those_of_the_canonical_text() {
        let mut excluded = Vec::new();
        let mut uncarried = BTreeSet::new();
        let mut refused = BTreeSet::new();
        let mut new_of_old = HashMap::new();
        let mut old_of_new = HashMap::new();
        // A canonical type has no nullability mark.
        for text in type_texts()
            .into_iter()
            .filter(|text| !text.contains("_Null"))
        {
            // The function types the canonical texts are: the text, where it
            // is one, and a function taking it.
            let function = matches!(CppType::parse_clang(text), Ok(CppType::Function(_)));
            let canonicals = [text.to_string(), format!("void ({text})")]
                .into_iter()
                .filter(|canonical| function || canonical != text)
                .flat_map(|canonical| {
                    let specified = canonical.contains("noexcept");
                    std::iter::once(canonical.clone()).chain(
                        [" noexcept", " noexcept(false)"]
                            .into_iter()
                            .filter(move |_| !specified)
                            .map(move |exception| format!("{canonical}{exception}")),
                    )
                });
            for canonical in canonicals {
                for pointer in [false, true] {
                    let marker = if pointer {
                        pointer_marker("", &canonical, "unsafe extern \"C\" fn()", "w", "void", &[])
                    } else {
                        function_marker("std::function", "", &canonical, "unsafe extern \"C\" fn()")
                    };
                    let parts = marker_parts(&marker, false).expect("a marker");
                    let returns_function = match &parts.canonical {
                        ReadType::Read(CppType::Function(function)) => {
                            pointee_function(&function.ret).is_some()
                        }
                        _ => false,
                    };
                    let old = as_text::identity(&canonical, pointer);
                    let signature = parts.signature();
                    // A signature with a part Rust cannot carry is refused,
                    // and has no identity; so is a `std::function`'s with a
                    // buried `__restrict`.
                    let Some(new) = signature.identity() else {
                        assert!(
                            matches!(
                                signature.shape,
                                SignatureShape::Unsupported(
                                    UnsupportedSignature::UncarriedParameter(..)
                                        | UnsupportedSignature::UncarriedReturn(_)
                                )
                            ),
                            "{canonical}"
                        );
                        if pointer {
                            uncarried.insert(text);
                        } else {
                            refused.insert(text);
                        }
                        continue;
                    };
                    if pointer && returns_function && new != old {
                        excluded.push(canonical.clone());
                        continue;
                    }
                    assert_eq!(
                        new_of_old.entry(old.clone()).or_insert_with(|| new.clone()),
                        &new,
                        "{canonical}"
                    );
                    assert_eq!(
                        old_of_new.entry(new).or_insert_with(|| old.clone()),
                        &old,
                        "{canonical}"
                    );
                }
            }
        }
        assert_eq!(excluded, ["int (*())(int) noexcept"]);
        assert_eq!(uncarried, BTreeSet::from_iter(UNCARRIED.iter().copied()));
        assert_eq!(
            refused,
            BTreeSet::from_iter(UNCARRIED.iter().chain(RESTRICTED).copied())
        );
    }

    /// A part Rust cannot carry refuses a function pointer and a
    /// `std::function` alike, naming the part; a `__restrict` beneath the
    /// top level of a part refuses only a `std::function`.
    #[test]
    fn parts_rust_cannot_carry_are_refused_by_name() {
        let function = "unsafe extern \"C\" fn(arg1: i32, arg2: *mut i32) -> *mut i32";
        let shape = |pointer: bool, canonical: &str| {
            let marker = if pointer {
                pointer_marker("", canonical, function, "w", "int *", &["int", "int *"])
            } else {
                function_marker("std::function", "", canonical, function)
            };
            let shape = marker_parts(&marker, true)
                .expect("a marker")
                .signature()
                .shape;
            match shape {
                SignatureShape::Supported { .. } => None,
                SignatureShape::Unsupported(reason) => Some(reason.to_string()),
            }
        };
        for pointer in [false, true] {
            assert_eq!(
                shape(pointer, "int *(int, _Atomic(int) *)"),
                Some(format!(
                    "parameter 2 has `_Atomic(int)`, {UNCARRIED_REASON}"
                ))
            );
            assert_eq!(
                shape(
                    pointer,
                    "__attribute__((address_space(1))) int *(int, int *)"
                ),
                Some(format!(
                    "its return type has `__attribute__((address_space(1))) int`, \
                     {UNCARRIED_REASON}"
                ))
            );
            let restricted = (!pointer)
                .then(|| format!("parameter 2 has `int *__restrict`, {UNCARRIED_REASON}"));
            assert_eq!(shape(pointer, "int *(int, int *__restrict *)"), restricted);
            assert_eq!(shape(pointer, "int *(int, int *__restrict)"), None);
        }
    }

    /// Two `std::function`s whose canonical types are not read have
    /// distinct identities, and one over a function type with a `restrict`
    /// beneath the top level of a part has none: it is refused.
    #[test]
    fn unread_types_are_distinct_identities() {
        let identity = |canonical: &str| {
            let marker = function_marker(
                "std::function",
                "",
                canonical,
                "unsafe extern \"C\" fn(arg1: *mut *mut *mut i32)",
            );
            marker_parts(&marker, true)
                .expect("a marker")
                .signature()
                .identity()
        };
        assert_eq!(identity("void (int *__restrict **)"), None);
        assert!(identity("void (int ***)").is_some());
        let unread = identity("void (float __attribute__((ext_vector_type(4))) *)");
        assert!(unread.is_some());
        assert_ne!(
            unread,
            identity("void (float __attribute__((ext_vector_type(8))) *)")
        );
    }

    #[test]
    fn computed_noexcept_is_refused() {
        assert_eq!(
            reason("noexcept(computed)", &parse_quote!(unsafe extern "C" fn())),
            UnsupportedSignature::ComputedNoexcept
        );
    }

    /// Storage - every field, of a struct or a union, in an array or not, and
    /// every typedef - is exactly what bindgen wrote without the marker once
    /// the marker is read, on Itanium and on MSVC, where a pointer to member
    /// of an incomplete or virtually inheriting class is wider than one of
    /// any other class; a field naming a typedef of one names its target.
    /// On MSVC a pointer to data member is no pointer but an integer whose
    /// width the class sets, which bindgen writes as an opaque blob under the
    /// option autocxx gives it, in a field, an array or a typedef. Without the
    /// marker is the storage autocxx had before reading it: the marker is the
    /// only thing that option changes, and once read it leaves the same.
    #[test]
    fn msvc_data_member_pointer_fields_keep_their_storage() {
        const FIELDS: &str = "
            typedef int int32_t;
            namespace dm {
            struct S { int32_t v; };
            using Offset = int32_t S::*;
            struct Plain { int32_t before; Offset m; int32_t after; };
            struct Direct { int32_t before; int32_t S::*m; int32_t after; };
            struct Several { int32_t S::*members[2]; int32_t after; };
            inline Plain make_plain() { return Plain{1, &S::v, 2}; }
            }
        ";
        let generate = |marker: bool| {
            let rs = crate::vendored_bindgen::builder()
                .header_contents("test.hpp", FIELDS)
                .clang_args([
                    "-x",
                    "c++",
                    "-std=c++17",
                    "-fvisibility=default",
                    "-DBINDGEN",
                    "--target=x86_64-pc-windows-msvc",
                ])
                .enable_cxx_namespaces()
                .use_opaque_newtype_wrapper(true)
                .allowlist_type("dm::Plain")
                .allowlist_type("dm::Direct")
                .allowlist_type("dm::Several")
                .allowlist_function("dm::make_plain")
                .formatter(crate::vendored_bindgen::Formatter::None)
                .use_function_pointer_marker(marker)
                .generate()
                .expect("bindgen cannot parse the test header")
                .to_string();
            let mut module: syn::ItemMod =
                syn::parse_str(&format!("mod bindgen {{ {rs} }}")).unwrap();
            read_and_strip_function_signatures(&mut module, true);
            let mut text = quote::ToTokens::to_token_stream(&module).to_string();
            let note = "# [doc = \"A C++ pointer to data member: an offset into an object, held as bindgen wrote it, which Rust must not dereference or otherwise interpret.\"]";
            text = text.replace(note, "");
            text.split_whitespace().join(" ")
        };
        let blob = "__bindgen_marker_Opaque < u32 >";
        let without = generate(false);
        assert!(
            without.contains(&format!("pub type Offset = {blob} ;")),
            "{without}"
        );
        assert!(without.contains(&format!("pub m : {blob} ,")), "{without}");
        assert!(
            without.contains(
                "pub members : __bindgen_marker_Opaque < root :: __BindgenOpaqueArray < [u32 ; 2usize] > > ,"
            ),
            "{without}"
        );
        // A field naming the typedef names what the typedef is.
        let without = without.replace(
            "pub m : root :: dm :: Offset ,",
            &format!("pub m : {blob} ,"),
        );
        assert_eq!(without, generate(true));
    }

    /// Storage - every field, of a struct or a union, in an array or not, and
    /// every typedef - is exactly what bindgen wrote without the marker once
    /// the marker is read, on Itanium and on MSVC, where a pointer to member
    /// of an incomplete or virtually inheriting class is wider than one of
    /// any other class; a field naming a typedef of one names its target.
    /// On MSVC a pointer to data member is narrower than a pointer, and
    /// bindgen writes a field of one as an integer and an array of them as
    /// an opaque blob, with the marker or without it. Without it is the
    /// storage autocxx had before reading the marker: the marker is the only
    /// thing the option changes.
    /// On MSVC a pointer to data member is narrower than a pointer, and
    /// bindgen writes a field of one as an integer and an array of them as
    /// an opaque blob, with the marker or without it. Without it is the
    /// storage autocxx had before reading the marker: the marker is the only
    /// thing the option changes.
    #[test]
    fn data_member_pointer_storage_is_unchanged() {
        const STORAGE: &str = "
            struct S { int v; };
            class Incomplete;
            struct VB { int x; };
            struct VI : virtual VB { int y; };
            using M = int S::*;
            struct H1 { int S::*m; int after; };
            struct H2 { int S::*members[2]; };
            struct H3 { int S::*grid[2][3]; };
            union U { int S::*m; long long other; };
            struct H4 { int Incomplete::*m; int after; };
            struct H5 { int VI::*m; int after; };
            struct H6 { M m; };
        ";
        for target in [None, Some("x86_64-pc-windows-msvc")] {
            let generate = |marker: bool| {
                let mut args = vec!["-x", "c++", "-std=c++17"];
                if let Some(target) = target {
                    args.extend(["-target", target]);
                }
                let rs = crate::vendored_bindgen::builder()
                    .header_contents("test.hpp", STORAGE)
                    .clang_args(args)
                    .enable_cxx_namespaces()
                    .formatter(crate::vendored_bindgen::Formatter::None)
                    .use_function_pointer_marker(marker)
                    .generate()
                    .expect("bindgen cannot parse the test header")
                    .to_string();
                let mut module: syn::ItemMod =
                    syn::parse_str(&format!("mod bindgen {{ {rs} }}")).unwrap();
                read_and_strip_function_signatures(&mut module, true);
                // The note the engine adds is the one difference.
                let mut text = quote::ToTokens::to_token_stream(&module).to_string();
                let note = "# [doc = \"A C++ pointer to data member: an offset into an object, held as bindgen wrote it, which Rust must not dereference or otherwise interpret.\"]";
                text = text.replace(note, "");
                text.split_whitespace().join(" ")
            };
            // A field naming the typedef names what the typedef is: the same
            // type, which the typedef is not bound as.
            let without = generate(false);
            let alias = without
                .split("pub type M = ")
                .nth(1)
                .and_then(|rest| rest.split(" ;").next())
                .unwrap()
                .to_string();
            let without = without.replace("pub m : root :: M ,", &format!("pub m : {alias} ,"));
            assert_eq!(without, generate(true), "{target:?}");
        }
    }

    #[test]
    fn const_reference_to_a_named_instantiation() {
        let (_, found) = read(parse_quote! {
            mod bindgen { pub mod root {
                extern "C" {
                    pub fn f(a: __bindgen_marker_Reference<*const __bindgen_marker_Const<
                        __bindgen_marker_FunctionSignature<
                            root::std::function, "std::function", "", "", unsafe extern "C" fn()
                        >
                    >>);
                }
            } }
        });
        assert_eq!(
            found[0].position,
            SignaturePosition::Parameter {
                function: "f".into(),
                index: 0,
                passing: Passing::ConstReference
            }
        );
    }

    #[test]
    fn nested_marker_is_written_back_too() {
        let (module, found) = read(parse_quote! {
            mod bindgen { pub mod root {
                extern "C" {
                    pub fn f(a: __bindgen_marker_FunctionSignature<
                        __bindgen_marker_Opaque<[u64; 4]>, "std::function", "", "",
                        unsafe extern "C" fn(a: __bindgen_marker_FunctionSignature<
                            __bindgen_marker_Opaque<[u64; 4]>, "std::function", "", "", unsafe extern "C" fn()
                        >)
                    >);
                }
            } }
        });
        let text = module.to_token_stream().to_string();
        assert!(!text.contains(MARKER), "{text}");
        assert_eq!(found.len(), 1);
        assert!(matches!(
            found[0].signature.shape,
            SignatureShape::Unsupported(UnsupportedSignature::NestedFunction)
        ));
    }

    #[test]
    fn one_identity_for_one_canonical_function_type() {
        let (_, found) = read(parse_quote! {
            mod bindgen { pub mod root {
                extern "C" {
                    pub fn a(f: __bindgen_marker_FunctionSignature<
                        __bindgen_marker_Opaque<[u64; 4]>, "std::function", "", "int (int)",
                        unsafe extern "C" fn(arg1: ::std::os::raw::c_int) -> ::std::os::raw::c_int
                    >);
                    pub fn b(f: __bindgen_marker_FunctionSignature<
                        __bindgen_marker_Opaque<[u64; 4]>, "std::function", "", "int (int)",
                        unsafe extern "C" fn(arg1: i32) -> i32
                    >);
                    pub fn c(f: __bindgen_marker_FunctionSignature<
                        __bindgen_marker_Opaque<[u64; 4]>, "std::function", "", "long (long)",
                        unsafe extern "C" fn(arg1: i64) -> i64
                    >);
                }
            } }
        });
        let identities: Vec<_> = found.iter().map(|f| f.signature.identity()).collect();
        assert_eq!(identities[0], identities[1]);
        assert_ne!(identities[0], identities[2]);
    }
}
