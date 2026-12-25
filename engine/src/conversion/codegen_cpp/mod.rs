// Copyright 2020 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

mod construct_if_prelude;
mod destroy_prelude;
mod exact_member_prelude;
mod function_pointer_prelude;
mod function_wrapper_cpp;
mod move_or_copy_prelude;
mod new_and_delete_prelude;
mod scope_prelude;
mod standard_check;
mod string_view_prelude;
pub mod type_to_cpp;

use crate::conversion::calling_convention::CallingConvention;
use crate::conversion::exception_classes::{ExceptionClasses, ExceptionEntry};
use crate::conversion::generated_names;
use crate::conversion::iterables::{IterableOrigin, Iterables, MutatorShims};
use crate::conversion::std_containers::Mutator;
use crate::{
    conversion::analysis::fun::{closure_glue, function_wrapper::CppFunctionKind, FnAnalysis},
    types::QualifiedName,
    CppCodegenOptions, CppFilePair,
};
use autocxx_parser::ThrownText;
use autocxx_parser::{stable_hash, IncludeCppConfig};
use indexmap::map::IndexMap as HashMap;
use indexmap::set::IndexSet as HashSet;
use indoc::indoc;
use itertools::Itertools;
use std::borrow::Cow;
use std::fmt::Write as _;
use type_to_cpp::{holds_clang_spelling, CppNameMap};

use crate::conversion::analysis::fun::conversion_names::globally_qualified;
use crate::conversion::analysis::fun::function_wrapper::{
    CppVariable, DeclaredCppType, MemberSignature, NonMemberComparisonCall, OperatorCall,
    OperatorReceiver, TypeConversionPolicy,
};
use crate::conversion::analysis::fun::ReceiverMutability;
use crate::conversion::array_witness::{array_element_witnesses, witness_name};
use crate::conversion::cpp_name::{ClangSpelling, CppName, NamePosition, Render};
use crate::conversion::cpp_type::{GeneratedStyle, Style};
use crate::conversion::internal_linkage::InternalLinkage;
use crate::conversion::layout_assertions::LayoutAssertion;
use crate::conversion::type_helpers::ptr_is_mut;
use crate::layout_rules::{LayoutRules, ProbeNames};
use crate::minisyn::Ident;

use super::{
    analysis::{
        abstract_types::nested_abstract_classes,
        fun::{
            function_wrapper::{
                CppExceptionSpecification, CppFunction, CppFunctionBody, PassObsField,
                RECEIVER_ARG_NAME,
            },
            CheckedPosition, DeclaredType, FnKind, FnPhase, PodAndDepAnalysis, Position,
            SignatureCheck, SignatureCheckTarget, SubclassAnalysis, TraitMethodKind,
        },
        pod::PodAnalysis,
    },
    api::{
        bridge_alias_name, holder_companion_base, map_cursor_name, named_per_bridge, Api,
        ConstRefShim, CustomPtrShim, EnumCharacter, EnumRepr, EnumUnderlying, FunctionValueCpp,
        HolderSurface, InsertedValue, MapContainer, MapShim, Provenance, SharedPtrShim,
        SubclassName, TypeKind, UniquePtrShim, VectorShim, WeakPtrShim,
    },
    apivec::ApiVec,
    parse::CppRefQualifier,
    ConvertErrorFromCpp, CppCodegenInputs, CppEffectiveName,
};
use crate::cpp_operators::{is_postfix, overloaded_operator_cpp_name};
use crate::vendored_bindgen::callbacks::{
    OverloadedOperator, SpecialMemberKind, Visibility as CppVisibility,
};

/// The macro every C++ source autocxx and cxx generate defines first, for
/// every `include_cpp!` block alike. Only those sources, and a
/// translation unit which defines it itself, compile the generated header's
/// own functions.
///
/// clang reports the use of a `[[deprecated]]` data member in its class's
/// implicitly defined copy and move constructors, and in those of every class
/// holding the class as a member or a base, at the declaration of the class
/// which declares the member. The diagnostic state there decides, so a
/// translation unit which included the user's header before the generated
/// one read that declaration outside the generated header's silencing, and
/// any inline function in the generated header which copies, moves,
/// constructs or destroys such a class warns there. The generated sources
/// read every header inside the silencing and are the only callers of those
/// functions. A class definition is never split by the macro, so every
/// translation unit reads the same one.
const GENERATED_SOURCE_MACRO: &str = "AUTOCXX_GENERATED_SOURCE";

/// The first lines of a generated source. Guarded, so that a build which
/// defines the macro itself is no redefinition.
pub(crate) fn define_generated_source() -> String {
    format!("#ifndef {GENERATED_SOURCE_MACRO}\n#define {GENERATED_SOURCE_MACRO}\n#endif\n")
}

/// `code`, read only by the generated sources. See [`GENERATED_SOURCE_MACRO`].
fn for_generated_sources(code: &str) -> String {
    format!("#if defined({GENERATED_SOURCE_MACRO})\n{code}\n#endif // {GENERATED_SOURCE_MACRO}")
}

static GENERATED_FILE_HEADER: &str =
    "// Generated using autocxx - do not edit directly.\n// @generated.\n\n";

/// The one C++ built-in whose width is the target's to choose, and so the one
/// the generated C++ has to be held to. See
/// [`CppCodeGenerator::assert_wchar_t_width`].
static WCHAR_T: &str = "wchar_t";

/// What the C++ half of a layout assertion, or a signature check, tells
/// whoever it fails for to do.
///
/// The compiler and clang read the same declarations, so where they lay a
/// class out or type a function differently it is over something one of them
/// was told and the other was not.
static LAYOUT_REMEDY: &str = "Both read the same declarations, so they were told \
    different things about them: check that the C++ standard, the defines, the \
    target and the standard library autocxx was given for clang are the ones \
    this compiler is building with.";

/// Bracket generated C++ which names a declaration C++ marked `[[deprecated]]`
/// with a pragma silencing `-Wdeprecated-declarations` for it, and nothing
/// else.
///
/// The warning is right about the code it fires on and useless to the person
/// reading it: nobody edits this file, and the wrapper is emitted for
/// everything `generate!` names whether or not any Rust calls it, so a project
/// building with `-Werror` cannot bind a deprecated function at all. The
/// signal is not dropped, it moves: the Rust binding carries `#[deprecated]`
/// with the same message, so the caller who asked for the function is the one
/// who hears about it. See google/autocxx#1403.
///
/// clang defines `__GNUC__` and honours `#pragma GCC diagnostic`, so the two
/// arms between them cover every compiler autocxx generates for.
/// The implicitly declared default constructors and destructors autocxx
/// synthesizes, by class.
fn synthesized_members(apis: &ApiVec<FnPhase>) -> HashMap<QualifiedName, SynthesizedMembers> {
    let mut members: HashMap<QualifiedName, SynthesizedMembers> = HashMap::new();
    for api in apis.iter() {
        let Api::Function { fun, analysis, .. } = api else {
            continue;
        };
        if !matches!(fun.provenance, Provenance::SynthesizedOther) {
            continue;
        }
        let (FnKind::Method { impl_for, .. } | FnKind::TraitMethod { impl_for, .. }) =
            &analysis.kind
        else {
            continue;
        };
        let entry = members.entry(impl_for.clone()).or_default();
        match fun.facts.special_member {
            Some(SpecialMemberKind::DefaultConstructor) => entry.default_constructor = true,
            Some(SpecialMemberKind::Destructor) => entry.destructor = true,
            _ => {}
        }
    }
    members
}

/// Bracket generated C++ with pragmas silencing what each compiler says about
/// naming a declaration whose availability is restricted - deprecated, or on
/// clang introduced after the deployment target - restoring them after.
pub(crate) fn silence_availability(code: &str) -> String {
    format!(
        "{}\n{code}\n{}",
        indoc! {"
            #if defined(_MSC_VER)
            #pragma warning(push)
            #pragma warning(disable : 4996)
            #elif defined(__GNUC__)
            #pragma GCC diagnostic push
            #pragma GCC diagnostic ignored \"-Wdeprecated-declarations\"
            #endif
            #if defined(__clang__)
            #pragma clang diagnostic push
            #pragma clang diagnostic ignored \"-Wunguarded-availability\"
            #endif"},
        indoc! {"
            #if defined(__clang__)
            #pragma clang diagnostic pop
            #endif
            #if defined(_MSC_VER)
            #pragma warning(pop)
            #elif defined(__GNUC__)
            #pragma GCC diagnostic pop
            #endif"},
    )
}

/// Bracket generated C++ which applies `offsetof` to a class with a pragma
/// silencing `-Winvalid-offsetof` for it, and nothing else.
///
/// `offsetof` on a class which is not standard-layout - one with members of
/// mixed access, or with data in a base as well as its own - is conditionally
/// supported, and clang and GCC warn about it by default. Both support it, and
/// the offset of such a member is exactly what the assertion asks about, so
/// the warning is inherent to the check rather than to anything wrong with
/// it. MSVC does not warn. clang-cl defines `__clang__` and not `__GNUC__`.
fn allow_offsetof_on_any_class(code: &str) -> String {
    format!(
        "{}\n{code}\n{}",
        indoc! {"
            #if defined(__GNUC__) || defined(__clang__)
            #pragma GCC diagnostic push
            #pragma GCC diagnostic ignored \"-Winvalid-offsetof\"
            #endif"},
        indoc! {"
            #if defined(__GNUC__) || defined(__clang__)
            #pragma GCC diagnostic pop
            #endif"},
    )
}

/// What a `throws!` function's wrapper throws in place of an exception which
/// is not a `std::exception`, and so what Rust's `Err` says for one.
static FOREIGN_EXCEPTION_MESSAGE: &str = "C++ threw an exception which is not a std::exception";

/// The local a wrapper which calls through a typed pointer keeps it in.
static TYPED_CALLEE: &str = "autocxx_callee";

/// A constant pointer named [`TYPED_CALLEE`] a wrapper calls its callee
/// through.
struct TypedCallee {
    /// `{declarator} = {target}; `.
    declaration: String,
    /// The declarator without the name: the pointer's type.
    pointer_type: String,
    /// What it points to.
    target: String,
    /// The class `target` names a member on which a using-declaration there
    /// brings in from a base, whose pointer is then selected through
    /// `autocxx_exact_member`: see [`exact_member_prelude`].
    importer: Option<String>,
}

impl TypedCallee {
    /// `declarator` spells the pointer's declarator around the name it is
    /// given.
    fn new(declarator: impl Fn(&str) -> String, target: String) -> Self {
        Self {
            declaration: format!("{} = {target}; ", declarator(TYPED_CALLEE)),
            pointer_type: declarator(""),
            target,
            importer: None,
        }
    }

    /// As this pointer, with `target` naming the member on `importer`. The
    /// pointer is `auto`, as it points to a member of the base or of
    /// `importer` depending on the compiler, and either is called on an
    /// `importer`.
    fn through_importer(mut self, importer: String) -> Self {
        self.importer = Some(importer);
        self.declaration = format!(
            "auto const {TYPED_CALLEE} = {}; ",
            self.selected_as(&self.pointer_type)
        );
        self
    }

    /// An expression which compiles where `target` names a function of the
    /// type `pointer` points to.
    fn selected_as(&self, pointer: &str) -> String {
        let target = &self.target;
        self.importer.as_ref().map_or_else(
            || format!("static_cast<{pointer}>({target})"),
            |importer| format!("::autocxx_exact_member<{pointer}, {importer}>::of({target})"),
        )
    }
}

/// A pointer to a member formed from its name alone, which compiles only
/// where the class declares nothing else of that name.
static SOLE_CALLEE: &str = "autocxx_sole_callee";

/// The class `name` whose static member functions a signature check reads a
/// function's types with: `name::param_is<N, T>(p)` and
/// `name::return_is<T>(p)` say whether parameter `N`, or the return type, of
/// the function `p` points to is `T`.
///
/// `decltype(name::single(p))` is `void` where `p` names one function and is
/// a substitution failure where it names an overload set: deduction fails
/// for an overload set on every compiler, while MSVC accepts `void(p)` and
/// then rejects the `decltype` of the address.
///
/// The function's type reaches them by deduction from a null pointer of that
/// type, never as a template argument: GCC attaches attributes such as
/// `warn_unused_result` or `nonnull` to a function's type and warns, under
/// `-Wall`, that it ignores them on a template argument.
///
/// A function type matching none of the overloads answers `true`: one
/// declared with an explicit calling convention, say, which on 32-bit Windows
/// makes a pointer to it a type these do not spell. What cannot be read is not
/// asserted about.
fn signature_traits_definition(name: &str) -> String {
    let member_qualifiers = [
        "",
        " const",
        " volatile",
        " const volatile",
        " &",
        " const &",
        " volatile &",
        " const volatile &",
        " &&",
        " const &&",
        " volatile &&",
        " const volatile &&",
    ];
    let members = |noexcept: &str| {
        member_qualifiers
            .iter()
            .map(|qualifiers| {
                format!(
                    "template <::std::size_t N, class T, class R, class C, class... A> \
                     static constexpr bool param_is(R (C::*)(A...){qualifiers}{noexcept}) {{ \
                     return ::std::is_same<typename nth<N, A...>::type, T>::value; }}\n\
                     template <class T, class R, class C, class... A> \
                     static constexpr bool return_is(R (C::*)(A...){qualifiers}{noexcept}) {{ \
                     return ::std::is_same<R, T>::value; }}"
                )
            })
            .join("\n")
    };
    format!(
        indoc! {"
            struct {name} {{
            template <::std::size_t N, class... P> struct nth;
            template <class P0, class... P> struct nth<0, P0, P...> {{ typedef P0 type; }};
            template <::std::size_t N, class P0, class... P> struct nth<N, P0, P...> : nth<N - 1, P...> {{}};
            template <::std::size_t N, class T, class F> static constexpr bool param_is(F) {{ return true; }}
            template <class T, class F> static constexpr bool return_is(F) {{ return true; }}
            template <class F> static void single(F);
            template <::std::size_t N, class T, class R, class... A> static constexpr bool param_is(R (*)(A...)) {{ return ::std::is_same<typename nth<N, A...>::type, T>::value; }}
            template <class T, class R, class... A> static constexpr bool return_is(R (*)(A...)) {{ return ::std::is_same<R, T>::value; }}
            {members}
            #if defined(__cpp_noexcept_function_type)
            template <::std::size_t N, class T, class R, class... A> static constexpr bool param_is(R (*)(A...) noexcept) {{ return ::std::is_same<typename nth<N, A...>::type, T>::value; }}
            template <class T, class R, class... A> static constexpr bool return_is(R (*)(A...) noexcept) {{ return ::std::is_same<R, T>::value; }}
            {noexcept_members}
            #endif
            }};"},
        name = name,
        members = members(""),
        noexcept_members = members(" noexcept"),
    )
}

/// A postfix operator's signature with the `int` C++ tells it from the prefix
/// form by, which a pointer to it has in its type, and the arguments with the
/// `0` passed for it. Anything else unchanged.
fn with_postfix_int(
    signature: &MemberSignature,
    arg_list: String,
    postfix: bool,
) -> (MemberSignature, String) {
    let mut signature = signature.clone();
    if !postfix {
        return (signature, arg_list);
    }
    signature.params.push(DeclaredCppType::Plain(
        syn::parse_quote! { ::std::os::raw::c_int },
    ));
    let arg_list = if arg_list.is_empty() {
        "0".to_string()
    } else {
        format!("{arg_list}, 0")
    };
    (signature, arg_list)
}

/// Whether `signature` returns a function pointer, whose type a typed
/// pointer's declarator can only take as a trailing return type: written in
/// front it would be a declarator of its own.
const fn returns_function_pointer(signature: &MemberSignature) -> bool {
    matches!(signature.ret, Some(DeclaredCppType::Spelled(_)))
}

/// A constant pointer named [`TYPED_CALLEE`], declared with a function's
/// exact type.
struct TypedPointer<'a> {
    /// The calling convention's declarator prefix, empty for the default.
    calling_convention: &'a str,
    /// The class for a pointer to one of its members, `None` for a pointer to
    /// a function.
    member_of: Option<&'a str>,
    ret: &'a str,
    /// Whether `ret` is a function pointer: see [`returns_function_pointer`].
    trailing_return: bool,
    params: &'a str,
    /// The cv- and ref-qualifiers after the parameter list.
    qualifiers: &'a str,
    /// What it points to.
    initializer: &'a str,
}

/// How generated C++ declares a typed pointer.
fn render_declaration(pointer: &TypedPointer) -> TypedCallee {
    let TypedPointer {
        calling_convention,
        member_of,
        ret,
        trailing_return,
        params,
        qualifiers,
        initializer,
    } = pointer;
    TypedCallee::new(
        |name| {
            let declarator = member_of.map_or_else(
                || format!("({calling_convention}*const {name})"),
                |class| format!("({calling_convention}{class}::*const {name})"),
            );
            if *trailing_return {
                format!("auto {declarator}({params}){qualifiers} -> {ret}")
            } else {
                format!("{ret} {declarator}({params}){qualifiers}")
            }
        },
        (*initializer).to_string(),
    )
}

/// The name an out-of-line definition of `name`, a member of `class` where
/// there is one, declares. It follows the return type, so it carries no
/// leading `::`: see [`CppName::declarator`].
fn defined_name(class: Option<&CppName>, name: &str) -> String {
    class.map_or_else(|| name.to_string(), |class| class.member(name).declarator())
}

/// The parameter a non-member operator takes `class` by: by value where
/// `by_value`, otherwise by a reference, `const` where `is_const`.
fn operand_parameter(class: &CppName, by_value: bool, is_const: bool) -> String {
    let class = class.cpp();
    match (by_value, is_const) {
        (true, _) => class,
        (false, true) => format!("const {class}&"),
        (false, false) => format!("{class}&"),
    }
}

/// Adds `header` to `headers` unless it is there already.
fn add_header(headers: &mut Vec<Header>, header: Header) {
    if !headers.contains(&header) {
        headers.push(header);
    }
}

#[derive(Ord, PartialOrd, Eq, PartialEq, Clone, Hash)]
enum Header {
    System(&'static str),
    CxxH,
    CxxgenH,
    NewDeletePrelude,
    MoveOrCopyPrelude,
    ConstructIfPrelude,
    DestroyPrelude,
    ExactMemberPrelude,
    ScopePrelude,
    StringViewPrelude,
    FunctionPointerPrelude,
    CallingConventionPrelude(CallingConvention),
}

impl Header {
    fn include_stmt(
        &self,
        cpp_codegen_options: &CppCodegenOptions,
        cxxgen_header_name: &str,
    ) -> String {
        let blank = String::new();
        match self {
            Self::System(name) => format!("#include <{name}>"),
            Self::CxxH => {
                let prefix = cpp_codegen_options.path_to_cxx_h.as_ref().unwrap_or(&blank);
                format!("#include \"{prefix}cxx.h\"")
            }
            Self::CxxgenH => {
                let prefix = cpp_codegen_options
                    .path_to_cxxgen_h
                    .as_ref()
                    .unwrap_or(&blank);
                format!("#include \"{prefix}{cxxgen_header_name}\"")
            }
            Self::NewDeletePrelude => new_and_delete_prelude::NEW_AND_DELETE_PRELUDE.to_string(),
            Self::MoveOrCopyPrelude => move_or_copy_prelude::MOVE_OR_COPY_PRELUDE.to_string(),
            Self::ConstructIfPrelude => construct_if_prelude::construct_if_prelude(),
            Self::DestroyPrelude => destroy_prelude::destroy_prelude(),
            Self::ExactMemberPrelude => exact_member_prelude::EXACT_MEMBER_PRELUDE.to_string(),
            Self::ScopePrelude => scope_prelude::SCOPE_PRELUDE.to_string(),
            Self::StringViewPrelude => string_view_prelude::STRING_VIEW_PRELUDE.to_string(),
            Self::FunctionPointerPrelude => {
                function_pointer_prelude::FUNCTION_POINTER_PRELUDE.to_string()
            }
            Self::CallingConventionPrelude(convention) => {
                convention.cpp_prelude().unwrap_or_default()
            }
        }
    }

    const fn is_system(&self) -> bool {
        matches!(self, Self::System(_) | Self::CxxH)
    }

    /// The names a prelude defines in the global namespace.
    const fn globals(&self) -> &'static [&'static str] {
        match self {
            Self::NewDeletePrelude => new_and_delete_prelude::GLOBALS,
            Self::MoveOrCopyPrelude => move_or_copy_prelude::GLOBALS,
            Self::ConstructIfPrelude => construct_if_prelude::GLOBALS,
            Self::DestroyPrelude => destroy_prelude::GLOBALS,
            Self::ExactMemberPrelude => exact_member_prelude::GLOBALS,
            Self::ScopePrelude => scope_prelude::GLOBALS,
            Self::System(_)
            | Self::CxxH
            | Self::CxxgenH
            | Self::StringViewPrelude
            | Self::FunctionPointerPrelude
            | Self::CallingConventionPrelude(_) => &[],
        }
    }
}

/// Every name a prelude may define in the global namespace, which bindgen is
/// asked to report a C++ item of.
pub fn prelude_globals() -> impl Iterator<Item = &'static str> {
    [
        Header::NewDeletePrelude,
        Header::MoveOrCopyPrelude,
        Header::ConstructIfPrelude,
        Header::DestroyPrelude,
        Header::ExactMemberPrelude,
        Header::ScopePrelude,
    ]
    .into_iter()
    .flat_map(|header| header.globals().iter().copied())
}

enum ConversionDirection {
    RustCallsCpp,
    CppCallsCpp,
    CppCallsRust,
}

/// Some extra snippet of C++ which we (autocxx) need to generate, beyond
/// that which cxx itself generates.
#[derive(Default)]
struct ExtraCpp {
    type_definition: Option<String>, // are output before main declarations
    /// Declarations every translation unit reading the header needs, the
    /// types cxx's header names among them, which follow the type
    /// definitions. Unlike `declaration`, never kept to the generated sources:
    /// see [`GENERATED_SOURCE_MACRO`].
    shared_declaration: Option<String>,
    declaration: Option<String>,
    definition: Option<String>,
    headers: Vec<Header>,
    cpp_headers: Vec<Header>,
}

/// Generates additional C++ glue functions needed by autocxx.
/// In some ways it would be preferable to be able to pass snippets
/// of C++ through to `cxx` for inclusion in the C++ file which it
/// generates, and perhaps we'll explore that in future. But for now,
/// autocxx generates its own _additional_ C++ files which therefore
/// need to be built and included in linking procedures.
pub struct CppCodeGenerator<'a> {
    additional_functions: Vec<ExtraCpp>,
    inclusions: String,
    original_name_map: CppNameMap,
    config: &'a IncludeCppConfig,
    cpp_codegen_options: &'a CppCodegenOptions<'a>,
    cxxgen_header_name: &'a str,
    /// See [`Self::assert_wchar_t_width`].
    wchar_t_size: u32,
    /// See [`crate::cpp_standard`].
    parse_cplusplus: Option<u32>,
    /// See [`crate::layout_rules`].
    layout_rules: Option<LayoutRules>,
    /// The classes whose thrown objects each `throws!` function's wrapper
    /// copies. See [`Self::generate_exception_capture`].
    exception_classes: &'a ExceptionClasses,
    /// See [`Self::generate_iterables`].
    iterables: &'a Iterables,
    /// See [`InternalLinkage`].
    internal_linkage: &'a InternalLinkage,
    /// See [`named_per_bridge`].
    named_per_bridge: HashSet<QualifiedName>,
    /// Each class's implicitly declared special members which autocxx
    /// synthesizes, and which `block_constructors!` would withdraw.
    synthesized_members: HashMap<QualifiedName, SynthesizedMembers>,
}

/// Which of a class's implicitly declared special members autocxx synthesizes.
#[derive(Default)]
struct SynthesizedMembers {
    default_constructor: bool,
    destructor: bool,
}

struct SubclassFunction<'a> {
    fun: &'a CppFunction,
    /// See [`RustSubclassFnDetails::cpp_super_fn_name`].
    cpp_super_fn_name: Option<&'a Ident>,
}

/// Which of a bound map's C++ helpers to write besides `len` and
/// `is_empty`.
struct MapShims {
    container: MapContainer,
    new: bool,
    get: bool,
    get_str: bool,
    index_mut: bool,
    iter: bool,
    /// `try_insert` and `insert_or_assign`, and how they take the value.
    insertion: Option<InsertedValue>,
    erase: bool,
    /// The mapped class's C++ spelling, for its assertions, where
    /// [`InsertedValue::Moved`].
    moved: Option<String>,
    /// Whether the key is an enum.
    enum_key: bool,
    /// Whether the methods taking a key are generated.
    keyed: bool,
    /// Whether the key is `std::string`, so each method taking one has a
    /// `_str` shim beside it.
    string_key: bool,
    /// `get_copied`, and the integer it writes the enum mapped value as.
    get_copied: Option<EnumRepr>,
    /// The integers `next` writes an enum key and an enum mapped value as,
    /// rather than their addresses.
    copied_key: Option<EnumRepr>,
    copied_value: Option<EnumRepr>,
}

/// The C++ namespace `namespace` converting any container's `size_type` to
/// `std::size_t`: a type no wider is cast, a wider one clamped to
/// `SIZE_MAX`. No address space holds more elements than that, so the clamp
/// never changes a real count. Chosen by width through overloads, so that no
/// compiler sees a comparison it can prove always false, nor a narrowing
/// conversion.
fn size_helpers(namespace: &str) -> String {
    [
        format!("namespace {namespace} {{"),
        "template <typename S> ::std::size_t clamp(S size, ::std::true_type) noexcept { return static_cast<::std::size_t>(size); }".to_string(),
        "template <typename S> ::std::size_t clamp(S size, ::std::false_type) noexcept { return size > static_cast<S>((::std::numeric_limits<::std::size_t>::max)()) ? (::std::numeric_limits<::std::size_t>::max)() : static_cast<::std::size_t>(size); }".to_string(),
        format!("template <typename S> ::std::size_t to_size_t(S size) noexcept {{ return {}(size, ::std::integral_constant<bool, sizeof(S) <= sizeof(::std::size_t)>()); }}", CppName::global(namespace).member_of_namespace("clamp").cpp()),
        "}".to_string(),
    ]
    .join("\n")
}

impl<'a> CppCodeGenerator<'a> {
    pub(crate) fn generate_cpp_code(
        inclusions: String,
        apis: &ApiVec<FnPhase>,
        config: &'a IncludeCppConfig,
        cpp_codegen_options: &CppCodegenOptions,
        cxxgen_header_name: &str,
        inputs: &CppCodegenInputs<'a>,
    ) -> Result<Option<CppFilePair>, ConvertErrorFromCpp> {
        let mut gen = CppCodeGenerator {
            additional_functions: Vec::new(),
            inclusions,
            original_name_map: CppNameMap::new_from_apis(
                apis,
                inputs.shadowed_types,
                inputs.shadowed_classes,
                inputs.exposed_types,
            )
            .with_namespace_spellings(inputs.namespace_spellings.clone())
            .with_anonymous_namespaces(inputs.shadowed_in_anonymous_namespaces)
            .with_nested_abstract_aliases(
                &nested_abstract_classes(apis),
                inputs.nested_abstract_aliases,
            )
            .with_discarded_names(inputs.parsed_cpp_names),
            config,
            cpp_codegen_options,
            cxxgen_header_name,
            wchar_t_size: inputs.wchar_t_size,
            parse_cplusplus: inputs.parse_cplusplus,
            layout_rules: inputs.layout_rules,
            exception_classes: inputs.exception_classes,
            iterables: inputs.iterables,
            internal_linkage: inputs.internal_linkage,
            named_per_bridge: named_per_bridge(apis, config),
            synthesized_members: synthesized_members(apis),
        };
        // These have to come first: everything else may refer to them, and the
        // type definitions are emitted in the order they're pushed.
        gen.generate_unshadowing_aliases();
        // Before every wrapper, all of which may call it.
        gen.generate_exception_capture();
        // Before the wrappers which build `std::function`s from them.
        gen.generate_closures(apis)?;
        // The 'filter' on the following line is designed to ensure we don't accidentally
        // end up out of sync with needs_cpp_codegen
        gen.add_needs(apis.iter().filter(|api| api.needs_cpp_codegen()))?;
        // After the typedefs naming concrete types, which a range may be.
        gen.generate_iterables()?;
        gen.generate_container_sizes();
        gen.generate_pair_accessors()?;
        gen.generate_array_element_witnesses(apis);
        for name in inputs.initialized_variables {
            gen.generate_variable_use(name);
        }
        gen.generate_layout_assertions(inputs.layout_assertions);
        gen.generate_signature_checks(apis);
        gen.confirm_prelude_globals_free(inputs.global_cpp_names)?;
        Ok(gen.generate())
    }

    /// Refuses the bindings where C++ declares an item in the global
    /// namespace under a name one of the preludes they need defines there.
    fn confirm_prelude_globals_free(
        &self,
        global_cpp_names: &HashSet<String>,
    ) -> Result<(), ConvertErrorFromCpp> {
        let taken = self
            .additional_functions
            .iter()
            .flat_map(|extra| extra.headers.iter().chain(&extra.cpp_headers))
            .flat_map(Header::globals)
            .find(|name| global_cpp_names.contains(**name));
        taken.map_or(Ok(()), |name| {
            Err(ConvertErrorFromCpp::NameReservedForPrelude(
                (*name).to_string(),
            ))
        })
    }

    /// Emit the typedefs which let us name types whose own names are hidden by
    /// a variable, function or enumerator of the same name. See
    /// [`crate::conversion::codegen_cpp::type_to_cpp::UnshadowingAlias`].
    fn generate_unshadowing_aliases(&mut self) {
        if self.original_name_map.names_through_scopes() {
            self.additional_functions.push(ExtraCpp {
                headers: vec![Header::ScopePrelude],
                ..Default::default()
            });
        }
        let typedefs = self
            .original_name_map
            .unshadowing_aliases()
            .map(|(name, alias)| {
                // Name the target from the global namespace, so that the
                // typedef can't pick up a different type of the same name
                // nested inside the namespace we're about to reopen. Inside
                // the anonymous namespace declaring it, the unqualified name
                // finds that scope's own type first.
                let target = if alias.anonymous_namespaces.is_empty() {
                    alias.original.cpp()
                } else {
                    alias.original.in_its_namespace()
                };
                let typedef = format!(
                    "typedef {}{target} {};",
                    alias.tag.map_or_else(String::new, |tag| format!("{tag} ")),
                    alias.alias
                );
                // Emit the typedef in the type's own namespace, so that only
                // the final segment of its C++ name changes.
                let ns = self.original_name_map.namespace(name.get_namespace());
                // Each scope opened, outermost first: `None` for an
                // anonymous namespace.
                let mut scopes: Vec<Option<&str>> = Vec::new();
                let named = ns.split("::").filter(|s| !s.is_empty());
                for (outside, segment) in named.map(Some).chain(std::iter::once(None)).enumerate() {
                    let anonymous = alias
                        .anonymous_namespaces
                        .iter()
                        .filter(|at| **at == outside)
                        .count();
                    scopes.extend(std::iter::repeat_n(None, anonymous));
                    scopes.extend(segment.map(Some));
                }
                // Wrap innermost scope first, or a::b would come out as
                // `namespace b { namespace a { ... } }`.
                scopes
                    .into_iter()
                    .rev()
                    .fold(typedef, |inner, segment| match segment {
                        Some(segment) => format!("namespace {segment} {{ {inner} }}"),
                        None => format!("namespace {{ {inner} }}"),
                    })
            })
            .join("\n");
        if typedefs.is_empty() {
            return;
        }
        // The tag is the class-key of the type's definition. A header may also
        // declare the type with the other key, and clang then compares against
        // whichever declaration it did not silence, which a typedef here
        // cannot know: the mismatch is the header's own, so it stays silenced.
        self.additional_functions.push(ExtraCpp {
            type_definition: Some(format!(
                indoc! {"
                    #if defined(_MSC_VER)
                    #pragma warning(push)
                    #pragma warning(disable : 4099)
                    #elif defined(__clang__)
                    #pragma clang diagnostic push
                    #pragma clang diagnostic ignored \"-Wmismatched-tags\"
                    #endif
                    {}
                    #if defined(_MSC_VER)
                    #pragma warning(pop)
                    #elif defined(__clang__)
                    #pragma clang diagnostic pop
                    #endif"},
                typedefs
            )),
            ..Default::default()
        });
    }

    /// The C++ through which `throws!` functions hand Rust copies of the
    /// objects they throw, for what `exception!` registers: a holder with one
    /// entry per registered type, the function each wrapper's handlers call
    /// to fill one and the function which destroys one. Nothing where nothing
    /// is registered.
    ///
    /// The capture function runs inside a wrapper's handler, so `throw;`
    /// rethrows what is being handled. Each registered type gets its own
    /// nested `try`, so no two handlers of one `try` name one type however
    /// the spellings registered resolve. A class's copy is what a
    /// `catch (const T&)` would see, sliced to `T`, made by `T`'s copy
    /// constructor. A string is copied into a `std::string`. Both are owned
    /// by a `std::unique_ptr` until the holder takes them. A scalar or an enum
    /// is kept in a member of the holder, which the entry points at. It keeps
    /// nothing of the exception itself and allocates nothing unless some
    /// type matches. A copy which throws, or an allocation which fails,
    /// leaves that entry empty.
    fn generate_exception_capture(&mut self) {
        if self.exception_classes.is_empty() {
            return;
        }
        let copies_decl = generated_names::exception_copies(self.config);
        let copies = CppName::global(&copies_decl).cpp();
        let capture = generated_names::exception_capture(self.config);
        let destroy = generated_names::exception_destroy(self.config);
        let slot = generated_names::EXCEPTION_SLOT;
        // From the global namespace: a class named like one of the helpers'
        // own locals would otherwise be hidden by it.
        let global = |name: &QualifiedName| self.original_name_map.spell(name, NamePosition::Type);
        let mut assertions = Vec::new();
        let mut members = String::new();
        let mut captures = Vec::new();
        let mut destroys = Vec::new();
        let mut headers = vec![Header::System("memory"), Header::System("type_traits")];
        for (index, entry) in self.exception_classes.iter().enumerate() {
            match entry {
                ExceptionEntry::Class(name) => {
                    let spelling = self.original_name_map.cpp_name(name).written();
                    let class = global(name);
                    let directive = format!("exception!(\\\"{spelling}\\\") registers {spelling}");
                    assertions.push(format!(
                        "static_assert(sizeof({class}) > 0, \"{directive}, which must be a complete type.\");\n\
                         static_assert(!::std::is_abstract<{class}>::value, \"{directive}, which is abstract, so no copy of it can be made.\");\n\
                         static_assert(::std::is_copy_constructible<{class}>::value, \"{directive}, which autocxx copies when it is thrown: {spelling} has no accessible copy constructor.\");\n\
                         static_assert(::std::is_destructible<{class}>::value, \"{directive}, which autocxx copies when it is thrown: {spelling} has no accessible destructor.\");"
                    ));
                    captures.push(format!(
                        "try {{ throw; }} catch (const {class}& thrown) {{ try {{ \
                         ::std::unique_ptr<{class}> copy(new {class}(thrown)); \
                         if (*{slot} == nullptr) {{ *{slot} = new {copies}(); }} \
                         (*{slot})->copies[{index}] = copy.release(); \
                         }} catch (...) {{}} }} catch (...) {{}}"
                    ));
                    destroys.push(format!(
                        "delete static_cast<{class}*>(copies->copies[{index}]);"
                    ));
                }
                ExceptionEntry::Enum(name, copied) => {
                    let spelling = self.original_name_map.cpp_name(name).written();
                    let ty = global(name);
                    let repr = copied.repr.cpp_name();
                    let repr_written = repr.trim_start_matches("::");
                    add_header(&mut headers, Header::System("cstdint"));
                    assertions.push(format!(
                        "static_assert(sizeof({ty}) == sizeof({repr}), \"exception!(\\\"{spelling}\\\") registers {spelling}, which Rust reads as a {repr_written}.\");"
                    ));
                    let _ = write!(members, " {ty} value{index};");
                    captures.push(Self::exception_value_capture(&ty, index, &copies));
                }
                ExceptionEntry::Scalar { cpp, .. } => {
                    let ty = if cpp.ends_with("_t") {
                        add_header(&mut headers, Header::System("cstddef"));
                        add_header(&mut headers, Header::System("cstdint"));
                        CppName::std(cpp).cpp()
                    } else {
                        cpp.to_string()
                    };
                    let _ = write!(members, " {ty} value{index};");
                    captures.push(Self::exception_value_capture(&ty, index, &copies));
                }
                ExceptionEntry::Text(kinds) => {
                    add_header(&mut headers, Header::System("string"));
                    for kind in kinds {
                        let unfilled =
                            format!("*{slot} == nullptr || (*{slot})->copies[{index}] == nullptr");
                        // A null pointer has no text to copy.
                        let (handler, condition) = match kind {
                            ThrownText::StdString => ("const ::std::string& thrown", unfilled),
                            ThrownText::ConstCharPointer => (
                                "const char* thrown",
                                format!("thrown != nullptr && ({unfilled})"),
                            ),
                        };
                        captures.push(format!(
                            "try {{ throw; }} catch ({handler}) {{ try {{ \
                             if ({condition}) {{ \
                             ::std::unique_ptr<::std::string> copy(new ::std::string(thrown)); \
                             if (*{slot} == nullptr) {{ *{slot} = new {copies}(); }} \
                             (*{slot})->copies[{index}] = copy.release(); \
                             }} }} catch (...) {{}} }} catch (...) {{}}"
                        ));
                    }
                    destroys.push(format!(
                        "delete static_cast<::std::string*>(copies->copies[{index}]);"
                    ));
                }
            }
        }
        let count = self.exception_classes.iter().count();
        let assertions = assertions.join("\n");
        let captures = captures.join("\n");
        let destroys = destroys.join("\n");
        let destroys = if destroys.is_empty() {
            String::new()
        } else {
            format!("{destroys}\n")
        };
        let functions = for_generated_sources(&format!(
            "inline void {capture}({copies}** {slot}) noexcept {{\n{captures}\n}}\n\
             inline void {destroy}({copies}* copies) noexcept {{\n{destroys}delete copies;\n}}"
        ));
        let held = self
            .exception_classes
            .iter()
            .filter_map(|entry| match entry {
                ExceptionEntry::Enum(name, _) => Some(name),
                _ => None,
            });
        let definition = self.internal_linkage.scope_definition(
            held,
            format!("struct {copies_decl} {{ void* copies[{count}];{members} }};"),
        );
        self.additional_functions.push(ExtraCpp {
            type_definition: Some(format!(
                "{definition}\n\
                 {assertions}\n\
                 {functions}"
            )),
            headers,
            ..Default::default()
        });
    }

    /// The handler keeping a thrown `ty`, a scalar or an enum, in member
    /// `value{index}` of the holder, which entry `index` then points at.
    fn exception_value_capture(ty: &str, index: usize, copies: &str) -> String {
        let slot = generated_names::EXCEPTION_SLOT;
        format!(
            "try {{ throw; }} catch (const {ty}& thrown) {{ try {{ \
             if (*{slot} == nullptr) {{ *{slot} = new {copies}(); }} \
             (*{slot})->value{index} = thrown; \
             (*{slot})->copies[{index}] = &(*{slot})->value{index}; \
             }} catch (...) {{}} }} catch (...) {{}}"
        )
    }

    /// The C++ behind each `iterable!` range: a cursor holding the iterator
    /// and the sentinel, `iter` and `next`. `begin` and `end` are found as the
    /// probe found them; only they are looked up by argument-dependent lookup.
    /// The address is taken before advancing; the sentinel is only compared
    /// with `!=`.
    fn generate_iterables(&mut self) -> Result<(), ConvertErrorFromCpp> {
        if self.iterables.is_empty() {
            return Ok(());
        }
        let helpers_decl = generated_names::iterable_helpers(self.config);
        let helpers_name = CppName::global(&helpers_decl);
        let helpers_adl_begin = helpers_name.member_of_namespace("adl_begin").cpp();
        let helpers_adl_end = helpers_name.member_of_namespace("adl_end").cpp();
        let helpers_voider = helpers_name.member_of_namespace("voider").cpp();
        let helpers_first = helpers_name.member_of_namespace("first").cpp();
        let helpers_last = helpers_name.member_of_namespace("last").cpp();
        let helpers_at_least_forward = helpers_name.member_of_namespace("at_least_forward").cpp();
        let mut lines = vec![
            format!("namespace {helpers_decl} {{"),
            "using ::std::begin;".to_string(),
            "using ::std::end;".to_string(),
            "template <typename R> auto adl_begin(const R& r) -> decltype(begin(r)) { return begin(r); }".to_string(),
            "template <typename R> auto adl_end(const R& r) -> decltype(end(r)) { return end(r); }".to_string(),
            "template <typename R> auto first(const R& r, int) -> decltype(r.begin()) { return r.begin(); }".to_string(),
            format!("template <typename R> auto first(const R& r, long) -> decltype({helpers_adl_begin}(r)) {{ return {helpers_adl_begin}(r); }}"),
            "template <typename R> auto last(const R& r, int) -> decltype(r.end()) { return r.end(); }".to_string(),
            format!("template <typename R> auto last(const R& r, long) -> decltype({helpers_adl_end}(r)) {{ return {helpers_adl_end}(r); }}"),
            "template <typename...> struct voider { typedef void type; };".to_string(),
            "template <typename It, typename = void> struct at_least_forward : ::std::true_type {};".to_string(),
            format!("template <typename It> struct at_least_forward<It, typename {helpers_voider}<typename ::std::iterator_traits<It>::iterator_category>::type> : ::std::is_base_of<::std::forward_iterator_tag, typename ::std::iterator_traits<It>::iterator_category> {{}};"),
            "}".to_string(),
        ];
        let mut functions = Vec::new();
        for entry in self.iterables.iter() {
            let range = self
                .original_name_map
                .spell(&entry.range, NamePosition::ClassName);
            let item = self
                .original_name_map
                .spell_type(&entry.item, Render::Cpp(NamePosition::Type))?;
            let cursor_decl = &entry.cursor;
            let cursor_name = CppName::global(cursor_decl);
            let cursor = cursor_name.cpp();
            let cursor_current = cursor_name.member("current").cpp();
            let (directive, resolved) = match &entry.origin {
                IterableOrigin::Requested(request) => {
                    let directive = format!("autocxx: iterable!(\\\"{request}\\\")");
                    let resolved = format!(
                        "static_assert(::std::is_same<{range}, ::std::remove_cv<{request}>::type>::value, \"{directive} resolved to another type than {request}\");"
                    );
                    (directive, Some(resolved))
                }
                IterableOrigin::Automatic(container) => (
                    format!(
                        "autocxx: iterating the {} {}",
                        container.cpp_name(),
                        self.original_name_map.cpp_name(&entry.range).written()
                    ),
                    None,
                ),
            };
            let cursor_definition = format!(
                "struct {cursor_decl} {{ decltype({helpers_first}(::std::declval<const {range}&>(), 0)) current; decltype({helpers_last}(::std::declval<const {range}&>(), 0)) end; }};"
            );
            lines.push(match &entry.origin {
                // Its iterator is whatever the range's `begin` returns, which
                // may have internal linkage though the range has not. Only
                // the file cxx generates uses the cursor.
                IterableOrigin::Requested(_) => {
                    InternalLinkage::in_anonymous_namespace(&cursor_definition)
                }
                IterableOrigin::Automatic(_) => self
                    .internal_linkage
                    .scope_definition([&entry.range], cursor_definition),
            });
            lines.extend(resolved);
            lines.extend([
                format!(
                    "static_assert(::std::is_lvalue_reference<decltype(*::std::declval<decltype({cursor_current})&>())>::value, \"{directive}: dereferencing the iterator does not yield an lvalue reference, so there is no object for a Rust reference to refer to\");"
                ),
                format!(
                    "static_assert(!::std::is_volatile<::std::remove_reference<decltype(*::std::declval<decltype({cursor_current})&>())>::type>::value, \"{directive}: the elements are volatile, which a Rust reference cannot refer to\");"
                ),
                format!(
                    "static_assert({helpers_at_least_forward}<decltype({cursor_current})>::value, \"{directive}: the iterator's iterator_category is weaker than std::forward_iterator_tag, so an element need not outlive the step past it\");"
                ),
                format!(
                    "static_assert(::std::is_same<{item}, ::std::remove_cv<::std::remove_reference<decltype(*::std::declval<decltype({cursor_current})&>())>::type>::type>::value, \"{directive}: the iterator yields another type than the one autocxx found\");"
                ),
            ]);
            functions.extend([
                format!(
                    "inline ::std::unique_ptr<{cursor}> {}(const {range}& range) noexcept {{ return ::std::unique_ptr<{cursor}>(new {cursor}{{{helpers_first}(range, 0), {helpers_last}(range, 0)}}); }}",
                    entry.iter
                ),
                format!(
                    "inline const {item}* {}({cursor}& cursor) noexcept {{ if (!(cursor.current != cursor.end)) {{ return nullptr; }} const {item}* item = ::std::addressof(*cursor.current); ++cursor.current; return item; }}",
                    entry.next
                ),
            ]);
        }
        self.additional_functions.push(ExtraCpp {
            shared_declaration: Some(lines.join("\n")),
            declaration: Some(functions.join("\n")),
            headers: vec![
                Header::System("iterator"),
                Header::System("memory"),
                Header::System("type_traits"),
                Header::System("utility"),
            ],
            ..Default::default()
        });
        Ok(())
    }

    /// `new` of each standard container given it, value-initializing one on
    /// the heap, as a map's `new` does, with the allocation failing
    /// terminating the process. `len` and `is_empty` of each standard
    /// container given them: `size()`,
    /// converted to `std::size_t` by [`size_helpers`], and `empty()`. And the
    /// methods of each keyed container taking a key, over `find`, `count`,
    /// converted alike, and `equal_range`, whose ends start a walk with the
    /// cursor and `next` of the container's iteration, allocating the cursor
    /// as `iter` does: with the key types and functors autocxx accepts, none
    /// runs code which throws. A `_str` twin builds the
    /// `std::string` key from the Rust string's bytes, NUL bytes included;
    /// that allocation failing terminates the process, as each shim is
    /// `noexcept`.
    ///
    /// The methods changing a container take it as `Pin<&mut>` in Rust and
    /// as a non-const reference here: `try_insert` is `insert` answering
    /// `.second`, so a present key adds no node; a multi container's
    /// `insert` is `emplace`, its iterator discarded, a multimap's piecewise,
    /// a `_str`, `_str_value` or `_str_str_value` twin building the key, the
    /// mapped value or both in the node from bytes; `erase` answers its
    /// count, or for a unique container whether it was not zero; `clear` is
    /// `clear`. A sequence's `push_back` and `push_front` emplace at that
    /// end. Its `pop_back` and `pop_front` pop there only where `empty()`
    /// says there is an element, answering whether there was. A `_str` twin
    /// constructs the inserted `std::string` from the bytes, or builds the
    /// key `erase` looks up: `try_insert`'s builds the `std::string` before
    /// `insert`, so a key longer than the small-string buffer allocates a
    /// temporary even where it is present. A class `movable!` names arrives
    /// as the pointer Rust released, owned by a `std::unique_ptr` as the
    /// shim's first statement and moved from into the new element; a
    /// `static_assert` fails the build where its move constructor may throw.
    /// Its move assignment is not needed, as no element is assigned.
    /// Only the key types, functors and
    /// `std::allocator` autocxx checks are accepted, but `std::allocator` and
    /// copying a `std::string` throw where allocating fails and a destructor
    /// may throw: any exception which escapes terminates the process, as the
    /// shim is `noexcept`.
    fn generate_container_sizes(&mut self) {
        let helpers_decl = generated_names::size_helpers(self.config);
        let to_size_t = CppName::global(&helpers_decl)
            .member_of_namespace("to_size_t")
            .cpp();
        let mut lines = Vec::new();
        for (range, new) in self.iterables.constructions() {
            let range = self.original_name_map.spell(range, NamePosition::ClassName);
            let shim = &new.shim;
            lines.push(format!(
                "inline ::std::unique_ptr<{range}> {shim}() noexcept {{ return ::std::unique_ptr<{range}>(new {range}()); }}"
            ));
        }
        for (range, size) in self.iterables.sizes() {
            let range = self.original_name_map.spell(range, NamePosition::ClassName);
            if let Some(len) = &size.len {
                lines.push(format!(
                    "inline ::std::size_t {len}(const {range}& container) noexcept {{ return {to_size_t}(container.size()); }}"
                ));
            }
            if let Some(is_empty) = &size.is_empty {
                lines.push(format!(
                    "inline bool {is_empty}(const {range}& container) noexcept {{ return container.empty(); }}"
                ));
            }
        }
        let mut string_keys = false;
        for (range, lookup) in self.iterables.lookups() {
            let range_name = self.original_name_map.cpp_name(range);
            let range = range_name.render(Render::Cpp(NamePosition::ClassName));
            let key_type = range_name
                .member("key_type")
                .render(Render::Cpp(NamePosition::ClassName));
            let key = format!("const {key_type}& key");
            let mut shims = Vec::new();
            if let Some(contains) = &lookup.contains {
                shims.push((
                    contains,
                    "bool".to_string(),
                    "return container.find(key) != container.end();".to_string(),
                ));
            }
            if let Some(count) = &lookup.count {
                shims.push((
                    count,
                    "::std::size_t".to_string(),
                    format!("return {to_size_t}(container.count(key));"),
                ));
            }
            if let Some(get_all) = &lookup.get_all {
                let cursor = CppName::global(&get_all.cursor.to_string()).cpp();
                shims.push((
                    &get_all.shim,
                    format!("::std::unique_ptr<{cursor}>"),
                    format!(
                        "const auto found = container.equal_range(key); return ::std::unique_ptr<{cursor}>(new {cursor}{{found.first, found.second}});"
                    ),
                ));
            }
            for (shim, returns, body) in shims {
                let name = &shim.shim;
                lines.push(format!(
                    "inline {returns} {name}(const {range}& container, {key}) noexcept {{ {body} }}"
                ));
                if let Some(str_shim) = &shim.str_shim {
                    string_keys = true;
                    let callee = CppName::global(&name.to_string()).cpp();
                    lines.push(format!(
                        "inline {returns} {str_shim}(const {range}& container, ::rust::Str key) noexcept {{ return {callee}(container, {key_type}(key.data(), key.size())); }}"
                    ));
                }
            }
        }
        for (range, mutation) in self.iterables.mutations() {
            let range_name = self.original_name_map.cpp_name(range);
            let range = range_name.render(Render::Cpp(NamePosition::ClassName));
            let member = |name: &str| {
                range_name
                    .member(name)
                    .render(Render::Cpp(NamePosition::ClassName))
            };
            let value_type = member("value_type");
            let string = mutation
                .operand
                .as_ref()
                .is_some_and(|(_, form)| *form == InsertedValue::ByReference);
            let moved_element = mutation
                .operand
                .as_ref()
                .is_some_and(|(_, form)| *form == InsertedValue::Moved);
            let (moved_parameter, own_moved) = moved_value_parameter(&value_type);
            let inserted = if string {
                format!("const {value_type}& value")
            } else if moved_element {
                moved_parameter
            } else {
                format!("{value_type} value")
            };
            if let Some(cpp) = &mutation.moved {
                let (moved, moved_type) = match &mutation.mapped {
                    Some(_) => (vec!["insert"], "mapped_type"),
                    None => (
                        mutation
                            .mutators
                            .iter()
                            .filter(|(mutator, _)| {
                                matches!(mutator, Mutator::PushBack | Mutator::PushFront)
                            })
                            .map(|(mutator, _)| mutator.method())
                            .collect(),
                        "value_type",
                    ),
                };
                lines.push(nothrow_move_construction_assert(
                    &member(moved_type),
                    cpp,
                    &moved.join(" and "),
                    "the container",
                ));
            }
            let looked = format!("const {}& key", member("key_type"));
            let from_bytes =
                |name: &str| format!("{}(autocxx_str.data(), autocxx_str.size())", member(name));
            for (mutator, shim) in &mutation.mutators {
                let name = &shim.shim;
                let callee = CppName::global(&name.to_string()).cpp();
                let multi = mutation.container.is_multi();
                if let (Mutator::Insert, Some((_, form))) = (mutator, &mutation.mapped) {
                    string_keys |= string || *form == InsertedValue::ByReference;
                    lines.extend(multimap_insert_shims(&range_name, shim, string, *form));
                    continue;
                }
                // (returns, parameter, body, str twin's body)
                let (returns, parameter, body, str_body) = match mutator {
                    Mutator::TryInsert => (
                        "bool",
                        Some(&inserted),
                        "return container.insert(value).second;".to_string(),
                        format!("return container.insert({}).second;", from_bytes("value_type")),
                    ),
                    Mutator::Insert => (
                        "void",
                        Some(&inserted),
                        "static_cast<void>(container.emplace(value));".to_string(),
                        "static_cast<void>(container.emplace(autocxx_str.data(), autocxx_str.size()));"
                            .to_string(),
                    ),
                    Mutator::Erase if multi => (
                        "::std::size_t",
                        Some(&looked),
                        format!("return {to_size_t}(container.erase(key));"),
                        format!("return {callee}(container, {});", from_bytes("key_type")),
                    ),
                    Mutator::Erase => (
                        "bool",
                        Some(&looked),
                        "return container.erase(key) != 0;".to_string(),
                        format!("return {callee}(container, {});", from_bytes("key_type")),
                    ),
                    Mutator::Clear => ("void", None, "container.clear();".to_string(), String::new()),
                    Mutator::PushBack | Mutator::PushFront => {
                        let emplace = match mutator {
                            Mutator::PushBack => "emplace_back",
                            _ => "emplace_front",
                        };
                        let body = if moved_element {
                            format!("{own_moved}container.{emplace}({MOVED_VALUE});")
                        } else {
                            format!("container.{emplace}(value);")
                        };
                        (
                            "void",
                            Some(&inserted),
                            body,
                            format!(
                                "container.{emplace}(autocxx_str.data(), autocxx_str.size());"
                            ),
                        )
                    }
                    Mutator::PopBack | Mutator::PopFront => {
                        let pop = match mutator {
                            Mutator::PopBack => "pop_back",
                            _ => "pop_front",
                        };
                        (
                            "bool",
                            None,
                            format!(
                                "if (container.empty()) {{ return false; }} container.{pop}(); return true;"
                            ),
                            String::new(),
                        )
                    }
                };
                let parameter =
                    parameter.map_or(String::new(), |parameter| format!(", {parameter}"));
                lines.push(format!(
                    "inline {returns} {name}({range}& container{parameter}) noexcept {{ {body} }}"
                ));
                if let Some(str_shim) = &shim.str_shim {
                    string_keys = true;
                    lines.push(format!(
                        "inline {returns} {str_shim}({range}& container, ::rust::Str autocxx_str) noexcept {{ {str_body} }}"
                    ));
                }
            }
        }
        if lines.is_empty() {
            return;
        }
        lines.insert(0, size_helpers(&helpers_decl));
        let mut headers = vec![
            Header::System("cstddef"),
            Header::System("limits"),
            Header::System("type_traits"),
        ];
        if string_keys {
            headers.extend([Header::System("string"), Header::CxxH]);
        }
        if self
            .iterables
            .mutations()
            .any(|(_, mutation)| mutation.mapped.is_some())
        {
            headers.extend([Header::System("tuple"), Header::System("utility")]);
        }
        if self
            .iterables
            .mutations()
            .any(|(_, mutation)| mutation.moved.is_some())
        {
            headers.extend([Header::System("memory"), Header::System("utility")]);
        }
        if self
            .iterables
            .lookups()
            .any(|(_, lookup)| lookup.get_all.is_some())
            || self.iterables.constructions().next().is_some()
        {
            headers.push(Header::System("memory"));
        }
        self.additional_functions.push(ExtraCpp {
            declaration: Some(lines.join("\n")),
            headers,
            ..Default::default()
        });
    }

    /// `first` and `second` of each pair given them, each returning its member
    /// by reference. Each asserts that the member is the type autocxx found,
    /// neither a reference nor volatile.
    fn generate_pair_accessors(&mut self) -> Result<(), ConvertErrorFromCpp> {
        let mut lines = Vec::new();
        for (pair, accessors) in self.iterables.accessors() {
            let pair_name = self.original_name_map.cpp_name(pair);
            let pair_written = pair_name.written();
            for (member, accessor) in accessors.iter() {
                let member_type = self
                    .original_name_map
                    .spell_type(&accessor.member, Render::Cpp(NamePosition::Type))?;
                let declared = format!("decltype({})", pair_name.member(member).cpp());
                let directive = format!("autocxx: {member}() of {pair_written}");
                lines.extend([
                    format!(
                        "static_assert(!::std::is_reference<{declared}>::value && !::std::is_volatile<{declared}>::value, \"{directive}: the member is a reference or volatile, which a Rust reference cannot refer to\");"
                    ),
                    format!(
                        "static_assert(::std::is_same<{member_type}, ::std::remove_cv<{declared}>::type>::value, \"{directive}: the member has another type than the one autocxx found\");"
                    ),
                    format!(
                        "inline const {member_type}& {}(const {pair}& pair) noexcept {{ return *::std::addressof(pair.{member}); }}",
                        accessor.shim
                    ),
                ]);
            }
        }
        if lines.is_empty() {
            return Ok(());
        }
        self.additional_functions.push(ExtraCpp {
            declaration: Some(lines.join("\n")),
            headers: vec![Header::System("memory"), Header::System("type_traits")],
            ..Default::default()
        });
        Ok(())
    }

    // It's important to keep this in sync with Api::needs_cpp_codegen.
    fn add_needs<'b>(
        &mut self,
        apis: impl Iterator<Item = &'a Api<FnPhase>>,
    ) -> Result<(), ConvertErrorFromCpp> {
        let mut constructors_by_subclass: HashMap<SubclassName, Vec<&CppFunction>> = HashMap::new();
        let mut methods_by_subclass: HashMap<SubclassName, Vec<SubclassFunction>> = HashMap::new();
        let mut deferred_apis = Vec::new();
        for api in apis {
            match &api {
                Api::StringConstructor { .. } => self.generate_string_constructor(),
                Api::Function {
                    analysis:
                        FnAnalysis {
                            cpp_wrapper: Some(cpp_wrapper),
                            ignore_reason: Ok(()),
                            externally_callable: true,
                            kind,
                            ..
                        },
                    fun,
                    ..
                } => {
                    if let Provenance::SynthesizedSubclassConstructor(details) = &fun.provenance {
                        constructors_by_subclass
                            .entry(details.subclass.clone())
                            .or_default()
                            .push(&details.cpp_impl);
                    }
                    match self.assert_copy_or_move_constructible(kind, &fun.provenance, cpp_wrapper)
                    {
                        Some(guarded) => self.generate_cpp_function(&guarded)?,
                        None => self.generate_cpp_function(cpp_wrapper)?,
                    }
                }
                // The defining block made everything else about the type.
                Api::ExternCppType {
                    instantiation_typedef: Some(instantiation),
                    ..
                } => self.generate_typedef(api.name(), instantiation),
                Api::ConcreteType {
                    rs_definition,
                    cpp_definition,
                    function_value,
                    holder_surface,
                    ..
                } => {
                    let effective_cpp_definition = match (rs_definition, function_value) {
                        (Some(rs_definition), _) => Cow::Owned(
                            self.original_name_map
                                .spell_type(rs_definition, Render::Cpp(NamePosition::Type))?,
                        ),
                        (None, Some(signature)) => Cow::Owned(self.std_function(signature)?),
                        (None, None) => Cow::Borrowed(cpp_definition),
                    };

                    self.generate_typedef(api.name(), &effective_cpp_definition);
                    // A map's shims write its alias among their own lines.
                    if self.named_per_bridge.contains(api.name())
                        && !matches!(holder_surface, Some(HolderSurface::Map { .. }))
                    {
                        self.generate_bridge_alias(api.name());
                    }
                    match holder_surface {
                        Some(HolderSurface::SharedPtr { .. }) => {
                            self.generate_shared_ptr_shims(api.name());
                        }
                        Some(HolderSurface::UniquePtr { .. }) => {
                            self.generate_unique_ptr_shims(api.name());
                        }
                        Some(HolderSurface::WeakPtr { shared_holder, .. }) => {
                            self.generate_weak_ptr_shims(api.name(), shared_holder);
                        }
                        Some(HolderSurface::VectorOfPointers { .. }) => {
                            self.generate_vector_shims(api.name());
                        }
                        Some(HolderSurface::CustomPtr { payload_cpp, .. }) => {
                            let payload_cpp = self
                                .original_name_map
                                .spell_type(payload_cpp, Render::Cpp(NamePosition::Type))?;
                            self.generate_custom_ptr_shims(api.name(), &payload_cpp);
                        }
                        Some(HolderSurface::ConstRef { .. }) => {
                            self.generate_const_ref_shims(api.name());
                        }
                        Some(HolderSurface::Map {
                            lookup,
                            container,
                            construction,
                        }) => {
                            let policy = &self.config.unsafe_policy;
                            let (get, iter) = lookup.operations(policy);
                            let (copied_key, copied_value) = lookup.copied();
                            let insertion = lookup.insertion(policy).ok().map(|(_, _, form)| form);
                            let moved = match insertion {
                                Some(InsertedValue::Moved) => {
                                    lookup.value_cpp().map(ToString::to_string)
                                }
                                _ => None,
                            };
                            let shims = MapShims {
                                container: *container,
                                new: construction.new_fn().is_ok(),
                                get: get.is_ok(),
                                get_str: lookup.get_str(policy).is_some(),
                                index_mut: lookup.index_mut(policy).is_ok(),
                                iter: iter.is_ok(),
                                insertion,
                                erase: lookup.erase(policy).is_ok(),
                                moved,
                                enum_key: lookup.enum_key(),
                                keyed: lookup.takes_keys(policy),
                                string_key: lookup.string_key(),
                                get_copied: lookup
                                    .get_copied(policy)
                                    .and_then(Result::ok)
                                    .map(|(_, _, copied)| copied.repr),
                                copied_key: copied_key.map(|copied| copied.repr),
                                copied_value: copied_value.map(|copied| copied.repr),
                            };
                            self.generate_map_shims(api.name(), &shims);
                        }
                        None => {}
                    }
                }
                Api::CType { typename, .. } => self.generate_ctype_typedef(typename),
                Api::Subclass { .. } => deferred_apis.push(api),
                Api::RustSubclassFn {
                    subclass, details, ..
                } => {
                    methods_by_subclass
                        .entry(subclass.clone())
                        .or_default()
                        .push(SubclassFunction {
                            fun: &details.cpp_impl,
                            cpp_super_fn_name: details.cpp_super_fn_name.as_ref(),
                        });
                }
                Api::Struct {
                    name,
                    analysis:
                        PodAndDepAnalysis {
                            pod:
                                PodAnalysis {
                                    kind: TypeKind::Pod,
                                    ..
                                },
                            constructors,
                            ..
                        },
                    ..
                } => {
                    let cpp_name = self.original_name_map.cpp_name(&name.name);
                    if constructors.destructor_omitted_as_trivial {
                        self.generate_trivial_destructor_assertion(&cpp_name);
                    }
                    self.generate_pod_assertion(&cpp_name);
                }
                _ => panic!("Should have filtered on needs_cpp_codegen"),
            }
        }

        for api in deferred_apis {
            match api {
                Api::Subclass {
                    name,
                    superclass,
                    analysis,
                } => self.generate_subclass(
                    superclass,
                    analysis,
                    name,
                    constructors_by_subclass
                        .swap_remove(name)
                        .unwrap_or_default(),
                    methods_by_subclass.swap_remove(name).unwrap_or_default(),
                )?,
                _ => panic!("Unexpected deferred API"),
            }
        }
        Ok(())
    }

    fn generate(&self) -> Option<CppFilePair> {
        if self.additional_functions.is_empty() {
            None
        } else {
            let headers = self.collect_headers(|additional_need| &additional_need.headers);
            let cpp_headers = self.collect_headers(|additional_need| &additional_need.cpp_headers);
            let type_definitions = self.concat_additional_items(|x| x.type_definition.as_ref());
            let shared_declarations =
                self.concat_additional_items(|x| x.shared_declaration.as_ref());
            let declarations =
                for_generated_sources(&self.concat_additional_items(|x| x.declaration.as_ref()));
            // After the inclusions, so that a header can define the macro which
            // silences it.
            let standard_check = self
                .parse_cplusplus
                .map(standard_check::standard_check)
                .unwrap_or_default();
            let header_name = self
                .cpp_codegen_options
                .autocxxgen_header_namer
                .name_header(self.config.get_mod_name().to_string());
            // Keyed by the configuration like the helpers' names, so that a
            // translation unit can include the headers of several blocks but
            // defines one block's helpers once whatever its headers are named.
            let guard = self.config.uniquify_name_per_mod("AUTOCXX_GENERATED");
            // Silenced throughout: what this names, it names for the bindings
            // rather than as a use. clang reports a deprecated member's use in
            // a class's implicit constructors where the class is declared, so
            // the user's headers are read inside the silencing too.
            let body = silence_availability(&format!(
                "{}\n{standard_check}{type_definitions}\n{shared_declarations}\n{declarations}",
                self.inclusions,
            ));
            let declarations = format!(
                "{GENERATED_FILE_HEADER}\n#ifndef {guard}\n#define {guard}\n\n{headers}\n{body}\n#endif // {guard}\n",
            );
            log::info!("Additional C++ decls:\n{declarations}");
            let implementation = if self
                .additional_functions
                .iter()
                .any(|x| x.definition.is_some())
            {
                let definitions = self.concat_additional_items(|x| x.definition.as_ref());
                let definitions = format!(
                    "{GENERATED_FILE_HEADER}\n{}{}",
                    define_generated_source(),
                    silence_availability(&format!(
                        "#include \"{header_name}\"\n{cpp_headers}\n{definitions}"
                    ))
                );
                log::info!("Additional C++ defs:\n{definitions}");
                Some(definitions.into_bytes())
            } else {
                None
            };
            Some(CppFilePair {
                header: declarations.into_bytes(),
                implementation,
                header_name,
            })
        }
    }

    fn collect_headers<F>(&self, filter: F) -> String
    where
        F: Fn(&ExtraCpp) -> &[Header],
    {
        let cpp_headers: HashSet<_> = self
            .additional_functions
            .iter()
            .flat_map(|x| filter(x).iter())
            .filter(|x| !self.cpp_codegen_options.suppress_system_headers || !x.is_system())
            .collect(); // uniqify
        cpp_headers
            .iter()
            .map(|x| x.include_stmt(self.cpp_codegen_options, self.cxxgen_header_name))
            .join("\n")
    }

    fn concat_additional_items<F>(&self, field_access: F) -> String
    where
        F: FnMut(&ExtraCpp) -> Option<&String>,
    {
        let mut s = self
            .additional_functions
            .iter()
            .flat_map(field_access)
            .join("\n");
        s.push('\n');
        s
    }

    /// Define the never-called by-value function which tells cxx that an
    /// array element is trivially movable.
    ///
    /// `inline`, and in the header rather than the implementation, because cxx
    /// calls it from a shim of its own: the definition has to be visible
    /// wherever that shim is compiled. See
    /// [`crate::conversion::array_witness::array_element_witnesses`] for why
    /// saying it at all is necessary.
    /// For each closure signature, the copyable C++ callable which a
    /// `std::function` parameter is built from: see
    /// [`crate::conversion::analysis::fun::function_wrapper::ClosureGlue`].
    ///
    /// Every copy shares one heap node holding the `rust::Box` of the Rust
    /// closure and a reference count, so the closure is dropped once, with
    /// the last copy, on whichever thread releases it. The count is a
    /// `std::atomic` rather than a `std::shared_ptr`'s, whose libstdc++
    /// implementation updates it non-atomically when it judges the program
    /// single-threaded, while C++ may copy and call these from threads the
    /// standard library did not start. As for `std::shared_ptr` and Rust's
    /// `Arc`: a new reference is taken relaxed, from a reference already
    /// held; the last release is acquire-release, so every use by other
    /// copies happens before the node is deleted. A call takes a reference of
    /// its own first and releases it after the trampoline returns: the
    /// closure may release the last `std::function` holding this callable,
    /// and its captures must outlive the call. A moved-from callable is empty
    /// and is never called; `std::function` calls only the target it holds.
    fn generate_closures(&mut self, apis: &ApiVec<FnPhase>) -> Result<(), ConvertErrorFromCpp> {
        for glue in closure_glue(apis) {
            let (ret, params) =
                function_wrapper_cpp::closure_signature(&glue, &self.original_name_map)?;
            let holder = &glue.holder;
            let global_holder = CppName::global(holder).cpp();
            let callable = glue.callable();
            let trampoline = CppName::global(&glue.trampoline()).cpp();
            let declared_params = params
                .iter()
                .enumerate()
                .map(|(i, ty)| format!("{ty} arg{i}"))
                .join(", ");
            let args = std::iter::once("*owner.target->holder".to_string())
                .chain((0..params.len()).map(|i| format!("arg{i}")))
                .join(", ");
            self.additional_functions.push(ExtraCpp {
                shared_declaration: Some(format!(
                    "struct {holder};\n\
                     class {callable} {{\n\
                     struct node {{\n\
                     ::std::atomic<::std::size_t> refs;\n\
                     ::rust::Box<{global_holder}> holder;\n\
                     explicit node(::rust::Box<{global_holder}> boxed) noexcept : refs(1), holder(::std::move(boxed)) {{}}\n\
                     }};\n\
                     static void release(node* n) noexcept {{ if (n && n->refs.fetch_sub(1, ::std::memory_order_acq_rel) == 1) delete n; }}\n\
                     struct reference {{\n\
                     node* target;\n\
                     explicit reference(node* n) noexcept : target(n) {{ if (target) target->refs.fetch_add(1, ::std::memory_order_relaxed); }}\n\
                     ~reference() {{ release(target); }}\n\
                     reference(const reference&) = delete;\n\
                     reference& operator=(const reference&) = delete;\n\
                     }};\n\
                     node* node_;\n\
                     explicit {callable}(node* n) noexcept : node_(n) {{}}\n\
                     public:\n\
                     static {callable} from(::rust::Box<{global_holder}> boxed) {{ return {callable}(new node(::std::move(boxed))); }}\n\
                     {callable}(const {callable}& other) noexcept : node_(other.node_) {{ if (node_) node_->refs.fetch_add(1, ::std::memory_order_relaxed); }}\n\
                     {callable}({callable}&& other) noexcept : node_(other.node_) {{ other.node_ = nullptr; }}\n\
                     {callable}& operator=(const {callable}& other) noexcept {{ if (other.node_) other.node_->refs.fetch_add(1, ::std::memory_order_relaxed); node* old = node_; node_ = other.node_; release(old); return *this; }}\n\
                     {callable}& operator=({callable}&& other) noexcept {{ if (this != &other) {{ node* old = node_; node_ = other.node_; other.node_ = nullptr; release(old); }} return *this; }}\n\
                     ~{callable}() {{ release(node_); }}\n\
                     {ret} operator()({declared_params}) const;\n\
                     }};"
                )),
                definition: Some(format!(
                    "{ret} {}({declared_params}) const {{\n\
                     const reference owner(node_);\n\
                     return {trampoline}({args});\n\
                     }}",
                    defined_name(Some(&CppName::global(&callable)), "operator()")
                )),
                headers: vec![
                    Header::System("atomic"),
                    Header::System("cstddef"),
                    Header::System("functional"),
                    Header::System("utility"),
                    Header::CxxH,
                ],
                cpp_headers: vec![Header::CxxgenH],
                ..Default::default()
            });
        }
        Ok(())
    }

    fn generate_array_element_witnesses(&mut self, apis: &ApiVec<FnPhase>) {
        for name in array_element_witnesses(apis) {
            let cpp_name = self.original_name_map.spell(&name, NamePosition::Type);
            let witness = witness_name(self.config, &name);
            self.additional_functions.push(ExtraCpp {
                declaration: Some(format!("inline void {witness}({cpp_name}) {{}}")),
                ..Default::default()
            });
        }
    }

    /// Say in C++ what autocxx measured each type to be.
    ///
    /// The size clang reported when it parsed the header is the size of the
    /// Rust storage a caller allocates for one of these, and the generated C++
    /// constructs the object in that storage. This is where the C++ compiler
    /// which will do the constructing is asked whether it agrees - it is
    /// reading the same declarations through its own options, its own standard
    /// library and its own ABI rules, none of which have to be the ones clang
    /// was given.
    fn generate_layout_assertions(&mut self, assertions: &HashMap<QualifiedName, LayoutAssertion>) {
        // Only where Rust reads members in place: an opaque type's bytes are
        // never read by member, and its size is asserted below.
        let members_read_in_place = assertions.values().any(|assertion| {
            !(assertion.fields.is_empty()
                && assertion.bases.is_empty()
                && assertion.bitfields.is_empty())
        });
        if members_read_in_place {
            // Read by every translation unit, as the layout assertions are.
            self.additional_functions.push(ExtraCpp {
                shared_declaration: Some(ProbeNames::new(self.config).check(self.layout_rules)),
                headers: vec![Header::System("cstddef")],
                ..Default::default()
            });
        }
        for (name, assertion) in assertions {
            let name = self.original_name_map.cpp_name(name);
            let cpp_name = name.cpp();
            let written = name.written();
            let size = assertion.size;
            let align = assertion.align;
            let size_message = format!(
                "autocxx sized {written} at {size} bytes, which is what clang \
                 measured when it read this header. This compiler makes it \
                 something else, and Rust owns storage of the size autocxx \
                 recorded. {LAYOUT_REMEDY}"
            );
            let align_message = format!(
                "autocxx aligned {written} to {align} bytes, which is what \
                 clang measured when it read this header. This compiler makes \
                 it something else. {LAYOUT_REMEDY}"
            );
            let mut declaration = format!(
                "static_assert(sizeof({cpp_name}) == {size}, \"{size_message}\");\n\
                 static_assert(alignof({cpp_name}) == {align}, \"{align_message}\");"
            );
            let mut headers = Vec::new();
            if let Some(underlying) = assertion.enum_underlying {
                let underlying_type = format!("::std::underlying_type<{cpp_name}>::type");
                let (condition, spelled) = match underlying {
                    EnumUnderlying::Bool => (
                        format!("::std::is_same<{underlying_type}, bool>::value"),
                        "bool".to_string(),
                    ),
                    EnumUnderlying::Integer(repr) => (
                        format!(
                            "sizeof({underlying_type}) == {} && \
                             ::std::is_signed<{underlying_type}>::value == {}",
                            repr.size(),
                            repr.is_signed()
                        ),
                        format!(
                            "a{} {}-byte integer",
                            if repr.is_signed() {
                                " signed"
                            } else {
                                "n unsigned"
                            },
                            repr.size()
                        ),
                    ),
                    // By identity: each character type is its own type, and
                    // bindgen cannot tell whether `wchar_t` is signed.
                    EnumUnderlying::Character(character) => {
                        let cpp = character.cpp_name();
                        match character {
                            EnumCharacter::Char(repr) => (
                                format!(
                                    "::std::is_same<{underlying_type}, {cpp}>::value && \
                                     ::std::is_signed<{underlying_type}>::value == {}",
                                    repr.is_signed()
                                ),
                                format!(
                                    "{cpp} ({})",
                                    if repr.is_signed() {
                                        "signed"
                                    } else {
                                        "unsigned"
                                    }
                                ),
                            ),
                            _ => (
                                format!("::std::is_same<{underlying_type}, {cpp}>::value"),
                                cpp.to_string(),
                            ),
                        }
                    }
                };
                let message = format!(
                    "autocxx reads and writes values of {written} as {spelled}, which is \
                     the underlying type clang reported when it read this header. This \
                     compiler gives it another. {LAYOUT_REMEDY}"
                );
                let _ = write!(declaration, "\nstatic_assert({condition}, \"{message}\");");
                headers.push(Header::System("type_traits"));
            }
            let bitfields = Self::bitfield_type_assertions(&name, assertion);
            if !bitfields.is_empty() {
                let _ = write!(declaration, "\n{bitfields}");
                headers.push(Header::System("type_traits"));
            }
            let offsets = Self::field_offset_assertions(&name, assertion);
            if !offsets.is_empty() {
                let _ = write!(declaration, "\n{}", allow_offsetof_on_any_class(&offsets));
                headers.push(Header::System("cstddef"));
            }
            // Read by every translation unit, so that each compiler reading
            // the header is held to the layout.
            self.additional_functions.push(ExtraCpp {
                shared_declaration: Some(declaration),
                headers,
                ..Default::default()
            });
        }
    }

    /// `static_assert`s holding the declared type of each public bitfield of a
    /// by-value type to what its generated getter reads it as: as wide, and
    /// sign-extended exactly where the type, or an enum's underlying type, is
    /// signed. A getter which zero-extends a signed bitfield reads -1 as a
    /// positive number. A bitfield as wide as its type has no bits to extend
    /// into, so only its size is held. `decltype` of a bitfield names its
    /// declared type. Signedness is read off whether -1 converts to a negative
    /// value: `std::is_signed` is false for `__int128` in strict standard
    /// modes, and `bool` goes through `unsigned char` because MSVC warns about
    /// comparing it.
    fn bitfield_type_assertions(name: &CppName, assertion: &LayoutAssertion) -> String {
        let written = name.written();
        let mut code = String::new();
        for bitfield in assertion
            .bitfields
            .iter()
            .filter(|bitfield| bitfield.is_public)
        {
            let member = &bitfield.cpp_name;
            let declared = format!("decltype({})", name.member(member).cpp());
            let value = format!(
                "::std::conditional<::std::is_enum<{declared}>::value, \
                 ::std::underlying_type<{declared}>, \
                 ::std::common_type<{declared}>>::type::type"
            );
            let value = format!(
                "::std::conditional<::std::is_same<{value}, bool>::value, unsigned char, \
                 {value}>::type"
            );
            let size = bitfield.value_size;
            let signed = bitfield.sign_extends;
            let full_width = usize::try_from(bitfield.width).is_ok_and(|width| width >= size * 8);
            let read_as = if full_width {
                ""
            } else if signed {
                " and sign-extends it"
            } else {
                " and zero-extends it"
            };
            let message = format!(
                "autocxx reads bitfield {member} of {written} as a {size}-byte \
                 value{read_as}. This compiler declares it otherwise, so Rust would \
                 read a value other than the one C++ stored. Please report it, with \
                 the declaration of {written}, and use generate! rather than \
                 generate_pod! for it meanwhile."
            );
            if !code.is_empty() {
                code.push('\n');
            }
            let condition = if full_width {
                format!("sizeof({declared}) == {size}")
            } else {
                format!(
                    "sizeof({declared}) == {size} && \
                     (static_cast<{value}>(-1) < static_cast<{value}>(0)) == {signed}"
                )
            };
            let _ = write!(code, "static_assert({condition}, \"{message}\");");
        }
        code
    }

    /// `static_assert`s holding this compiler to the offset clang measured for
    /// each public member of a by-value type which Rust reads in place.
    ///
    /// The Rust half compares the generated struct with clang; this compares
    /// clang with the compiler which builds the C++, which reads the header
    /// under its own options and ABI. A private member cannot be named here.
    fn field_offset_assertions(name: &CppName, assertion: &LayoutAssertion) -> String {
        // MSVC resolves `offsetof(struct ::A, m)` to whatever hides `A`.
        let cpp_name = name.render(Render::Cpp(NamePosition::ClassName));
        let written = name.written();
        let mut code = String::new();
        for field in assertion.fields.iter().filter(|field| field.is_public) {
            let member = &field.cpp_name;
            let offset = field.offset;
            let message = format!(
                "autocxx placed {member} of {written} at byte {offset}, which is \
                 where clang put it when it read this header. This compiler puts \
                 it somewhere else, and Rust reads and writes it in place. \
                 {LAYOUT_REMEDY}"
            );
            if !code.is_empty() {
                code.push('\n');
            }
            let _ = write!(
                code,
                "static_assert(offsetof({cpp_name}, {member}) == {offset}, \"{message}\");"
            );
        }
        code
    }

    /// Hold each function which takes or returns a map specialization to the
    /// declaration it binds: see [`SignatureCheck`].
    ///
    /// A check whose types cannot be spelled is left out rather than failing
    /// the bindings, as is the whole lot where no function has one, so a
    /// bridge binding no map gets nothing here.
    fn generate_signature_checks(&mut self, apis: &ApiVec<FnPhase>) {
        let traits = generated_names::signature_traits(self.config);
        let traits_cpp = CppName::global(&traits);
        let mut member_checks = 0;
        let mut checks = Vec::new();
        for api in apis.iter() {
            let Api::Function {
                analysis:
                    FnAnalysis {
                        signature_check: Some(check),
                        ignore_reason: Ok(()),
                        externally_callable: true,
                        ..
                    },
                ..
            } = api
            else {
                continue;
            };
            for position in &check.positions {
                if let Some(text) =
                    self.signature_check(&traits_cpp, check, position, &mut member_checks)
                {
                    checks.push(text);
                }
            }
        }
        if checks.is_empty() {
            return;
        }
        self.additional_functions.push(ExtraCpp {
            shared_declaration: Some(format!(
                "{}\n{}",
                signature_traits_definition(&traits),
                checks.join("\n")
            )),
            headers: vec![Header::System("cstddef"), Header::System("type_traits")],
            ..Default::default()
        });
    }

    /// The C++ asserting one position of `check`.
    ///
    /// For a member function the assertion is the value of a class template
    /// whose partial specialization applies only where `&Class::name` names
    /// one function. A member bindgen did not parse can still make the name an
    /// overload set, and taking the address of one outside a template is an
    /// error rather than something to assert about.
    fn signature_check(
        &self,
        traits: &CppName,
        check: &SignatureCheck,
        position: &CheckedPosition,
        member_checks: &mut usize,
    ) -> Option<String> {
        let expected =
            self.declared_type_to_cpp(&position.declared, Render::Cpp(NamePosition::Type))?;
        let expected_written = self.declared_type_to_cpp(&position.declared, Render::Written)?;
        let (function, address) = match &check.target {
            SignatureCheckTarget::Function { ns, name } => {
                let function = self.original_name_map.name_in(ns, name);
                let address = format!("&{}", function.cpp());
                (function, address)
            }
            SignatureCheckTarget::Method { class, name } => (
                self.original_name_map.cpp_name(class).member(name),
                format!("&C::{name}"),
            ),
        };
        let function = function.written();
        let (subject, query) = match position.position {
            Position::Param(index) => (
                format!("parameter {index} of {function}"),
                format!("param_is<{index}, {expected}>"),
            ),
            Position::Return => (
                format!("the return type of {function}"),
                format!("return_is<{expected}>"),
            ),
        };
        let message = format!(
            "autocxx bound {subject} as {expected_written}, which is what clang said it was \
             when it read this header. This compiler gives {function} something else \
             there. {LAYOUT_REMEDY}"
        );
        Some(match &check.target {
            SignatureCheckTarget::Function { .. } => format!(
                "static_assert({}(static_cast<decltype({address})>(nullptr)), \"{message}\");",
                traits.member(&query).cpp()
            ),
            SignatureCheckTarget::Method { class, .. } => {
                let name = generated_names::member_signature_check(self.config, *member_checks);
                let name_cpp = CppName::global(&name).cpp();
                *member_checks += 1;
                let class = self.original_name_map.spell(class, NamePosition::Type);
                let true_type = CppName::std("true_type").cpp();
                let integral_constant = CppName::std("integral_constant").cpp();
                let single = traits.member("single").cpp();
                let query = traits.member(&query).cpp();
                format!(
                    "template <class C, class = void> struct {name} : {true_type} {{}};\n\
                     template <class C> struct {name}<C, decltype({single}({address}))> \
                     : {integral_constant}<bool, {query}(static_cast<decltype({address})>(nullptr))> {{}};\n\
                     static_assert({name_cpp}<{class}>::value, \"{message}\");"
                )
            }
        })
    }

    /// How C++ spells a position's declared type. `None` where it cannot.
    fn declared_type_to_cpp(&self, declared: &DeclaredType, render: Render) -> Option<String> {
        if !declared.rvalue_reference {
            return self.original_name_map.spell_type(&declared.ty, render).ok();
        }
        let (pointee, is_mut) = match &declared.ty {
            syn::Type::Ptr(ptr) => (&ptr.elem, ptr_is_mut(&ptr.mutability)),
            syn::Type::Reference(reference) => (&reference.elem, reference.mutability.is_some()),
            _ => return None,
        };
        self.original_name_map
            .spell_pointee(pointee, is_mut, render)
            .ok()
            .map(|pointee| format!("{pointee}&&"))
    }

    fn generate_pod_assertion(&mut self, name: &CppName) {
        let written = name.written();
        let name = name.cpp();
        // These assertions are generated by cxx for trivial ExternTypes but
        // *only if* such types are used as trivial types in the cxx::bridge.
        // It's possible for types which we generate to be used even without
        // passing through the cxx::bridge, and as we generate Drop impls, that
        // can result in destructors for nested types being called multiple times
        // if we represent them as trivial types. So generate an extra
        // assertion to make sure.
        let declaration = Some(format!("static_assert(::rust::IsRelocatable<{name}>::value, \"type {written} should be trivially move constructible and trivially destructible to be used with generate_pod! in autocxx\");"));
        self.additional_functions.push(ExtraCpp {
            shared_declaration: declaration,
            headers: vec![Header::CxxH],
            ..Default::default()
        });
    }

    /// Say in C++ what the trivial-destructor analysis assumed about this
    /// type, for a type where it concluded that no `impl Drop` was needed.
    ///
    /// This is not the same claim as the relocatability assertion above, and
    /// neither one covers the other. That one is cxx's `IsRelocatable`, which
    /// a user may opt into by hand - `using IsRelocatable = std::true_type;`
    /// on the type, or a `rust::IsRelocatable` specialization - so it does not
    /// establish anything about the destructor. This one asks the question we
    /// actually relied on, of the language rather than of a trait anyone may
    /// answer for. It matters because the analysis has a blind spot: where
    /// bindgen replaced a field's type with a blob of bytes, C++'s rules were
    /// run over a fiction, and a type which owns something with a destructor
    /// can come out looking trivially destructible. Rust would then never run
    /// that destructor, and nothing would say so. Now C++ does.
    fn generate_trivial_destructor_assertion(&mut self, name: &CppName) {
        let written = name.written();
        let name = name.cpp();
        let declaration = Some(format!(
            "static_assert(::std::is_trivially_destructible<{name}>::value, \"autocxx generated no destructor call for {written}, because it worked out that C++ destroys one trivially, and this assertion says C++ disagrees. Something {written} owns - most likely through a member whose type bindgen replaced with a blob of bytes - has a destructor which does work, and Rust would never have run it. Use generate! rather than generate_pod! for this type.\");"
        ));
        self.additional_functions.push(ExtraCpp {
            shared_declaration: declaration,
            headers: vec![Header::System("type_traits")],
            ..Default::default()
        });
    }

    /// Ask C++ whether the class a copy or move constructor wrapper builds can
    /// be built that way, and say why autocxx thought so where it cannot.
    ///
    /// autocxx decides which special members a class has from its members,
    /// and a member whose type bindgen could not represent arrives as a blob
    /// of bytes, which it takes to be copyable and movable. Where the member
    /// is neither, C++ deletes the class's copy or move constructor, and the
    /// wrapper would fail to compile with nothing to say what to do. Returns
    /// the wrapper rewritten to assert that C++ can build the class from the
    /// very argument it passes, and to name the constructor only where it can,
    /// so that the assertion is the one error.
    fn assert_copy_or_move_constructible(
        &self,
        kind: &FnKind,
        provenance: &Provenance,
        cpp_wrapper: &CppFunction,
    ) -> Option<CppFunction> {
        let FnKind::TraitMethod {
            kind: method_kind,
            impl_for,
            ..
        } = kind
        else {
            return None;
        };
        let (member, able, verb) = match method_kind {
            TraitMethodKind::CopyConstructor => ("copy", "copyable", "copied"),
            TraitMethodKind::MoveConstructor => ("move", "movable", "moved"),
            _ => return None,
        };
        let CppFunctionBody::PlacementNew(ns, id) = &cpp_wrapper.payload else {
            return None;
        };
        let cpp_name = self.original_name_map.cpp_name(impl_for).written();
        let remedy = if matches!(provenance, Provenance::Bindgen) {
            format!(
                "The header declares this {member} constructor of {cpp_name}, and C++ cannot call it here: one declared `= default` is deleted where a member cannot be {verb}. No directive removes a constructor the header declares: the declaration has to go, or {cpp_name} has to be left out of the bindings."
            )
        } else {
            let synthesized = self.synthesized_members.get(impl_for);
            let default_constructor = synthesized.is_some_and(|s| s.default_constructor);
            let destructor = synthesized.is_some_and(|s| s.destructor);
            let withdrawn = match (default_constructor, destructor) {
                (false, false) => "copy and move constructors",
                (true, false) => "default, copy and move constructors",
                (false, true) => "copy and move constructors and destructor",
                (true, true) => "default, copy and move constructors and destructor",
            };
            let not_destroyed = if destructor {
                format!(" A {cpp_name} Rust owns outside a UniquePtr is then never destroyed.")
            } else {
                String::new()
            };
            format!(
                "Write block_constructors!(\\\"{}\\\") to stop autocxx generating the {withdrawn} C++ declares implicitly for {cpp_name}; what the header declares stays.{not_destroyed}",
                impl_for.to_cpp_name()
            )
        };
        // `block_constructors!` withdraws the vector support with the
        // members it withdraws.
        let also = if member == "move" && matches!(provenance, Provenance::Bindgen) {
            " A class C++ cannot move also fails in the std::vector support cxx generates for it, which no directive turns off."
        } else {
            ""
        };
        let message = format!(
            "autocxx assumed {cpp_name} is {able}, as it does when it cannot see inside one of its members, and C++ says it is not. {remedy}{also}"
        );
        let mut guarded = cpp_wrapper.clone();
        guarded.payload = CppFunctionBody::PlacementNewIf(ns.clone(), id.clone(), message);
        Some(guarded)
    }

    fn generate_string_constructor(&mut self) {
        let makestring_name = generated_names::make_string_function(self.config);
        let unique_ptr = CppName::std("unique_ptr").cpp();
        let string = CppName::std("string").cpp();
        let make_unique = CppName::std("make_unique").cpp();
        let declaration = Some(format!("inline {unique_ptr}<{string}> {makestring_name}(::rust::Str str) {{ return {make_unique}<{string}>({string}(str)); }}"));
        self.additional_functions.push(ExtraCpp {
            declaration,
            headers: vec![
                Header::System("memory"),
                Header::System("string"),
                Header::CxxH,
            ],
            ..Default::default()
        });
    }

    fn generate_cpp_function(&mut self, details: &CppFunction) -> Result<(), ConvertErrorFromCpp> {
        self.additional_functions
            .push(self.generate_cpp_function_inner(
                details,
                false,
                &ConversionDirection::RustCallsCpp,
                false,
                None,
            )?);
        Ok(())
    }

    fn generate_cpp_function_inner(
        &self,
        details: &CppFunction,
        avoid_this: bool,
        conversion_direction: &ConversionDirection,
        requires_rust_declarations: bool,
        force_name: Option<&CppEffectiveName>,
    ) -> Result<ExtraCpp, ConvertErrorFromCpp> {
        // Spelled into every pointer the body takes to the function it calls.
        let cc = details.calling_convention.cpp_declarator_prefix();
        let cc = cc.as_str();
        // Even if the original function call is in a namespace,
        // we generate this wrapper in the global namespace.
        // We could easily do this the other way round, and when
        // cxx::bridge comes to support nested namespace mods then
        // we wil wish to do that to avoid name conflicts. However,
        // at the moment this is simpler because it avoids us having
        // to generate namespace blocks in the generated C++.
        let is_a_method = !avoid_this
            && matches!(
                details.kind,
                CppFunctionKind::Method
                    | CppFunctionKind::ConstMethod
                    | CppFunctionKind::Constructor
            );
        let name = force_name.map_or_else(
            || details.wrapper_function_name.to_string(),
            |n| n.to_string_for_cpp_generation().to_string(),
        );
        let get_arg_name = |counter: usize| -> String {
            if is_a_method && counter == 0 {
                // The receiver, under the name the `cxx::bridge` declaration
                // of this same function gives it - see `RECEIVER_ARG_NAME`.
                RECEIVER_ARG_NAME.to_string()
            } else {
                format!("arg{counter}")
            }
        };
        // If this returns a non-POD value, we may instead wish to emplace
        // it into a parameter, let's see.
        let args: Result<Vec<_>, _> = details
            .argument_conversion
            .iter()
            .enumerate()
            .map(|(counter, ty)| {
                Ok(format!(
                    "{} {}",
                    match conversion_direction {
                        ConversionDirection::RustCallsCpp =>
                            ty.unconverted_type(&self.original_name_map)?,
                        ConversionDirection::CppCallsCpp =>
                            ty.converted_type(&self.original_name_map)?,
                        ConversionDirection::CppCallsRust => ty
                            .inverse()
                            .ok_or(ConvertErrorFromCpp::NonInvertibleConversion)?
                            .unconverted_type(&self.original_name_map)?,
                    },
                    get_arg_name(counter)
                ))
            })
            .collect();
        let mut args = args?;
        // The hidden parameter through which a `throws!` function's wrapper
        // hands back the copies it made. Never forwarded: the call below is
        // built from `argument_conversion` alone.
        let exception_slot = details.catches_exceptions && !self.exception_classes.is_empty();
        if exception_slot {
            args.push(format!(
                "{}** {}",
                CppName::global(&generated_names::exception_copies(self.config)).cpp(),
                generated_names::EXCEPTION_SLOT
            ));
        }
        let args = args.join(", ");
        let default_return = match details.kind {
            CppFunctionKind::SynthesizedConstructor => "",
            _ => "void",
        };
        let ret_type = details
            .return_conversion
            .as_ref()
            .and_then(|x| match conversion_direction {
                ConversionDirection::RustCallsCpp => {
                    if x.populate_return_value() {
                        Some(x.converted_type(&self.original_name_map))
                    } else {
                        None
                    }
                }
                ConversionDirection::CppCallsCpp => {
                    Some(x.unconverted_type(&self.original_name_map))
                }
                ConversionDirection::CppCallsRust => Some(
                    x.inverse()
                        .ok_or(ConvertErrorFromCpp::NonInvertibleConversion)
                        .and_then(|x| x.converted_type(&self.original_name_map)),
                ),
            })
            .unwrap_or_else(|| Ok(default_return.to_string()))?;
        let constness = match details.kind {
            CppFunctionKind::ConstMethod => " const",
            _ => "",
        };
        // Only ever non-empty when we're overriding a ref-qualified virtual
        // method in a subclass, where the override has to repeat the
        // qualifier - google/autocxx#837.
        let ref_qualifier = match details.ref_qualifier {
            CppRefQualifier::None => "",
            CppRefQualifier::LValue => " &",
            CppRefQualifier::RValue => " &&",
        };
        // Only ever non-empty for a subclass peer's override of a superclass
        // virtual method - see `CppFunction::is_virtual_override`. It belongs
        // on the declaration alone; C++ rejects it on the out-of-line
        // definition below.
        let override_keyword = if details.is_virtual_override {
            " override"
        } else {
            ""
        };
        // Only ever non-empty for a subclass peer's override of a superclass
        // virtual method which promises not to throw - see
        // `override_exception_specification`. Unlike `override` it belongs on
        // the out-of-line definition too: C++ requires every declaration of a
        // function to carry a compatible specification.
        let exception_specification = match details.exception_specification {
            CppExceptionSpecification::None => "",
            CppExceptionSpecification::Noexcept => " noexcept",
        };
        // An override repeats the convention of the function it overrides,
        // on its definition too.
        let override_convention = if details.is_virtual_override { cc } else { "" };
        let declaration = format!(
            "{ret_type} {override_convention}{name}({args}){constness}{ref_qualifier}{exception_specification}{override_keyword}"
        );
        let qualification = details
            .qualification
            .as_ref()
            .map(|class| self.original_name_map.respelled(class));
        let qualified_name = defined_name(qualification.as_ref(), &name);
        let qualified_declaration = format!(
            "{ret_type} {override_convention}{qualified_name}({args}){constness}{ref_qualifier}{exception_specification}"
        );
        // Whether there's a placement param in which to put the return value
        let placement_param =
            details
                .argument_conversion
                .iter()
                .enumerate()
                .find_map(|(counter, conv)| {
                    if conv.is_placement_parameter() {
                        Some(get_arg_name(counter))
                    } else {
                        None
                    }
                });
        // Arguments to underlying function call
        let arg_list: Result<Vec<_>, _> = details
            .argument_conversion
            .iter()
            .enumerate()
            .map(|(counter, conv)| match conversion_direction {
                ConversionDirection::RustCallsCpp => {
                    conv.cpp_conversion(&get_arg_name(counter), &self.original_name_map, false)
                }
                // A `_super` helper's reference to the caller's pointer, which
                // the rvalue reference the superclass method takes binds only
                // once it is moved from.
                ConversionDirection::CppCallsCpp
                    if conv.passes_rvalue_reference_through_reference() =>
                {
                    Ok(Some(format!(
                        "{}({})",
                        CppName::std("move").cpp(),
                        get_arg_name(counter)
                    )))
                }
                ConversionDirection::CppCallsCpp => Ok(Some(get_arg_name(counter))),
                ConversionDirection::CppCallsRust => conv
                    .inverse()
                    .ok_or(ConvertErrorFromCpp::NonInvertibleConversion)
                    .and_then(|conv| {
                        conv.cpp_conversion(&get_arg_name(counter), &self.original_name_map, false)
                    }),
            })
            .collect();
        let mut arg_list = arg_list?.into_iter().flatten();
        let receiver = if is_a_method { arg_list.next() } else { None };
        if matches!(&details.payload, CppFunctionBody::ConstructSuperclass(_)) {
            arg_list.next();
        }
        let arg_list = match details.pass_obs_field {
            PassObsField::ByReference => std::iter::once("*obs".to_string())
                .chain(arg_list)
                .join(","),
            PassObsField::ByPointer => std::iter::once("obs.operator->()".to_string())
                .chain(arg_list)
                .join(","),
            PassObsField::No => arg_list.join(", "),
        };
        // Whether we emit a global placement new, and therefore need <new> for
        // its declaration.
        let mut need_placement_new = false;
        let mut need_construct_if = false;
        // Whether we call `autocxx_destroyer`, and therefore need its definition.
        let mut need_destroy = false;
        // The declaration of the typed pointer a call goes through, for the
        // bodies which make one.
        let callee_type = || -> Result<(String, String), ConvertErrorFromCpp> {
            let ret = match &details.return_conversion {
                Some(ret) => ret.unconverted_type(&self.original_name_map)?,
                None => "void".to_string(),
            };
            let params: Result<Vec<_>, _> = details
                .argument_conversion
                .iter()
                .skip(usize::from(is_a_method))
                .map(|conv| conv.converted_type(&self.original_name_map))
                .collect();
            Ok((ret, params?.join(", ")))
        };
        let mut callee_declaration = String::new();
        let mut typed_callee: Option<TypedCallee> = None;
        let payload = &details.payload;
        let (mut underlying_function_call, field_assignments, need_allocators) = match payload {
            CppFunctionBody::Cast => (arg_list, String::new(), false),
            CppFunctionBody::FunctionValueCall => (
                format!(
                    "({})({arg_list})",
                    receiver.expect("a call of a std::function with no receiver")
                ),
                String::new(),
                false,
            ),
            CppFunctionBody::FunctionValueIsEmpty => (
                format!(
                    "!({})",
                    receiver.expect("a std::function test with no receiver")
                ),
                String::new(),
                false,
            ),
            CppFunctionBody::FunctionValueFromPointer => (arg_list, String::new(), false),
            CppFunctionBody::FunctionValueCopy => (
                receiver.expect("a copy of a std::function with no receiver"),
                String::new(),
                false,
            ),
            CppFunctionBody::PlacementNew(ns, id) => {
                let ty_id = QualifiedName::new(ns, id.clone());
                let ty_id = self.original_name_map.spell(&ty_id, NamePosition::Type);
                // `::new` (not plain `new`) so that we always get the global
                // placement operator new from <new>. A class-specific
                // `operator new` hides all the global forms, including the
                // placement one, so unqualified `new (ptr) T(...)` would either
                // fail to compile or call the wrong operator.
                // https://github.com/google/autocxx/issues/1342
                // The `void*` keeps a global `operator new(std::size_t, T*)`
                // from being a better match than the placement form.
                need_placement_new = true;
                let receiver = receiver.ok_or(ConvertErrorFromCpp::UnsupportedReceiver)?;
                (
                    format!("::new (static_cast<void*>({receiver})) {ty_id}({arg_list})"),
                    String::new(),
                    false,
                )
            }
            CppFunctionBody::PlacementNewIf(ns, id, message) => {
                let ty_id = self
                    .original_name_map
                    .spell(&QualifiedName::new(ns, id.clone()), NamePosition::Type);
                need_placement_new = true;
                need_construct_if = true;
                // The argument exactly as the constructor is given it, so that
                // its constness and value category pick the same constructor.
                let constructible =
                    format!("::std::is_constructible<{ty_id}, decltype(({arg_list}))>::value");
                (
                    format!(
                        "static_assert({constructible}, \"{message}\"); ::autocxx_construct_if<{constructible}>::construct<{ty_id}>({}, {arg_list})",
                        receiver.unwrap()
                    ),
                    String::new(),
                    false,
                )
            }
            CppFunctionBody::Destructor => {
                need_destroy = true;
                (
                    format!("::autocxx_destroyer::destroy({arg_list})"),
                    String::new(),
                    false,
                )
            }
            CppFunctionBody::FunctionCall(ns, id) => {
                if let Some(receiver) = receiver {
                    (
                        format!(
                            "{receiver}.{}({arg_list})",
                            id.to_string_for_cpp_generation()
                        ),
                        String::new(),
                        false,
                    )
                } else {
                    let underlying_function_call = self
                        .original_name_map
                        .name_in(ns, id.to_string_for_cpp_generation())
                        .cpp();
                    // Qualified, so that argument-dependent lookup adds no
                    // candidate whose signature does not compile.
                    (
                        format!("{underlying_function_call}({arg_list})"),
                        String::new(),
                        false,
                    )
                }
            }
            CppFunctionBody::FunctionPointerCall(ns, id) => {
                let (ret, params) = callee_type()?;
                let target = self
                    .original_name_map
                    .name_in(ns, id.to_string_for_cpp_generation())
                    .cpp();
                typed_callee = Some(render_declaration(&TypedPointer {
                    calling_convention: cc,
                    member_of: None,
                    ret: &ret,
                    trailing_return: false,
                    params: &params,
                    qualifiers: "",
                    initializer: &target,
                }));
                (format!("{TYPED_CALLEE}({arg_list})"), String::new(), false)
            }
            CppFunctionBody::MemberPointerCall {
                class,
                method,
                receiver_mutability,
            } => {
                let receiver = receiver.expect("a member function call with no receiver");
                let (ret, params) = callee_type()?;
                let class = self.original_name_map.cpp_name(class);
                let constness = match receiver_mutability {
                    ReceiverMutability::Const => " const",
                    ReceiverMutability::Mutable => "",
                };
                typed_callee = Some(render_declaration(&TypedPointer {
                    calling_convention: cc,
                    member_of: Some(&class.render(Render::Cpp(NamePosition::ClassName))),
                    ret: &ret,
                    trailing_return: false,
                    params: &params,
                    qualifiers: constness,
                    initializer: &format!(
                        "&{}",
                        class.member(method.to_string_for_cpp_generation()).cpp()
                    ),
                }));
                (
                    format!("(({receiver}).*{TYPED_CALLEE})({arg_list})"),
                    String::new(),
                    false,
                )
            }
            CppFunctionBody::BaseClassMethodCall {
                base: base_name,
                base_cpp_spelling,
                method: id,
                receiver_mutability,
                named_through,
            } => {
                let base = named_through.as_ref().map_or_else(
                    || self.base_class(base_name, base_cpp_spelling),
                    |(class, spelling)| self.base_class(class, spelling),
                );
                // On the receiver cast to the base, rather than on the
                // receiver itself. `self.foo(args)` would let anything the
                // receiver's own class declares under that name decide what is
                // called - a data member, a nested type, an enumerator, or a
                // member function template, which bindgen does not report at
                // all - and the answer would not be the member whose signature
                // this wrapper was built from. The cast moves the lookup into
                // the base, where it finds that member; it is not a qualified
                // call, `self.Base::foo(args)`, which would settle the name
                // and lose the virtual dispatch with it.
                let receiver = receiver.expect("a base class method call with no receiver");
                let constness = match receiver_mutability {
                    ReceiverMutability::Const => "const ",
                    ReceiverMutability::Mutable => "",
                };
                (
                    format!(
                        "static_cast<{constness}{}&>({receiver}).{}({arg_list})",
                        base.cpp(),
                        id.to_string_for_cpp_generation()
                    ),
                    String::new(),
                    false,
                )
            }
            // The pointer's type is the member's own as C++ declares it, so
            // taking the address selects exactly that member or fails to
            // compile, whatever else of its name the base declares. Every name
            // is qualified from the global namespace, so neither class's scope
            // decides what one means.
            CppFunctionBody::InheritedOverloadCall {
                base: base_name,
                base_cpp_spelling,
                method,
                receiver_mutability,
                signature,
                postfix,
                named_through,
            } => {
                let signature =
                    signature
                        .as_deref()
                        .ok_or(ConvertErrorFromCpp::InheritedOverloadInexact(
                            "its signature was not analyzed".to_string(),
                        ))?;
                let (signature, arg_list) = with_postfix_int(signature, arg_list, *postfix);
                let signature = &signature;
                let base = self.base_class(base_name, base_cpp_spelling);
                let named_on = named_through.as_ref().map_or_else(
                    || base.clone(),
                    |(class, spelling)| self.base_class(class, spelling),
                );
                typed_callee = Some(self.typed_member_pointer_named_on(
                    cc,
                    &base,
                    &named_on,
                    method,
                    signature,
                    ConvertErrorFromCpp::InheritedOverloadInexact,
                )?);
                let receiver = receiver.expect("an inherited overload call with no receiver");
                let cast_constness = match receiver_mutability {
                    ReceiverMutability::Const => "const ",
                    ReceiverMutability::Mutable => "",
                };
                // Named on the importer, the pointer may be to a member of
                // either class, and only the importer has both.
                let receiver = if named_through.is_some() {
                    format!("({receiver})")
                } else {
                    format!("static_cast<{cast_constness}{}&>({receiver})", base.cpp())
                };
                (
                    format!("({receiver}.*{TYPED_CALLEE})({arg_list})"),
                    String::new(),
                    false,
                )
            }
            CppFunctionBody::InstantiationMemberCall {
                class,
                method,
                is_static,
                signature,
                by_name,
                postfix,
            } => {
                let signature =
                    signature
                        .as_deref()
                        .ok_or(ConvertErrorFromCpp::InstantiationMemberInexact(
                            "its signature was not analyzed".to_string(),
                        ))?;
                let (signature, arg_list) = with_postfix_int(signature, arg_list, *postfix);
                let signature = &signature;
                let class = self.original_name_map.cpp_name(class);
                let method_name = method.to_string_for_cpp_generation();
                let member = class.member(method_name).cpp();
                if *by_name {
                    let typed = if *is_static {
                        self.typed_function_pointer(
                            cc,
                            &class.member(method_name),
                            signature,
                            ConvertErrorFromCpp::InstantiationMemberInexact,
                        )?
                    } else {
                        self.typed_member_pointer(
                            cc,
                            &class,
                            method,
                            signature,
                            ConvertErrorFromCpp::InstantiationMemberInexact,
                        )?
                    };
                    callee_declaration = format!(
                        "{}auto const {SOLE_CALLEE} = &{member}; \
                         static_cast<void>({TYPED_CALLEE}); static_cast<void>({SOLE_CALLEE}); ",
                        typed.declaration
                    );
                    let call = if *is_static {
                        format!("{member}({arg_list})")
                    } else {
                        let receiver =
                            receiver.ok_or(ConvertErrorFromCpp::InstantiationMemberInexact(
                                "it has no receiver".to_string(),
                            ))?;
                        format!("({receiver}).{method_name}({arg_list})")
                    };
                    (call, String::new(), false)
                } else if *is_static {
                    typed_callee = Some(self.typed_function_pointer(
                        cc,
                        &class.member(method_name),
                        signature,
                        ConvertErrorFromCpp::InstantiationMemberInexact,
                    )?);
                    (format!("{TYPED_CALLEE}({arg_list})"), String::new(), false)
                } else {
                    typed_callee = Some(self.typed_member_pointer(
                        cc,
                        &class,
                        method,
                        signature,
                        ConvertErrorFromCpp::InstantiationMemberInexact,
                    )?);
                    let receiver =
                        receiver.ok_or(ConvertErrorFromCpp::InstantiationMemberInexact(
                            "it has no receiver".to_string(),
                        ))?;
                    (
                        format!("(({receiver}).*{TYPED_CALLEE})({arg_list})"),
                        String::new(),
                        false,
                    )
                }
            }
            CppFunctionBody::ExactMemberCall {
                class,
                method,
                signature,
            } => {
                let class = self.original_name_map.cpp_name(class);
                typed_callee = Some(self.typed_member_pointer(
                    cc,
                    &class,
                    method,
                    signature,
                    if *method == CppEffectiveName::of_call_operator() {
                        ConvertErrorFromCpp::OverloadedCallOperatorInexact
                    } else {
                        ConvertErrorFromCpp::OverloadInexact
                    },
                )?);
                let receiver = receiver.expect("an exact member call with no receiver");
                (
                    format!("(({receiver}).*{TYPED_CALLEE})({arg_list})"),
                    String::new(),
                    false,
                )
            }
            CppFunctionBody::ExactFunctionCall {
                ns,
                class,
                function,
                signature,
            } => {
                let target = match class {
                    Some(class) => self
                        .original_name_map
                        .cpp_name(class)
                        .member(function.to_string_for_cpp_generation()),
                    None => self
                        .original_name_map
                        .name_in(ns, function.to_string_for_cpp_generation()),
                };
                typed_callee = Some(self.typed_function_pointer(
                    cc,
                    &target,
                    signature,
                    ConvertErrorFromCpp::OverloadInexact,
                )?);
                (format!("{TYPED_CALLEE}({arg_list})"), String::new(), false)
            }
            // Not through a pointer to member function: MSVC refuses
            // `&C::operator T` for a class `T` in a function which also
            // placement-news a `T` (C2738), which is how a class returned by
            // value reaches Rust.
            CppFunctionBody::ConversionFunctionCall { target } => {
                let receiver = receiver.expect("a conversion function call with no receiver");
                (
                    format!(
                        "({receiver}).operator {}()",
                        target
                            .try_render(GeneratedStyle::GLOBAL_CLANG)
                            .map_err(|reason| {
                                ConvertErrorFromCpp::ConversionTargetNotSpellable {
                                    target: target.render(Style::CLANG),
                                    reason: reason.to_string(),
                                }
                            })?
                    ),
                    String::new(),
                    false,
                )
            }
            // The analysis makes every such body a method's, so the operands
            // are the receiver and the one argument.
            CppFunctionBody::NonMemberComparison {
                operator,
                call,
                receiver_by_value,
            } => {
                let receiver = receiver.ok_or_else(|| {
                    ConvertErrorFromCpp::ComparisonOperatorInexact("it has no receiver".to_string())
                })?;
                match call {
                    NonMemberComparisonCall::Named {
                        ns,
                        class,
                        signature,
                    } => {
                        let signature = signature.as_ref().ok_or_else(|| {
                            ConvertErrorFromCpp::ComparisonOperatorInexact(
                                "its signature was not analyzed".to_string(),
                            )
                        })?;
                        let target = self.original_name_map.name_in(
                            ns,
                            crate::parse_callbacks::comparison_operator_cpp_name(*operator),
                        );
                        typed_callee = Some(self.typed_non_member_comparison_pointer(
                            cc,
                            &target,
                            &self.original_name_map.cpp_name(class),
                            signature,
                            *receiver_by_value,
                        )?);
                        (
                            format!("{TYPED_CALLEE}({receiver}, {arg_list})"),
                            String::new(),
                            false,
                        )
                    }
                    // Infix, so that argument-dependent lookup finds a hidden
                    // friend.
                    NonMemberComparisonCall::Infix => {
                        let infix = crate::parse_callbacks::comparison_operator_cpp_name(*operator)
                            .trim_start_matches("operator");
                        (
                            format!("({receiver}) {infix} ({arg_list})"),
                            String::new(),
                            false,
                        )
                    }
                    NonMemberComparisonCall::Withheld(_) => {
                        return Err(ConvertErrorFromCpp::ComparisonOperatorInexact(
                            "it is withheld".to_string(),
                        ))
                    }
                }
            }
            CppFunctionBody::OperatorCall {
                operator,
                call,
                receiver: position,
                receiver_by_value,
            } => {
                let receiver = receiver.ok_or_else(|| {
                    ConvertErrorFromCpp::OperatorInexact("it has no receiver".to_string())
                })?;
                let name = overloaded_operator_cpp_name(*operator);
                // The operands in the order C++ takes them.
                let (first, second) = match position {
                    OperatorReceiver::First => {
                        (receiver, (!arg_list.is_empty()).then_some(arg_list))
                    }
                    OperatorReceiver::Second | OperatorReceiver::Streamed => {
                        (arg_list, Some(receiver))
                    }
                };
                let call = match call {
                    OperatorCall::Named {
                        ns,
                        class,
                        signature,
                    } => {
                        let signature = signature.as_ref().ok_or_else(|| {
                            ConvertErrorFromCpp::OperatorInexact(
                                "its signature was not analyzed".to_string(),
                            )
                        })?;
                        let target = self.original_name_map.name_in(ns, name);
                        typed_callee = Some(self.typed_non_member_operator_pointer(
                            cc,
                            &target,
                            &self.original_name_map.cpp_name(class),
                            signature,
                            *position,
                            *receiver_by_value,
                        )?);
                        let operands = std::iter::once(first).chain(second).join(", ");
                        format!("{TYPED_CALLEE}({operands})")
                    }
                    // A postfix operator's, with the `int` it is told apart by.
                    OperatorCall::Qualified(ns) => {
                        let target = self.original_name_map.name_in(ns, name).cpp();
                        format!("{target}({first}, 0)")
                    }
                    OperatorCall::Member { base: None } => format!("({first}).{name}(0)"),
                    OperatorCall::Member {
                        base: Some((base, receiver_mutability)),
                    } => {
                        let constness = match receiver_mutability {
                            ReceiverMutability::Const => "const ",
                            ReceiverMutability::Mutable => "",
                        };
                        format!(
                            "static_cast<{constness}{}&>({first}).{name}(0)",
                            base.as_str()
                        )
                    }
                    // Argument-dependent lookup finds a hidden friend here,
                    // and the operands' types select it.
                    OperatorCall::Infix => {
                        operator_expression(*operator, name, &first, second.as_deref())
                    }
                    // Argument-dependent lookup again, of non-members alone.
                    OperatorCall::NonMember => {
                        let operands = std::iter::once(first)
                            .chain(second)
                            .chain(is_postfix(*operator).then(|| "0".to_string()))
                            .join(", ");
                        let call = format!("{name}({operands})");
                        let (ret, _) = callee_type()?;
                        callee_declaration = format!(
                            "static_assert(::std::is_same<decltype({call}), {ret}>::value, \
                             \"autocxx binds {name} on this class template instantiation as the \
                             class template declares it, returning {ret}. The instantiation \
                             declares it with another return type.\"); "
                        );
                        call
                    }
                    OperatorCall::Withheld(_) => {
                        return Err(ConvertErrorFromCpp::OperatorInexact(
                            "it is withheld".to_string(),
                        ))
                    }
                };
                (call, String::new(), false)
            }
            // The receiver has already been converted to whatever C++ needs to
            // read a member off it, which for the `const T&` an accessor takes
            // is `(*autocxx_gen_this)`.
            CppFunctionBody::FieldRead(field) => (
                format!("{}.{field}", receiver.expect("an accessor is a method")),
                String::new(),
                false,
            ),
            CppFunctionBody::FieldWrite(field) => (
                format!(
                    "{}.{field} = {arg_list}",
                    receiver.ok_or(ConvertErrorFromCpp::UnsupportedReceiver)?
                ),
                String::new(),
                false,
            ),
            CppFunctionBody::Assignment { class, signature } => {
                let signature = signature.as_deref().ok_or_else(|| {
                    ConvertErrorFromCpp::AssignmentInexact(
                        "its signature was not analyzed".to_string(),
                    )
                })?;
                typed_callee = Some(self.typed_member_pointer(
                    cc,
                    &self.original_name_map.cpp_name(class),
                    &CppEffectiveName::of_assignment_operator(),
                    signature,
                    ConvertErrorFromCpp::AssignmentInexact,
                )?);
                let receiver = receiver.ok_or(ConvertErrorFromCpp::UnsupportedReceiver)?;
                (
                    format!("(({receiver}).*{TYPED_CALLEE})({arg_list})"),
                    String::new(),
                    false,
                )
            }
            // The variable itself. The return conversion wraps this in
            // whatever gets it to Rust - for a non-POD type, construction of
            // the holder which refers to it.
            CppFunctionBody::VariableRead { name, .. } => {
                (self.variable_name(name), String::new(), false)
            }
            CppFunctionBody::VariableWrite(name) => (
                format!("{} = {arg_list}", self.variable_name(name)),
                String::new(),
                false,
            ),
            // `addressof`, because a class may overload `operator&`.
            CppFunctionBody::VariableAddress(name) => (
                format!("::std::addressof({})", self.variable_name(name)),
                String::new(),
                false,
            ),
            CppFunctionBody::StaticMethodCall(ns, ty_id, fn_id) => {
                // The bindgen name flattens nesting - a `struct B` inside
                // `struct A` is `A_B` - so joining the namespace to it would
                // emit `A_B::f()`, which names nothing in C++. Ask the name
                // map for the C++ spelling instead; it restores the nesting
                // and already carries the namespace.
                let ty_name = QualifiedName::new(ns, ty_id.clone());
                let underlying_function_call = self
                    .original_name_map
                    .cpp_name(&ty_name)
                    .member(fn_id.to_string_for_cpp_generation())
                    .cpp();
                (
                    format!("{underlying_function_call}({arg_list})"),
                    String::new(),
                    false,
                )
            }
            CppFunctionBody::ConstructSuperclass(_) => (String::new(), arg_list, false),
            // Named from the global namespace, or the type's own namespaces
            // could offer a template of that name, which explicit template
            // arguments leave to compete.
            CppFunctionBody::AllocUninitialized(ty) => {
                let namespaced_ty = self.original_name_map.spell(ty, NamePosition::Type);
                (
                    format!("::autocxx_new_appropriately<{namespaced_ty}>();"),
                    String::new(),
                    true,
                )
            }
            CppFunctionBody::FreeUninitialized(ty) => (
                format!(
                    "::autocxx_delete_appropriately<{}>(arg0);",
                    self.original_name_map.spell(ty, NamePosition::Type)
                ),
                String::new(),
                true,
            ),
        };
        let mut typed_callee_trait = String::new();
        let returned_check = match (&details.returned_instantiation, &conversion_direction) {
            (Some(declared), ConversionDirection::RustCallsCpp) => {
                let unsupported = || {
                    ConvertErrorFromCpp::UnsupportedType(
                        quote::ToTokens::to_token_stream(&declared.ty).to_string(),
                    )
                };
                let expected = self
                    .declared_type_to_cpp(declared, Render::Cpp(NamePosition::Type))
                    .ok_or_else(unsupported)?;
                let written = self
                    .declared_type_to_cpp(declared, Render::Written)
                    .ok_or_else(unsupported)?;
                let is_destructible = CppName::std("is_destructible").cpp();
                let false_type = CppName::std("false_type").cpp();
                let true_type = CppName::std("true_type").cpp();
                let is_same = CppName::std("is_same").cpp();
                let function = details.original_cpp_name.to_string_for_cpp_generation();
                // A data member named alone is its declared type to
                // `decltype`; the reference an accessor returns is that of the
                // member access as an lvalue expression, which is
                // parenthesized ([dcl.type.decltype]/1).
                let returns_reference = match &declared.ty {
                    syn::Type::Reference(_) => true,
                    syn::Type::Path(path) => {
                        crate::conversion::type_helpers::extract_pinned_mutable_reference_type(path)
                            .is_some()
                    }
                    _ => false,
                };
                let checked = if returns_reference
                    && matches!(details.payload, CppFunctionBody::FieldRead(_))
                {
                    format!("({underlying_function_call})")
                } else {
                    underlying_function_call.clone()
                };
                let destructible = match &declared.ty {
                    syn::Type::Path(by_value)
                        if crate::conversion::type_helpers::extract_pinned_mutable_reference_type(
                            by_value,
                        )
                        .is_none() =>
                    {
                        format!(
                        "static_assert({is_destructible}<{expected}>::value, \
                         \"autocxx binds the return of {function} as a std::unique_ptr, which \
                         destroys it: {written} has no destructor this code may call.\"); "
                        )
                    }
                    _ => String::new(),
                };
                // Through a typed pointer the call returns what the pointer's
                // type spells, so a check of the call would compare that type
                // with itself. Asked instead is whether the callee has a
                // declaration of the pointer's type, before the pointer is
                // declared: a compiler stopping at the pointer has then given
                // the reason already.
                match &typed_callee {
                    Some(callee @ TypedCallee { pointer_type, .. }) => {
                        let trait_name = format!("{name}_declared");
                        let selected = callee.selected_as("AutocxxP");
                        typed_callee_trait = format!(
                            "template <typename AutocxxP, typename = void> struct {trait_name} \
                             : {false_type} {{}}; \
                             template <typename AutocxxP> struct {trait_name}<AutocxxP, \
                             decltype(static_cast<void>({selected}))> \
                             : {true_type} {{}}; "
                        );
                        let trait_cpp = CppName::global(&trait_name).cpp();
                        format!(
                            "static_assert({trait_cpp}<{pointer_type}>::value, \
                             \"autocxx bound the return of {function} as {written}, which is what clang \
                             said it was when it read this header, and calls {function} through a pointer \
                             of the type clang read, the one this assertion names. This compiler declares \
                             no {function} of that type.\"); {destructible}"
                        )
                    }
                    None => format!(
                        "static_assert({is_same}<decltype({checked}), {expected}>::value, \
                         \"autocxx bound the return of {function} as {written}, which is what clang said it was \
                         when it read this header. This compiler gives it another type.\"); {destructible}"
                    ),
                }
            }
            _ => String::new(),
        };
        if let Some(ret) = &details.return_conversion {
            let call_itself = match conversion_direction {
                ConversionDirection::RustCallsCpp => {
                    ret.cpp_conversion(&underlying_function_call, &self.original_name_map, true)?
                }
                ConversionDirection::CppCallsCpp => Some(underlying_function_call),
                ConversionDirection::CppCallsRust => ret
                    .inverse()
                    .ok_or(ConvertErrorFromCpp::NonInvertibleConversion)?
                    .cpp_conversion(&underlying_function_call, &self.original_name_map, true)?,
            }
            .expect(
                "Expected some conversion type for return value which resulted in a parameter name",
            );

            underlying_function_call = match placement_param {
                Some(placement_param) => {
                    let tyname = self
                        .original_name_map
                        .spell_type(&ret.cxxbridge_type(), Render::Cpp(NamePosition::Type))?;
                    // `::new` for the same reason as in `PlacementNew` above.
                    need_placement_new = true;
                    format!("::new (static_cast<void*>({placement_param})) {tyname}({call_itself})")
                }
                None => format!("return {call_itself}"),
            };
        }
        if !underlying_function_call.is_empty() {
            underlying_function_call = format!("{underlying_function_call};");
        }
        // Everything the call and its conversions throw. A `std::exception`
        // goes on to cxx as it is; anything else would terminate there.
        // With `exception!` classes registered, both handlers first copy what
        // was thrown as each of them, while it is still being handled.
        if details.catches_exceptions {
            let capture = if exception_slot {
                format!(
                    "{}({}); ",
                    CppName::global(&generated_names::exception_capture(self.config)).cpp(),
                    generated_names::EXCEPTION_SLOT
                )
            } else {
                String::new()
            };
            underlying_function_call = format!(
                "try {{ {underlying_function_call} }} \
                 catch (const ::std::exception&) {{ {capture}throw; }} \
                 catch (...) {{ {capture}throw ::std::runtime_error(\"{FOREIGN_EXCEPTION_MESSAGE}\"); }}"
            );
        }
        let underlying_function_call = format!(
            "{returned_check}{}{callee_declaration}{underlying_function_call}",
            typed_callee
                .as_ref()
                .map_or("", |callee| callee.declaration.as_str())
        );
        let field_assignments =
            if let CppFunctionBody::ConstructSuperclass(superclass_name) = &details.payload {
                let superclass_assignments = if field_assignments.is_empty() {
                    String::new()
                } else {
                    format!(
                        "{}({field_assignments}), ",
                        self.original_name_map
                            .spell(superclass_name, NamePosition::ClassName)
                    )
                };
                format!(
                    ": {superclass_assignments}obs({}(arg0))",
                    CppName::std("move").cpp()
                )
            } else {
                String::new()
            };
        let definition_after_sig = format!("{field_assignments} {{ {underlying_function_call} }}");
        let (declaration, definition) = if requires_rust_declarations {
            (
                Some(format!("{declaration};")),
                Some(format!("{qualified_declaration} {definition_after_sig}")),
            )
        } else {
            let linkage = if details.internal_linkage {
                "static inline"
            } else {
                "inline"
            };
            (
                Some(format!(
                    "{typed_callee_trait}{linkage} {declaration} {definition_after_sig}"
                )),
                None,
            )
        };
        let (declaration, definition) = if details.calls_deprecated {
            (
                declaration.as_deref().map(silence_availability),
                definition.as_deref().map(silence_availability),
            )
        } else {
            (declaration, definition)
        };
        let mut headers = vec![Header::System("memory")];
        if need_placement_new {
            headers.push(Header::System("new"));
        }
        if !typed_callee_trait.is_empty() {
            headers.push(Header::System("type_traits"));
        }
        if typed_callee
            .as_ref()
            .is_some_and(|callee| callee.importer.is_some())
        {
            headers.push(Header::ExactMemberPrelude);
        }
        if need_construct_if {
            headers.push(Header::System("type_traits"));
            headers.push(Header::System("utility"));
            headers.push(Header::ConstructIfPrelude);
        }
        if need_destroy {
            headers.push(Header::DestroyPrelude);
        }
        if details.catches_exceptions {
            headers.push(Header::System("exception"));
            headers.push(Header::System("stdexcept"));
        }
        if need_allocators {
            // `cstddef` for `std::size_t` and `std::max_align_t`, `new` for
            // `std::align_val_t` and `type_traits` for the tag the prelude
            // dispatches an over-aligned type on.
            headers.push(Header::System("cstddef"));
            headers.push(Header::System("exception"));
            headers.push(Header::System("new"));
            headers.push(Header::System("type_traits"));
            headers.push(Header::NewDeletePrelude);
        }
        let needs_move_or_copy = details
            .argument_conversion
            .iter()
            .chain(details.return_conversion.iter())
            .any(|conv| match conversion_direction {
                ConversionDirection::RustCallsCpp => conv.may_use_move_or_copy_helper(),
                ConversionDirection::CppCallsCpp => false,
                // A conversion with no opposite has already been reported by
                // the argument and return handling above, both of which run
                // first and both of which give up on the whole function. Say
                // yes anyway rather than pick a direction here: this only
                // decides whether to emit a template definition, and an unused
                // one costs nothing where a missing one fails to compile.
                ConversionDirection::CppCallsRust => conv
                    .inverse()
                    .is_none_or(|conv| conv.may_use_move_or_copy_helper()),
            });
        if needs_move_or_copy {
            headers.push(Header::System("type_traits"));
            headers.push(Header::MoveOrCopyPrelude);
        }
        // Asked of the arguments only: a `std::string_view` return never gets
        // this far, being refused during analysis.
        if details
            .argument_conversion
            .iter()
            .any(TypeConversionPolicy::builds_a_string_view)
        {
            headers.push(Header::System("cstdint"));
            headers.push(Header::StringViewPrelude);
        }
        if details
            .argument_conversion
            .iter()
            .chain(details.return_conversion.iter())
            .any(TypeConversionPolicy::uses_function_pointer_prelude)
        {
            headers.push(Header::FunctionPointerPrelude);
        }
        if !details.calling_convention.is_default() {
            headers.push(Header::CallingConventionPrelude(
                details.calling_convention.clone(),
            ));
        }
        Ok(ExtraCpp {
            declaration,
            definition,
            headers,
            ..Default::default()
        })
    }

    /// The declaration of a pointer to `class`'s member `method` whose type is
    /// `signature`, every name in it qualified from the global namespace, so
    /// that taking the address selects exactly that member or fails to
    /// compile. `inexact` says why a type could not be written.
    fn typed_member_pointer(
        &self,
        cc: &str,
        class: &CppName,
        method: &CppEffectiveName,
        signature: &MemberSignature,
        inexact: fn(String) -> ConvertErrorFromCpp,
    ) -> Result<TypedCallee, ConvertErrorFromCpp> {
        self.typed_member_pointer_named_on(cc, class, class, method, signature, inexact)
    }

    /// As [`Self::typed_member_pointer`], with the address taken by naming the
    /// member on `named_on`, a class whose using-declaration brings it in: a
    /// `protected` member it makes public may be named there and not on
    /// `class`.
    fn typed_member_pointer_named_on(
        &self,
        cc: &str,
        class: &CppName,
        named_on: &CppName,
        method: &CppEffectiveName,
        signature: &MemberSignature,
        inexact: fn(String) -> ConvertErrorFromCpp,
    ) -> Result<TypedCallee, ConvertErrorFromCpp> {
        let (ret, params) = self.exact_signature_types(signature, inexact)?;
        let constness = if signature.is_const { " const" } else { "" };
        let ref_qualifier = if signature.lvalue_ref_qualified {
            " &"
        } else {
            ""
        };
        let method = method.to_string_for_cpp_generation();
        let pointer = render_declaration(&TypedPointer {
            calling_convention: cc,
            member_of: Some(&class.render(Render::Cpp(NamePosition::ClassName))),
            ret: &ret,
            trailing_return: returns_function_pointer(signature),
            params: &params,
            qualifiers: &format!("{constness}{ref_qualifier}"),
            initializer: &format!("&{}", named_on.member(method).cpp()),
        });
        Ok(if named_on == class {
            pointer
        } else {
            pointer.through_importer(named_on.cpp())
        })
    }

    /// As [`Self::typed_member_pointer`], a pointer to the function `target`.
    fn typed_function_pointer(
        &self,
        cc: &str,
        target: &CppName,
        signature: &MemberSignature,
        inexact: fn(String) -> ConvertErrorFromCpp,
    ) -> Result<TypedCallee, ConvertErrorFromCpp> {
        let (ret, params) = self.exact_signature_types(signature, inexact)?;
        Ok(render_declaration(&TypedPointer {
            calling_convention: cc,
            member_of: None,
            ret: &ret,
            trailing_return: returns_function_pointer(signature),
            params: &params,
            qualifiers: "",
            initializer: &format!("&{}", target.cpp()),
        }))
    }

    /// As [`Self::typed_function_pointer`], a pointer to the comparison
    /// operator `target`, whose first parameter is `class` by value where
    /// `receiver_by_value`, a reference to it otherwise, `const` where
    /// `signature`'s receiver is, and whose others are `signature`'s.
    fn typed_non_member_comparison_pointer(
        &self,
        cc: &str,
        target: &CppName,
        class: &CppName,
        signature: &MemberSignature,
        receiver_by_value: bool,
    ) -> Result<TypedCallee, ConvertErrorFromCpp> {
        let (ret, params) =
            self.exact_signature_types(signature, ConvertErrorFromCpp::ComparisonOperatorInexact)?;
        let receiver = operand_parameter(class, receiver_by_value, signature.is_const);
        let params = std::iter::once(receiver)
            .chain((!params.is_empty()).then_some(params))
            .join(", ");
        Ok(render_declaration(&TypedPointer {
            calling_convention: cc,
            member_of: None,
            ret: &ret,
            trailing_return: returns_function_pointer(signature),
            params: &params,
            qualifiers: "",
            initializer: &format!("&{}", target.cpp()),
        }))
    }

    /// As [`Self::typed_non_member_comparison_pointer`], a pointer to the
    /// overloaded operator `target`, one of whose parameters is `class` - the
    /// first or the second, as `position` says - by value or by reference,
    /// `const` where `signature`'s receiver is; its others are `signature`'s.
    fn typed_non_member_operator_pointer(
        &self,
        cc: &str,
        target: &CppName,
        class: &CppName,
        signature: &MemberSignature,
        position: OperatorReceiver,
        receiver_by_value: bool,
    ) -> Result<TypedCallee, ConvertErrorFromCpp> {
        let (ret, params) =
            self.exact_signature_types(signature, ConvertErrorFromCpp::OperatorInexact)?;
        let receiver = operand_parameter(class, receiver_by_value, signature.is_const);
        let params = (!params.is_empty()).then_some(params);
        let params = match position {
            OperatorReceiver::First => std::iter::once(receiver).chain(params).join(", "),
            OperatorReceiver::Second | OperatorReceiver::Streamed => params
                .into_iter()
                .chain(std::iter::once(receiver))
                .join(", "),
        };
        Ok(render_declaration(&TypedPointer {
            calling_convention: cc,
            member_of: None,
            ret: &ret,
            trailing_return: returns_function_pointer(signature),
            params: &params,
            qualifiers: "",
            initializer: &format!("&{}", target.cpp()),
        }))
    }

    /// The return type and the parameter list of `signature`, every name
    /// qualified from the global namespace.
    fn exact_signature_types(
        &self,
        signature: &MemberSignature,
        inexact: fn(String) -> ConvertErrorFromCpp,
    ) -> Result<(String, String), ConvertErrorFromCpp> {
        let spell = |ty| {
            let spelled = self
                .original_name_map
                .spell_declared(ty, Render::Cpp(NamePosition::Type))?;
            // The names the engine builds are qualified already; a
            // specialization argument clang spelled is not.
            if !matches!(ty, DeclaredCppType::Plain(plain) if holds_clang_spelling(plain)) {
                return Ok(spelled);
            }
            globally_qualified(&spelled).ok_or_else(|| {
                let written = self
                    .original_name_map
                    .spell_declared(ty, Render::Written)
                    .unwrap_or(spelled);
                inexact(format!("autocxx cannot write `{written}` exactly"))
            })
        };
        let ret = match &signature.ret {
            Some(ty) => format!("{}{}", spell(ty)?, signature.ret_qualifiers.suffix()),
            None => "void".to_string(),
        };
        let params = signature
            .params
            .iter()
            .map(spell)
            .collect::<Result<Vec<_>, _>>()?
            .join(", ");
        Ok((ret, params))
    }

    /// The base class a call is made through: the engine's name for it where
    /// clang's spelling is that name inside the base's namespace or the class
    /// is exposed through a using-declaration, otherwise clang's spelling,
    /// named from the global namespace.
    fn base_class(&self, base: &QualifiedName, spelling: &ClangSpelling) -> CppName {
        if let Some(exposed) = self.original_name_map.exposed_name(base) {
            return exposed;
        }
        let spelling = spelling.as_str();
        let ns = base.get_namespace();
        // `ns::`, as a name inside it starts.
        match spelling.strip_prefix(&ns.name_of("").written()) {
            Some(class) if !ns.is_empty() => self.original_name_map.name_in(ns, class),
            _ => CppName::global(spelling),
        }
    }

    /// A variable as C++ names it. A member's class is looked up as a type is,
    /// which restores the nesting bindgen flattened.
    fn variable_name(&self, variable: &CppVariable) -> String {
        match variable {
            CppVariable::Namespaced(name) => self.original_name_map.spell(name, NamePosition::Type),
            CppVariable::Member { class, name } => {
                self.original_name_map.cpp_name(class).member(name).cpp()
            }
        }
    }

    /// Uses a variable Rust links against, so that C++ defines it here if it is
    /// `inline`: an `inline` variable is defined only where it is used.
    fn generate_variable_use(&mut self, name: &QualifiedName) {
        let variable = self.variable_name(&CppVariable::Namespaced(name.clone()));
        let user = generated_names::per_bridge(
            self.config,
            &generated_names::companion(
                name.get_final_item(),
                &format!("variable_use_{:x}", stable_hash(&name.to_cpp_name())),
            ),
        );
        self.additional_functions.push(ExtraCpp {
            declaration: Some(format!("const volatile void* {user}();")),
            definition: Some(format!(
                "const volatile void* {user}() {{ return ::std::addressof({variable}); }}"
            )),
            headers: vec![Header::System("memory")],
            ..Default::default()
        });
    }

    fn generate_ctype_typedef(&mut self, tn: &QualifiedName) {
        let name = self.original_name_map.cpp_name(tn);
        self.generate_typedef(tn, &name.cpp());
        if name.written() == WCHAR_T {
            self.assert_wchar_t_width();
        }
    }

    /// Hold this compiler to the `wchar_t` width autocxx generated for.
    ///
    /// `autocxx::c_wchar_t` is a newtype over an integer chosen by `cfg` for the
    /// target, and a C++ compiler can be told to disagree with the target:
    /// `-fshort-wchar` makes `wchar_t` two bytes where the platform says four.
    /// cxx checks that this extern type is trivial but not that it is the size
    /// Rust thinks, so nothing else would notice - every value would be read
    /// from the wrong bytes. Emitted beside the typedef, so a header which
    /// never mentions `wchar_t` is not asked the question.
    fn assert_wchar_t_width(&mut self) {
        let size = self.wchar_t_size;
        self.additional_functions.push(ExtraCpp {
            type_definition: Some(format!(
                "static_assert(sizeof({WCHAR_T}) == {size}, \"autocxx generated these bindings \
                 for a target whose {WCHAR_T} is {size} bytes wide; this C++ compiler disagrees - \
                 check for -fshort-wchar\");"
            )),
            ..Default::default()
        });
    }

    /// The three C++ helpers which are the whole of what Rust can do with the
    /// opaque holder we lower a `std::shared_ptr<const T>` to.
    ///
    /// Written against the holder's own typedef rather than against `T`: the
    /// payload is spelt `H::element_type`, which is exactly the `const T` the
    /// specialization was made with, so nothing here has to re-derive a C++
    /// name for it. `element_type` is the one `std::shared_ptr` member which
    /// says what a `const` payload is without the qualifier being written
    /// again. See google/autocxx#799.
    fn generate_shared_ptr_shims(&mut self, tn: &QualifiedName) {
        let base = holder_companion_base(tn, &self.named_per_bridge, self.config);
        let holder_name = CppName::global(tn.get_final_item());
        let holder = holder_name.cpp();
        let holder_element_type = holder_name.member("element_type").cpp();
        let declaration = SharedPtrShim::ALL
            .iter()
            .map(|shim| {
                let name = shim.cpp_name(&base);
                match shim {
                    // A `std::shared_ptr` may be empty, and `get` says so by
                    // answering null. That is why this returns a pointer and
                    // not the reference which would be nicer to hold: `*sp` on
                    // an empty one is undefined behaviour, and there would be
                    // no way for the caller to have checked first.
                    SharedPtrShim::Get => format!(
                        "inline {holder_element_type}* {name}(const {holder}& self) {{ return self.get(); }}"
                    ),
                    SharedPtrShim::Clone => format!(
                        "inline ::std::unique_ptr<{holder}> {name}(const {holder}& self) {{ return ::std::unique_ptr<{holder}>(new {holder}(self)); }}"
                    ),
                    SharedPtrShim::UseCount => format!(
                        "inline ::std::int64_t {name}(const {holder}& self) {{ return self.use_count(); }}"
                    ),
                }
            })
            .join("\n");
        self.additional_functions.push(ExtraCpp {
            declaration: Some(declaration),
            headers: vec![Header::System("memory"), Header::System("cstdint")],
            ..Default::default()
        });
    }

    /// The two C++ helpers which are the whole of what Rust can do with the
    /// opaque holder we lower a `std::unique_ptr<const T>` to.
    ///
    /// The payload is spelt `H::element_type` for the reason
    /// [`Self::generate_shared_ptr_shims`] gives. That is the pointee type and
    /// not `std::unique_ptr`'s `pointer`, which a custom deleter may define
    /// differently - but a `std::unique_ptr<const T, D>` never reaches here as
    /// itself in the first place: bindgen erases the deleter argument, so the
    /// typedef above already names the default-deleter specialization and C++
    /// refuses to bind it, exactly as it does for `std::vector`'s allocator.
    /// See google/autocxx#799.
    fn generate_unique_ptr_shims(&mut self, tn: &QualifiedName) {
        let base = holder_companion_base(tn, &self.named_per_bridge, self.config);
        let holder_name = CppName::global(tn.get_final_item());
        let holder = holder_name.cpp();
        let holder_element_type = holder_name.member("element_type").cpp();
        let declaration = UniquePtrShim::ALL
            .iter()
            .map(|shim| {
                let name = shim.cpp_name(&base);
                match shim {
                    // A `std::unique_ptr` may hold nothing, so this returns a
                    // pointer rather than the reference which would be nicer
                    // to hold, for the reason `std::shared_ptr::get` does.
                    UniquePtrShim::Get => format!(
                        "inline {holder_element_type}* {name}(const {holder}& self) {{ return self.get(); }}"
                    ),
                    UniquePtrShim::PayloadIsNull => format!(
                        "inline bool {name}(const {holder}& self) {{ return !self; }}"
                    ),
                }
            })
            .join("\n");
        self.additional_functions.push(ExtraCpp {
            declaration: Some(declaration),
            headers: vec![Header::System("memory")],
            ..Default::default()
        });
    }

    /// The two C++ helpers which are the whole of what Rust can do with the
    /// opaque holder we lower a `std::weak_ptr<const T>` to.
    ///
    /// `lock` is the only way C++ reads a `std::weak_ptr`, and it answers with
    /// a `std::shared_ptr` - so this returns the holder for *that*
    /// specialization, `shared_holder`, which the conversion manufactured
    /// beside this one. Every typedef is written above every declaration in
    /// the generated header, so that name is in scope here whichever holder
    /// was made first. Where the payload has expired, `lock` answers with an
    /// empty `shared_ptr` and this hands back a holder of one, rather than
    /// nothing: it is the same object C++ would have got, and `get` on it is
    /// null. See google/autocxx#799.
    fn generate_weak_ptr_shims(&mut self, tn: &QualifiedName, shared_holder: &QualifiedName) {
        let base = holder_companion_base(tn, &self.named_per_bridge, self.config);
        let holder = CppName::global(tn.get_final_item()).cpp();
        let shared = CppName::global(shared_holder.get_final_item()).cpp();
        let declaration = WeakPtrShim::ALL
            .iter()
            .map(|shim| {
                let name = shim.cpp_name(&base);
                match shim {
                    WeakPtrShim::Lock => format!(
                        "inline ::std::unique_ptr<{shared}> {name}(const {holder}& self) {{ return ::std::unique_ptr<{shared}>(new {shared}(self.lock())); }}"
                    ),
                    WeakPtrShim::UseCount => format!(
                        "inline ::std::int64_t {name}(const {holder}& self) {{ return self.use_count(); }}"
                    ),
                }
            })
            .join("\n");
        self.additional_functions.push(ExtraCpp {
            declaration: Some(declaration),
            headers: vec![Header::System("memory"), Header::System("cstdint")],
            ..Default::default()
        });
    }

    /// The two C++ helpers behind everything Rust can do with the opaque
    /// holder we lower a `std::vector<T*>` to.
    ///
    /// Written against the holder's own typedef rather than against `T*`: the
    /// element is spelt `H::value_type`, which is exactly the pointer type the
    /// specialization was made with, qualifiers and all, so nothing here has
    /// to re-derive a C++ name for it. `operator[]` on a `const` vector yields
    /// a `const` reference to the stored pointer, and returning `value_type`
    /// copies it out - so the caller holds an address rather than a borrow of
    /// the slot a later mutation would move. See google/autocxx#330.
    fn generate_vector_shims(&mut self, tn: &QualifiedName) {
        let base = holder_companion_base(tn, &self.named_per_bridge, self.config);
        let holder_name = CppName::global(tn.get_final_item());
        let holder = holder_name.cpp();
        let holder_value_type = holder_name.member("value_type").cpp();
        let declaration = VectorShim::ALL
            .iter()
            .map(|shim| {
                let name = shim.cpp_name(&base);
                match shim {
                    VectorShim::New => format!(
                        "inline ::std::unique_ptr<{holder}> {name}() {{ return ::std::unique_ptr<{holder}>(new {holder}()); }}"
                    ),
                    VectorShim::Len => format!(
                        "inline ::std::size_t {name}(const {holder}& self) {{ return self.size(); }}"
                    ),
                    // No bounds check here. The Rust method this is reached
                    // through is `unsafe` and says the caller owes one, and
                    // the safe `get` above it does the checking - which it can
                    // do without a second call into C++ only because it is the
                    // one deciding to make this one.
                    VectorShim::GetUnchecked => format!(
                        "inline {holder_value_type} {name}(const {holder}& self, ::std::size_t pos) {{ return self[pos]; }}"
                    ),
                }
            })
            .join("\n");
        self.additional_functions.push(ExtraCpp {
            declaration: Some(declaration),
            headers: vec![
                Header::System("vector"),
                Header::System("cstddef"),
                Header::System("memory"),
            ],
            ..Default::default()
        });
    }

    /// The typedef the `cxx::bridge` names a concrete type other than a map's
    /// by: see [`bridge_alias_name`].
    fn generate_bridge_alias(&mut self, tn: &QualifiedName) {
        let alias = QualifiedName::new_from_cpp_name(&bridge_alias_name(tn, self.config));
        self.generate_typedef(&alias, &CppName::global(tn.get_final_item()).cpp());
    }

    /// The C++ helpers behind the methods of a bound `std::map` or
    /// `std::unordered_map`: `len` and `is_empty` always, the others as
    /// `which` says.
    ///
    /// Written against the typedef's member types, so no argument is spelled
    /// again. Nothing but `try_insert`, `insert_or_assign` and `erase`
    /// mutates or copies: `get` is one `find`, answering
    /// the address of the mapped value in the map's own node, or null.
    /// `find` with `std::less` over the keys `get` is generated for cannot
    /// throw, nor can it with `std::hash` and `std::equal_to` over them. For an
    /// enum key that rests on its `<`, or in a `std::unordered_map` its `==`,
    /// being the built-in one, which never throws, and on `std::hash` being
    /// the standard library's; a `static_assert` fails the build where the
    /// operator may throw, and on libc++ and libstdc++ where the hasher may.
    /// `iter` allocates the cursor, which holds two `const_iterator`s
    /// and is all that is allocated; `next` compares, dereferences and
    /// increments one, none of which calls the comparator, hasher or key
    /// equality, or throws.
    /// `addressof`, because a class may overload `operator&`. `get_str` is
    /// `get` over a `std::string` made from the `&str`'s bytes: one
    /// allocation beyond the small-string buffer, aborting if it fails, as
    /// cxx's thunks are `noexcept`. Each other method taking a `std::string`
    /// key has a `_str` shim alike, calling the one taking `key_type`, except
    /// that insertion moves the `std::string` into the new node. A
    /// `std::string` mapped value from a `&str` has `try_insert` and
    /// `insert_or_assign` shims of its own, for each key form: the node's value
    /// is constructed from the bytes, or a present key's value assigned them,
    /// with no intermediate `std::string`. `index_mut`
    /// is `get` on a mutable map, answering a `mapped_type*`: for a const
    /// `mapped_type` that is a pointer to const, which cxx's typed function
    /// pointer refuses.
    ///
    /// An enum mapped value, or an enum key `next` hands over, is written as
    /// the integer of its Rust binding's `repr`, never by address; a
    /// `static_assert` fails the build where the enum's underlying type is not
    /// that integer's size. Signedness may differ (the compiler picks it for
    /// an unscoped enum without a fixed type, and need not agree with the
    /// parse): between equal sizes the conversion keeps the bits, and Rust
    /// compares them with each variant converted to the same integer.
    /// `get_copied` is `get` writing that integer.
    ///
    /// `try_insert` and `insert_or_assign` find the place with `lower_bound`
    /// and insert with `emplace_hint` from copies of the arguments, so a
    /// present key consumes and allocates nothing on any standard library;
    /// `emplace`, `insert` and C++17's `try_emplace` differ there or are not
    /// C++14. In a `std::unordered_map`, which has no `lower_bound`, `find`
    /// and then `emplace` only for an absent key; a rehash invalidates
    /// iterators, not references, and no Rust reference into the map is live
    /// across the call, which takes `Pin<&mut Self>`. A failed allocation
    /// aborts, as cxx's thunks are `noexcept`. These and `erase` exist only
    /// for `std::allocator` of the map's value type: any other allocator's
    /// hooks run code autocxx cannot see while Rust holds `Pin<&mut Self>`.
    ///
    /// A class `movable!` names arrives in a `std::unique_ptr`, which Rust
    /// checked is not null; the node is constructed, or the value assigned,
    /// from `std::move` of the pointee, and the moved-from object is destroyed
    /// with the `std::unique_ptr` as the shim returns. A present key moves
    /// nothing in `try_insert`. A `static_assert` fails the build where the
    /// move constructor, or for `insert_or_assign` the move assignment, may
    /// throw, which would unwind into cxx's `noexcept` thunk.
    ///
    /// `new` value-initializes a map on the heap: its comparator, hasher,
    /// key equality and allocator are the standard library's, so that runs no
    /// code of the header's, and the allocation failing aborts.
    fn generate_map_shims(&mut self, tn: &QualifiedName, which: &MapShims) {
        let holder_name = CppName::global(tn.get_final_item());
        let holder = holder_name.cpp();
        let holder_key_type = holder_name.member("key_type").cpp();
        let holder_hasher = holder_name.member("hasher").cpp();
        let holder_const_iterator = holder_name.member("const_iterator").cpp();
        let cursor_decl = map_cursor_name(tn, self.config);
        let cursor = CppName::global(&cursor_decl).cpp();
        let mut shims = Vec::new();
        let mut lines = vec![format!(
            "typedef {holder} {};",
            bridge_alias_name(tn, self.config)
        )];
        if which.new {
            shims.push(MapShim::New);
        }
        shims.extend([MapShim::Len, MapShim::IsEmpty]);
        if which.get {
            shims.push(MapShim::Get);
        }
        if which.get_copied.is_some() {
            shims.push(MapShim::GetCopied);
            if which.string_key {
                shims.push(MapShim::GetCopiedStr);
            }
        }
        let enum_key_shims = which.keyed && which.enum_key;
        if enum_key_shims {
            match which.container {
                MapContainer::Ordered => lines.push(format!(
                    "static_assert(noexcept(::std::declval<const {holder_key_type}&>() < ::std::declval<const {holder_key_type}&>()), \"autocxx: the map's key type has an operator< which may throw, where autocxx found only the built-in one\");"
                )),
                MapContainer::Unordered => {
                    lines.push(format!(
                        "static_assert(noexcept(::std::declval<const {holder_key_type}&>() == ::std::declval<const {holder_key_type}&>()), \"autocxx: the map's key type has an operator== which may throw, where autocxx found only the built-in one\");"
                    ));
                    // libc++'s and libstdc++'s std::hash of an enum is
                    // noexcept; the standard does not say so, and other
                    // libraries go unchecked.
                    lines.extend([
                        "#if defined(_LIBCPP_VERSION) || defined(__GLIBCXX__)".to_string(),
                        format!(
                            "static_assert(noexcept(::std::declval<const {holder_hasher}&>()(::std::declval<const {holder_key_type}&>())), \"autocxx: the map's hasher may throw, where autocxx found only the standard library's std::hash of an enum\");"
                        ),
                        "#endif".to_string(),
                    ]);
                }
            }
        }
        if which.get_str {
            shims.push(MapShim::GetStr);
        }
        if which.index_mut {
            shims.push(MapShim::IndexMut);
            if which.string_key {
                shims.push(MapShim::IndexMutStr);
            }
        }
        if which.insertion.is_some() {
            shims.extend([MapShim::TryInsert, MapShim::InsertOrAssign]);
            if which.string_key {
                shims.extend([MapShim::TryInsertStr, MapShim::InsertOrAssignStr]);
            }
            if which.insertion == Some(InsertedValue::ByReference) {
                shims.extend([MapShim::TryInsertStrValue, MapShim::InsertOrAssignStrValue]);
                if which.string_key {
                    shims.extend([
                        MapShim::TryInsertStrStrValue,
                        MapShim::InsertOrAssignStrStrValue,
                    ]);
                }
            }
        }
        if which.erase {
            shims.push(MapShim::Erase);
            if which.string_key {
                shims.push(MapShim::EraseStr);
            }
        }
        let mapped_type = holder_name.member("mapped_type").cpp();
        let (moved_param, own_moved) = moved_value_parameter(&mapped_type);
        let (value_param, value_arg) = match which.insertion {
            Some(InsertedValue::ByReference) => (format!("const {mapped_type}& value"), "value"),
            Some(InsertedValue::Moved) => (moved_param, MOVED_VALUE),
            _ => (format!("{mapped_type} value"), "value"),
        };
        // A moved value arrives as the pointer Rust released, owned before
        // anything else runs.
        let own_value = match which.insertion {
            Some(InsertedValue::Moved) => own_moved,
            _ => String::new(),
        };
        if let (Some(cpp), Some(InsertedValue::Moved)) = (&which.moved, which.insertion) {
            lines.push(nothrow_move_construction_assert(
                &mapped_type,
                cpp,
                "try_insert and insert_or_assign",
                "the map",
            ));
            lines.push(format!(
                "static_assert(::std::is_nothrow_move_assignable<{mapped_type}>::value, \"autocxx: movable! names {cpp}, which insert_or_assign move-assigns over the value of a present key, but its move assignment may throw or cannot be called\");"
            ));
        }
        // `key` is the key to find, `node_key` what the new node's key is
        // constructed from, and `node_value` its mapped value's arguments.
        let insertion_body = |key: &str, node_key: &str, node_value: &str| {
            match which.container {
            MapContainer::Ordered => (
                format!("const auto autocxx_hint = self.lower_bound({key}); const bool autocxx_present = autocxx_hint != self.end() && !self.key_comp()({key}, autocxx_hint->first);"),
                format!("self.emplace_hint(autocxx_hint, ::std::piecewise_construct, ::std::forward_as_tuple({node_key}), ::std::forward_as_tuple({node_value})); return true;"),
            ),
            MapContainer::Unordered => (
                format!("const auto autocxx_hint = self.find({key}); const bool autocxx_present = autocxx_hint != self.end();"),
                format!("self.emplace(::std::piecewise_construct, ::std::forward_as_tuple({node_key}), ::std::forward_as_tuple({node_value})); return true;"),
            ),
        }
        };
        let (find_hint, insert_new) = insertion_body("key", "key", value_arg);
        // A key made from bytes is moved into the new node, not copied.
        let (str_find_hint, str_insert_new) =
            insertion_body("autocxx_key", "::std::move(autocxx_key)", value_arg);
        // A `std::string` value made from bytes is constructed in the node.
        let str_value = "value.data(), value.size()";
        let (_, str_value_insert_new) = insertion_body("key", "key", str_value);
        let (_, str_str_value_insert_new) =
            insertion_body("autocxx_key", "::std::move(autocxx_key)", str_value);
        let str_value_assign = format!("autocxx_hint->second.assign({str_value});");
        let str_key = format!("{holder_key_type} autocxx_key(key.data(), key.size());");
        let base_name = |shim: MapShim| shim.cpp_name(tn, self.config);
        let (copied_key, copied_value) = if which.iter {
            (which.copied_key, which.copied_value)
        } else {
            (None, None)
        };
        let copied_value = copied_value.or(which.get_copied);
        for (member, repr) in [("key_type", copied_key), ("mapped_type", copied_value)] {
            if let Some(repr) = repr {
                let integer = repr.cpp_name();
                lines.push(format!(
                    "static_assert(sizeof(::std::underlying_type<{}>::type) == sizeof({integer}), \"autocxx: the map's {member} has an underlying type of another size than its Rust binding's\");",
                    holder_name.member(member).cpp()
                ));
            }
        }
        if which.iter {
            lines.push(self.internal_linkage.scope_definition(
                [tn],
                format!(
                    "struct {cursor_decl} {{ {holder_const_iterator} current; {holder_const_iterator} end; }};"
                ),
            ));
            shims.extend([MapShim::Iter, MapShim::Next]);
        }
        let (key_out, key_write) = match copied_key {
            Some(repr) => (
                format!("{}& key", repr.cpp_name()),
                format!("static_cast<{}>(cursor.current->first)", repr.cpp_name()),
            ),
            None => (
                format!("const {holder_key_type}*& key"),
                "::std::addressof(cursor.current->first)".to_string(),
            ),
        };
        let (value_out, value_write) = match which.copied_value.filter(|_| which.iter) {
            Some(repr) => (
                format!("{}& value", repr.cpp_name()),
                format!("static_cast<{}>(cursor.current->second)", repr.cpp_name()),
            ),
            None => (
                format!("const {mapped_type}*& value"),
                "::std::addressof(cursor.current->second)".to_string(),
            ),
        };
        let declaration = shims.into_iter().map(|shim| {
                let name = shim.cpp_name(tn, self.config);
                match shim {
                    MapShim::New => format!(
                        "inline ::std::unique_ptr<{holder}> {name}() {{ return ::std::unique_ptr<{holder}>(new {holder}()); }}"
                    ),
                    MapShim::Len => format!(
                        "inline ::std::size_t {name}(const {holder}& self) {{ return self.size(); }}"
                    ),
                    MapShim::IsEmpty => format!(
                        "inline bool {name}(const {holder}& self) {{ return self.empty(); }}"
                    ),
                    MapShim::Get => format!(
                        "inline const {mapped_type}* {name}(const {holder}& self, const {holder_key_type}& key) {{ const auto found = self.find(key); return found == self.end() ? nullptr : ::std::addressof(found->second); }}"
                    ),
                    MapShim::GetCopied => {
                        let integer = which.get_copied.map_or("", EnumRepr::cpp_name);
                        format!(
                            "inline bool {name}(const {holder}& self, const {holder_key_type}& key, {integer}& value) {{ const auto autocxx_found = self.find(key); if (autocxx_found == self.end()) {{ return false; }} value = static_cast<{integer}>(autocxx_found->second); return true; }}"
                        )
                    }
                    MapShim::GetCopiedStr => {
                        let integer = which.get_copied.map_or("", EnumRepr::cpp_name);
                        let base = CppName::global(&base_name(MapShim::GetCopied)).cpp();
                        format!(
                            "inline bool {name}(const {holder}& self, ::rust::Str key, {integer}& value) {{ return {base}(self, {holder_key_type}(key.data(), key.size()), value); }}"
                        )
                    }
                    MapShim::IndexMutStr => {
                        let base = CppName::global(&base_name(MapShim::IndexMut)).cpp();
                        format!(
                            "inline {mapped_type}* {name}({holder}& self, ::rust::Str key) {{ return {base}(self, {holder_key_type}(key.data(), key.size())); }}"
                        )
                    }
                    MapShim::TryInsertStr => format!(
                        "inline bool {name}({holder}& self, ::rust::Str key, {value_param}) {{ {own_value}{str_key} {str_find_hint} if (autocxx_present) {{ return false; }} {str_insert_new} }}"
                    ),
                    MapShim::InsertOrAssignStr => format!(
                        "inline bool {name}({holder}& self, ::rust::Str key, {value_param}) {{ {own_value}{str_key} {str_find_hint} if (autocxx_present) {{ autocxx_hint->second = {value_arg}; return false; }} {str_insert_new} }}"
                    ),
                    MapShim::TryInsertStrValue => format!(
                        "inline bool {name}({holder}& self, const {holder_key_type}& key, ::rust::Str value) {{ {find_hint} if (autocxx_present) {{ return false; }} {str_value_insert_new} }}"
                    ),
                    MapShim::InsertOrAssignStrValue => format!(
                        "inline bool {name}({holder}& self, const {holder_key_type}& key, ::rust::Str value) {{ {find_hint} if (autocxx_present) {{ {str_value_assign} return false; }} {str_value_insert_new} }}"
                    ),
                    MapShim::TryInsertStrStrValue => format!(
                        "inline bool {name}({holder}& self, ::rust::Str key, ::rust::Str value) {{ {str_key} {str_find_hint} if (autocxx_present) {{ return false; }} {str_str_value_insert_new} }}"
                    ),
                    MapShim::InsertOrAssignStrStrValue => format!(
                        "inline bool {name}({holder}& self, ::rust::Str key, ::rust::Str value) {{ {str_key} {str_find_hint} if (autocxx_present) {{ {str_value_assign} return false; }} {str_str_value_insert_new} }}"
                    ),
                    MapShim::EraseStr => {
                        let base = CppName::global(&base_name(MapShim::Erase)).cpp();
                        format!(
                            "inline bool {name}({holder}& self, ::rust::Str key) {{ return {base}(self, {holder_key_type}(key.data(), key.size())); }}"
                        )
                    }
                    MapShim::GetStr => format!(
                        "inline const {mapped_type}* {name}(const {holder}& self, ::rust::Str key) {{ const auto found = self.find({holder_key_type}(key.data(), key.size())); return found == self.end() ? nullptr : ::std::addressof(found->second); }}"
                    ),
                    MapShim::IndexMut => format!(
                        "inline {mapped_type}* {name}({holder}& self, const {holder_key_type}& key) {{ const auto found = self.find(key); return found == self.end() ? nullptr : ::std::addressof(found->second); }}"
                    ),
                    MapShim::TryInsert => format!(
                        "inline bool {name}({holder}& self, const {holder_key_type}& key, {value_param}) {{ {own_value}{find_hint} if (autocxx_present) {{ return false; }} {insert_new} }}"
                    ),
                    MapShim::InsertOrAssign => format!(
                        "inline bool {name}({holder}& self, const {holder_key_type}& key, {value_param}) {{ {own_value}{find_hint} if (autocxx_present) {{ autocxx_hint->second = {value_arg}; return false; }} {insert_new} }}"
                    ),
                    MapShim::Erase => format!(
                        "inline bool {name}({holder}& self, const {holder_key_type}& key) {{ return self.erase(key) != 0; }}"
                    ),
                    MapShim::Iter => format!(
                        "inline ::std::unique_ptr<{cursor}> {name}(const {holder}& self) {{ return ::std::unique_ptr<{cursor}>(new {cursor}{{self.begin(), self.end()}}); }}"
                    ),
                    MapShim::Next => format!(
                        "inline bool {name}({cursor}& cursor, {key_out}, {value_out}) {{ if (cursor.current == cursor.end) {{ return false; }} key = {key_write}; value = {value_write}; ++cursor.current; return true; }}"
                    ),
                }
            });
        let declaration = declaration.collect::<Vec<_>>().join("\n");
        let mut headers = vec![
            Header::System(which.container.header()),
            Header::System("memory"),
            Header::System("cstddef"),
        ];
        if which.get_str
            || (which.string_key && which.keyed)
            || which.insertion == Some(InsertedValue::ByReference)
        {
            headers.extend([Header::System("string"), Header::CxxH]);
        }
        if which.insertion.is_some() {
            headers.extend([Header::System("tuple"), Header::System("utility")]);
            if which.moved.is_some() {
                headers.push(Header::System("type_traits"));
            }
        } else if enum_key_shims {
            headers.push(Header::System("utility"));
        }
        if copied_key.is_some() || copied_value.is_some() {
            headers.extend([Header::System("cstdint"), Header::System("type_traits")]);
        }
        self.additional_functions.push(ExtraCpp {
            shared_declaration: Some(lines.join("\n")),
            declaration: Some(declaration),
            headers,
            ..Default::default()
        });
    }

    /// The one C++ helper which is the whole of what Rust can do with the
    /// opaque holder standing for a `const` reference to a C++ variable.
    ///
    /// Written against the holder's own typedef rather than against `T`: the
    /// referent is spelt `H::type`, which is exactly the `const T` the
    /// `std::reference_wrapper` was made with, so nothing here has to
    /// re-derive a C++ name for it. `get` answers a reference which is never
    /// null - that is what a `std::reference_wrapper` is - and its address is
    /// the referent's own, since the holder stores a pointer rather than a
    /// copy. `addressof` rather than `&`, because a class may overload
    /// `operator&` and one which does would hand back whatever it likes. See
    /// google/autocxx#94.
    fn generate_const_ref_shims(&mut self, tn: &QualifiedName) {
        let base = holder_companion_base(tn, &self.named_per_bridge, self.config);
        let holder_name = CppName::global(tn.get_final_item());
        let holder = holder_name.cpp();
        let holder_type = holder_name.member("type").cpp();
        let declaration = ConstRefShim::ALL
            .iter()
            .map(|shim| {
                let name = shim.cpp_name(&base);
                match shim {
                    ConstRefShim::Get => format!(
                        "inline {holder_type}* {name}(const {holder}& self) {{ return ::std::addressof(self.get()); }}"
                    ),
                }
            })
            .join("\n");
        self.additional_functions.push(ExtraCpp {
            declaration: Some(declaration),
            headers: vec![Header::System("functional"), Header::System("memory")],
            ..Default::default()
        });
    }

    /// The one C++ helper which is the whole of what Rust can do with the
    /// opaque holder of an instantiation of a user's smart pointer template.
    ///
    /// Written against the template argument rather than against a member
    /// typedef of the holder: the std smart pointers name their payload
    /// `element_type` and a template someone wrote need not name it at all, so
    /// the argument autocxx made the instantiation with is what is spelt here.
    /// `payload_cpp` is that argument as C++ wrote it, `const` included, so a
    /// `MyPtr<const T>` declares the `const T*` its `get` really returns. It is
    /// spelled here rather than during analysis so that it goes through this
    /// phase's name map, which is the one carrying the aliases that stand in
    /// for type names a function or variable of the same name hides.
    ///
    /// That declared return type is also what the `cxx::bridge` was told, and
    /// cxx typechecks the two against each other through a function pointer -
    /// so what Rust is handed is this declaration and not whatever the
    /// template's `get` returns. The body is what has to agree with the
    /// template, by C++'s ordinary rule for a return statement: a `get`
    /// returning a `const T*` where the argument was mutable does not compile,
    /// and one returning something implicitly convertible to `T*` compiles and
    /// converts. That is the arbitration the `smart_pointer!` directive
    /// promises, autocxx being unable to inspect a specialization. See
    /// google/autocxx#670.
    fn generate_custom_ptr_shims(&mut self, tn: &QualifiedName, payload_cpp: &str) {
        let base = holder_companion_base(tn, &self.named_per_bridge, self.config);
        let holder = CppName::global(tn.get_final_item()).cpp();
        let declaration = CustomPtrShim::ALL
            .iter()
            .map(|shim| {
                let name = shim.cpp_name(&base);
                let member = shim.cpp_member_name();
                match shim {
                    CustomPtrShim::Get => format!(
                        "inline {payload_cpp}* {name}(const {holder}& self) {{ return self.{member}(); }}"
                    ),
                }
            })
            .join("\n");
        self.additional_functions.push(ExtraCpp {
            declaration: Some(declaration),
            ..Default::default()
        });
    }

    /// The `std::function` of `signature`.
    fn std_function(&self, signature: &FunctionValueCpp) -> Result<String, ConvertErrorFromCpp> {
        let spell = |ty| {
            self.original_name_map
                .spell_declared(ty, Render::Cpp(NamePosition::Type))
        };
        let ret = signature
            .ret
            .as_ref()
            .map_or_else(|| Ok("void".to_string()), spell)?;
        let params: Vec<_> = signature.params.iter().map(spell).try_collect()?;
        Ok(format!(
            "{}<{ret}({})>",
            CppName::std("function").cpp(),
            params.join(", ")
        ))
    }

    fn generate_typedef(&mut self, tn: &QualifiedName, definition: &str) {
        let our_name = tn.get_final_item();
        // A function value type autocxx made for a function pointer's
        // signature may be the only `std::function` the headers never name.
        let std_function = CppName::std("function").written();
        let unqualified = definition.strip_prefix("::").unwrap_or(definition);
        let headers = if unqualified.starts_with(&format!("{std_function}<")) {
            vec![Header::System("functional")]
        } else {
            Vec::new()
        };
        self.additional_functions.push(ExtraCpp {
            type_definition: Some(format!("typedef {definition} {our_name};")),
            headers,
            ..Default::default()
        });
    }

    fn generate_subclass(
        &mut self,
        superclass: &QualifiedName,
        analysis: &SubclassAnalysis,
        subclass: &SubclassName,
        constructors: Vec<&CppFunction>,
        methods: Vec<SubclassFunction>,
    ) -> Result<(), ConvertErrorFromCpp> {
        let holder = subclass.holder();
        self.additional_functions.push(ExtraCpp {
            type_definition: Some(format!("struct {holder};")),
            ..Default::default()
        });
        let mut method_decls = Vec::new();
        for method in methods {
            // First the method which calls from C++ to Rust
            let mut fn_impl = self.generate_cpp_function_inner(
                method.fun,
                true,
                &ConversionDirection::CppCallsRust,
                true,
                Some(&method.fun.original_cpp_name),
            )?;
            method_decls.push(fn_impl.declaration.take().unwrap());
            self.additional_functions.push(fn_impl);
            // And now the function to be called from Rust for default implementation (calls superclass in C++)
            if let Some(super_fn_name) = method.cpp_super_fn_name {
                let mut super_method = method.fun.clone();
                super_method.pass_obs_field = PassObsField::No;
                // `super_foo` is a new method on the subclass which we call
                // from Rust on an ordinary lvalue, so it doesn't inherit the
                // superclass method's ref-qualifier - nor its `override`, since
                // it overrides nothing and only shares a shape with the method
                // that does.
                super_method.ref_qualifier = CppRefQualifier::None;
                // Nor its exception specification: `super_foo` calls the
                // superclass method instead of overriding it, and C++ lets a
                // function which may throw call one which may not.
                super_method.exception_specification = CppExceptionSpecification::None;
                super_method.is_virtual_override = false;
                // Named during analysis, where the cxx bridge was given the
                // same name to call it by.
                super_method.wrapper_function_name = super_fn_name.clone();
                super_method.payload = CppFunctionBody::StaticMethodCall(
                    superclass.get_namespace().clone(),
                    superclass.get_final_ident(),
                    method.fun.original_cpp_name.clone(),
                );
                // Defined out of line, as the peer's constructors are: every
                // translation unit reads the class definition. See
                // `GENERATED_SOURCE_MACRO`.
                let mut super_fn_impl = self.generate_cpp_function_inner(
                    &super_method,
                    true,
                    &ConversionDirection::CppCallsCpp,
                    true,
                    None,
                )?;
                method_decls.push(super_fn_impl.declaration.take().unwrap());
                self.additional_functions.push(super_fn_impl);
            }
        }
        // In future, for each superclass..
        let peer_cpp = self.original_name_map.respelled(&subclass.cpp()).cpp();
        let super_name = superclass.get_final_item();
        let super_cpp = self.original_name_map.cpp_name(superclass).cpp();
        let as_super = &analysis.upcasts.as_ref;
        let as_super_mut = &analysis.upcasts.as_mut;
        method_decls.push(format!(
            "const {super_cpp}& {as_super}() const {{ return *this; }}",
        ));
        method_decls.push(format!("{super_cpp}& {as_super_mut}() {{ return *this; }}"));
        if analysis.superclass_assignment_using {
            method_decls.push(format!(
                "using {};",
                self.original_name_map
                    .cpp_name(superclass)
                    .member("operator=")
                    .cpp()
            ));
        }
        // The destructor C++ would declare implicitly has the default
        // convention, which an override of one declared with another may not.
        let destructor_convention = &analysis.superclass_destructor_calling_convention;
        if !destructor_convention.is_default() {
            method_decls.push(format!(
                "{}~{}() override = default;",
                destructor_convention.cpp_declarator_prefix(),
                subclass.cpp()
            ));
            self.additional_functions.push(ExtraCpp {
                headers: vec![Header::CallingConventionPrelude(
                    destructor_convention.clone(),
                )],
                ..Default::default()
            });
        }
        // `std::unique_ptr<Superclass>` requires the superclass to be
        // destructible from wherever the deleter is instantiated, so only offer
        // this conversion when the superclass destructor is public. A protected
        // destructor is enough for the subclass itself, but not for this. It
        // also has to be virtual: the pointer handed over owns a subclass peer,
        // and `delete`ing that through a superclass pointer runs the wrong
        // destructor otherwise.
        if analysis.superclass_destructor_virtual
            && matches!(
                analysis.superclass_destructor_visibility,
                Some(CppVisibility::Public)
            )
        {
            let unique_ptr = CppName::std("unique_ptr").cpp();
            let superclass_cpp = self.original_name_map.cpp_name(superclass).cpp();
            self.additional_functions.push(ExtraCpp {
                declaration: Some(format!(
                    "inline {unique_ptr}<{superclass_cpp}> {}({unique_ptr}<{}> u) {{ return {unique_ptr}<{superclass_cpp}>(u.release()); }}",
                    generated_names::subclass_as_unique_ptr(&subclass.cpp().to_string(), super_name).0, peer_cpp,
                    )),
                    ..Default::default()
            });
        }
        // And now constructors
        let mut constructor_decls: Vec<String> = Vec::new();
        for constructor in constructors {
            let mut fn_impl = self.generate_cpp_function_inner(
                constructor,
                false,
                &ConversionDirection::CppCallsCpp,
                true,
                None,
            )?;
            let decl = fn_impl.declaration.take().unwrap();
            constructor_decls.push(decl);
            self.additional_functions.push(fn_impl);
        }
        // A peer is deleted through a `std::unique_ptr<Peer>`. Where no
        // virtual destructor was found for the superclass, the peer's is not
        // virtual either, and deleting a non-final polymorphic class that way
        // is clang's -Wdelete-non-abstract-non-virtual-dtor - about a class
        // someone might derive from and then delete through this pointer.
        // `final` forecloses that, which makes the deletion valid rather than
        // suppressing a warning about it, in generated code a `-Werror` user
        // cannot scope off.
        //
        // It is a restriction, so it is imposed only where it buys that: with
        // a virtual superclass destructor there is nothing to warn about, and
        // a C++ class deriving from the peer - which nothing documents, but
        // nothing forbids either - keeps working.
        let final_kw = if analysis.superclass_destructor_virtual {
            ""
        } else {
            " final"
        };
        let peer = subclass.cpp().as_cpp_name();
        self.additional_functions.push(ExtraCpp {
            type_definition: Some(format!(
                "class {}{} : public {}\n{{\npublic:\n{}\n{}\nvoid {}() const;\nprivate:\n{}<{}> obs;\nvoid really_remove_ownership();\n\n}};",
                subclass.cpp(),
                final_kw,
                self.original_name_map
                    .spell(superclass, NamePosition::ClassName),
                constructor_decls.join("\n"),
                method_decls.join("\n"),
                subclass.cpp_remove_ownership(),
                CppName::rust("Box").cpp(),
                CppName::global(&holder.to_string()).cpp()
            )),
            // An exchange, not an assignment: `obs` is what every virtual
            // method above dereferences, and releasing the holder it replaces
            // can release the subclass's last strong reference, which runs
            // Rust destructors. Those can call back into a virtual method
            // here, and can destroy this peer where the pair is self-owned. So
            // the replacement is in place first and the release is last - see
            // `autocxx::subclass::CppSubclassRustPeerHolder::unowned`.
            //
            // Written out of moves rather than `rust::Box::swap`, which
            // exchanges the pointers with an unqualified `swap`, so the
            // holder's own namespace can offer a better-matching one. These
            // statements name everything from the global namespace, cast the
            // holder to the parameter type the bridge declares, and write out
            // the types they bind: the peer's superclass is the user's own
            // class, so an unqualified name here is looked up in it, and
            // nothing found there may be a better match than the function this
            // means to call or supply a type quietly deduced from it. One that
            // is merely as good stops the build instead. Same reasoning as
            // `CppFunctionBody::FunctionCall`'s `::autocxx_move_or_copy`.
            //
            // A `sync` subclass's peer never writes `obs`, which other threads
            // may be reading: the Rust side hands the strong reference out in
            // a holder of its own - see
            // `autocxx::subclass::CppSubclassRustPeerHolderSync::release_ownership`.
            definition: Some(if self.config.is_sync_subclass(&subclass.id().to_string()) {
                format!(
                    "void {remove_definition}() const {{\nconst_cast<{peer_cpp}*>(this)->really_remove_ownership();\n}}\nvoid {really_remove}() {{\n// `obs` is never written: other threads may be reading it. Releasing\n// `owning` can destroy this object, so no statement follows it.\nconst ::rust::Box<{holder}> owning = {remove}(static_cast<const {holder}&>(*obs));\n}}\n",
                    remove_definition = defined_name(
                        Some(&peer),
                        &subclass.cpp_remove_ownership().to_string()
                    ),
                    really_remove = defined_name(Some(&peer), "really_remove_ownership"),
                    remove = CppName::global(&subclass.remove_ownership().to_string()).cpp(),
                    holder = CppName::global(&holder.to_string()).cpp(),
                )
            } else {
                format!(
                    "void {remove_definition}() const {{\nconst_cast<{peer_cpp}*>(this)->really_remove_ownership();\n}}\nvoid {really_remove}() {{\n// `obs` must be valid whenever Rust code can run. Releasing `owning` - the\n// first of these to be destroyed - can destroy this object, so no statement\n// follows it.\n::rust::Box<{holder}> replacement = {remove}(static_cast<const {holder}&>(*obs));\nconst ::rust::Box<{holder}> owning = ::std::move(obs);\nobs = ::std::move(replacement);\n}}\n",
                    remove_definition = defined_name(
                        Some(&peer),
                        &subclass.cpp_remove_ownership().to_string()
                    ),
                    really_remove = defined_name(Some(&peer), "really_remove_ownership"),
                    remove = CppName::global(&subclass.remove_ownership().to_string()).cpp(),
                    holder = CppName::global(&holder.to_string()).cpp(),
                )
            }),
            cpp_headers: vec![Header::CxxgenH],
            ..Default::default()
        });
        Ok(())
    }
}

/// The parameter through which a shim takes a `ty` moved in from Rust, the
/// pointer `UniquePtr::into_raw` released, and the statement which owns it,
/// the shim's first: on every path it is then destroyed exactly once, moved
/// from or not.
fn moved_value_parameter(ty: &str) -> (String, String) {
    (
        format!("{ty}* autocxx_value"),
        format!("::std::unique_ptr<{ty}> value(autocxx_value); "),
    )
}

/// What a shim moves the value [`moved_value_parameter`] owns out of.
const MOVED_VALUE: &str = "::std::move(*value)";

/// The `static_assert` that `ty`, a class `movable!` names as `cpp`, is
/// nothrow move-constructible, as `methods` moving it `into` need: a move
/// which throws would unwind into cxx's `noexcept` thunk.
fn nothrow_move_construction_assert(ty: &str, cpp: &str, methods: &str, into: &str) -> String {
    format!(
        "static_assert(::std::is_nothrow_move_constructible<{ty}>::value, \"autocxx: movable! names {cpp}, which {methods} move into {into}, but its move constructor may throw or cannot be called\");"
    )
}

/// `insert` on the multimap `range`, and its twins taking a Rust string for a
/// `std::string` key (`string_key`) or mapped value: one piecewise `emplace`,
/// the key and the mapped value each constructed in the node from what the
/// shim takes, its iterator discarded. A class moved in arrives as the
/// pointer Rust released, owned before anything else runs.
fn multimap_insert_shims(
    range: &CppName,
    shims: &MutatorShims,
    string_key: bool,
    value_form: InsertedValue,
) -> Vec<String> {
    let member = |name: &str| {
        range
            .member(name)
            .render(Render::Cpp(NamePosition::ClassName))
    };
    let key_type = member("key_type");
    let key = if string_key {
        format!("const {key_type}& key")
    } else {
        format!("{key_type} key")
    };
    let mapped_type = member("mapped_type");
    let range = range.render(Render::Cpp(NamePosition::ClassName));
    let (value, own, value_args) = match value_form {
        InsertedValue::ByReference => (
            format!("const {mapped_type}& value"),
            String::new(),
            "value",
        ),
        InsertedValue::Moved => {
            let (parameter, own) = moved_value_parameter(&mapped_type);
            (parameter, own, MOVED_VALUE)
        }
        InsertedValue::ByValue => (format!("{mapped_type} value"), String::new(), "value"),
    };
    let str_key = (
        "::rust::Str autocxx_str".to_string(),
        "autocxx_str.data(), autocxx_str.size()",
    );
    let str_value = (
        "::rust::Str autocxx_value".to_string(),
        "autocxx_value.data(), autocxx_value.size()",
    );
    let (key, value) = ((key, "key"), (value, value_args));
    [
        (Some(&shims.shim), &key, &value),
        (shims.str_shim.as_ref(), &str_key, &value),
        (shims.str_value_shim.as_ref(), &key, &str_value),
        (shims.str_str_value_shim.as_ref(), &str_key, &str_value),
    ]
    .into_iter()
    .filter_map(|(name, (key, key_args), (value, value_args))| {
        Some(format!(
            "inline void {}({range}& container, {key}, {value}) noexcept {{ {own}static_cast<void>(container.emplace(::std::piecewise_construct, ::std::forward_as_tuple({key_args}), ::std::forward_as_tuple({value_args}))); }}",
            name?
        ))
    })
    .collect()
}

/// An operator applied to its operands as C++ code writes it: prefix for a
/// unary operator, postfix for a postfix increment or decrement, and a binary
/// operator between its operands. A subscript is never one: C++ declares
/// `operator[]` a member, and a member is called by name.
fn operator_expression(
    operator: OverloadedOperator,
    name: &str,
    first: &str,
    second: Option<&str>,
) -> String {
    let token = name.trim_start_matches("operator");
    match (operator, second) {
        (OverloadedOperator::PostIncrement | OverloadedOperator::PostDecrement, _) => {
            format!("({first}){token}")
        }
        (_, Some(second)) => format!("({first}) {token} ({second})"),
        (_, None) => format!("{token}({first})"),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        defined_name, operand_parameter, render_declaration, size_helpers, Header, TypedPointer,
    };
    use crate::conversion::cpp_name::CppName;

    /// Each name a prelude spells with the `autocxx_` marker is one it says
    /// it defines in the global namespace.
    #[test]
    fn prelude_globals_list_every_name_of_theirs() {
        let headers = [
            Header::NewDeletePrelude,
            Header::MoveOrCopyPrelude,
            Header::ConstructIfPrelude,
            Header::DestroyPrelude,
            Header::ExactMemberPrelude,
            Header::ScopePrelude,
        ];
        for header in headers {
            let text = match header {
                Header::NewDeletePrelude => {
                    super::new_and_delete_prelude::NEW_AND_DELETE_PRELUDE.to_string()
                }
                Header::MoveOrCopyPrelude => {
                    super::move_or_copy_prelude::MOVE_OR_COPY_PRELUDE.to_string()
                }
                Header::ConstructIfPrelude => super::construct_if_prelude::construct_if_prelude(),
                Header::ExactMemberPrelude => {
                    super::exact_member_prelude::EXACT_MEMBER_PRELUDE.to_string()
                }
                Header::ScopePrelude => super::scope_prelude::SCOPE_PRELUDE.to_string(),
                _ => super::destroy_prelude::destroy_prelude(),
            };
            let spelled = text
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .filter(|word| word.starts_with("autocxx_"));
            for word in spelled {
                assert!(header.globals().contains(&word), "{word} is not listed");
            }
        }
    }

    /// Where a qualified name follows a type, the two must not read as one
    /// name: `::ns::R ::Peer::f` is `::ns::R::Peer::f` to C++.
    #[test]
    fn a_defined_member_does_not_extend_its_return_type() {
        let ret = CppName::in_namespace("ns", "R").cpp();
        let peer = CppName::global("Peer");
        let head = format!("{ret} {}", defined_name(Some(&peer), "f"));
        assert_eq!(head, "::ns::R Peer::f");
        let nested = CppName::in_namespace("ns", "Peer");
        assert_eq!(defined_name(Some(&nested), "f"), "ns::Peer::f");
        assert_eq!(defined_name(None, "f"), "f");
    }

    /// A typed pointer's declarator is parenthesized, so the class after the
    /// return type and after a calling convention starts its own name.
    #[test]
    fn a_member_pointer_declarator_keeps_its_class_apart() {
        let class = CppName::in_namespace("n", "C").cpp();
        let declare = |calling_convention| {
            render_declaration(&TypedPointer {
                calling_convention,
                member_of: Some(&class),
                ret: "::n::R",
                trailing_return: false,
                params: "const ::n::C&",
                qualifiers: " const",
                initializer: "&::n::C::f",
            })
        };
        assert_eq!(
            declare("").pointer_type,
            "::n::R (::n::C::*const )(const ::n::C&) const"
        );
        assert_eq!(
            declare("AUTOCXX_CALLING_CONVENTION_STDCALL ").declaration,
            "::n::R (AUTOCXX_CALLING_CONVENTION_STDCALL ::n::C::*const autocxx_callee)(const ::n::C&) const = &::n::C::f; "
        );
    }

    /// A cv-qualifier or a reference stays apart from the class it applies
    /// to.
    #[test]
    fn an_operand_parameter_is_qualified() {
        let class = CppName::in_namespace("n", "A");
        assert_eq!(operand_parameter(&class, true, false), "::n::A");
        assert_eq!(operand_parameter(&class, false, true), "const ::n::A&");
        assert_eq!(operand_parameter(&class, false, false), "::n::A&");
    }

    /// A `size_type` no wider than `std::size_t` is cast, a wider one
    /// clamped; the width picks the overload, so neither is compiled for a
    /// type it does not fit.
    #[test]
    fn size_type_is_converted_by_width() {
        let text = size_helpers("autocxx_size_0x1");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 5);
        assert!(lines[1].contains("clamp(S size, ::std::true_type)"));
        assert!(lines[1].contains("return static_cast<::std::size_t>(size);"));
        assert!(lines[2].contains("clamp(S size, ::std::false_type)"));
        assert!(lines[2].contains(
            "size > static_cast<S>((::std::numeric_limits<::std::size_t>::max)()) ? (::std::numeric_limits<::std::size_t>::max)()"
        ));
        assert!(lines[3].contains(
            "autocxx_size_0x1::clamp(size, ::std::integral_constant<bool, sizeof(S) <= sizeof(::std::size_t)>())"
        ));
        assert!(!text.contains("static_assert"));
    }
}
