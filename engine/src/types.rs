// Copyright 2020 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use crate::minisyn::Ident;
use crate::parse_callbacks::CppOriginalName;
use itertools::Itertools;
use proc_macro2::Span;
use quote::ToTokens;
use std::iter::Peekable;
use std::{fmt::Display, sync::Arc};
use syn::{parse_quote, PathSegment, TypePath};
use thiserror::Error;

use crate::conversion::std_kinds::StdKind;
use crate::conversion::CppName;
use crate::known_types::known_types;

pub fn make_ident<S: AsRef<str>>(id: S) -> Ident {
    Ident::new(id.as_ref(), Span::call_site())
}

/// Newtype wrapper for a C++ namespace.
#[derive(Debug, PartialEq, PartialOrd, Eq, Hash, Clone)]
#[allow(clippy::rc_buffer)]
pub struct Namespace(Arc<Vec<String>>);

impl Namespace {
    pub(crate) fn new() -> Self {
        Self(Arc::new(Vec::new()))
    }

    #[must_use]
    pub(crate) fn push(&self, segment: String) -> Self {
        let mut bigger = (*self.0).clone();
        bigger.push(segment);
        Self(Arc::new(bigger))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The namespace enclosing this one; the global namespace encloses itself.
    #[must_use]
    pub(crate) fn parent(&self) -> Self {
        let mut smaller = (*self.0).clone();
        smaller.pop();
        Self(Arc::new(smaller))
    }

    /// The innermost segment; empty for the global namespace.
    #[must_use]
    pub(crate) fn last(&self) -> &str {
        self.0.last().map_or("", String::as_str)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(std::string::String::as_str)
    }

    #[cfg(test)]
    pub(crate) fn from_user_input(input: &str) -> Self {
        Self(Arc::new(
            input
                .split("::")
                .map(std::string::ToString::to_string)
                .collect(),
        ))
    }

    pub(crate) fn depth(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn to_cpp_path(&self) -> String {
        self.0.join("::")
    }

    /// Whether a segment of this is spelled like the module bindgen invents
    /// for an anonymous namespace. For messages only: what is one is decided
    /// by [`AnonymousNamespaces`].
    pub(crate) fn is_within_anonymous_namespace(&self) -> bool {
        self.iter().any(is_anonymous_namespace_segment)
    }

    /// Whether `self` is `outer` or inside it.
    pub(crate) fn starts_with(&self, outer: &Self) -> bool {
        self.0.starts_with(&outer.0)
    }
}

/// The modules bindgen reported as standing for anonymous namespaces
/// (138-anonymous-namespace-fact.patch), by their bindgen paths.
#[derive(Default, Clone, Debug)]
pub struct AnonymousNamespaces(Vec<Namespace>);

impl AnonymousNamespaces {
    pub(crate) fn new(namespaces: impl IntoIterator<Item = Namespace>) -> Self {
        Self(namespaces.into_iter().collect())
    }

    /// Whether `ns` is the module of an anonymous namespace.
    #[must_use]
    pub(crate) fn is(&self, ns: &Namespace) -> bool {
        self.0.contains(ns)
    }

    /// Whether `ns` is, or is inside, an anonymous namespace.
    #[must_use]
    pub(crate) fn contain(&self, ns: &Namespace) -> bool {
        self.0.iter().any(|anonymous| ns.starts_with(anonymous))
    }

    /// Whether `name` is declared in an anonymous namespace, directly or
    /// through namespaces nested in one.
    #[must_use]
    pub(crate) fn declare(&self, name: &QualifiedName) -> bool {
        self.contain(name.get_namespace())
    }
}

/// `spelling`, a name or pattern handed to bindgen, as a pattern which also
/// matches it through the modules bindgen makes for anonymous namespaces,
/// which its allowlist paths include: C++ finds what one declares by the name
/// of the enclosing scope, so a directive spelling that name reaches it.
pub(crate) fn through_anonymous_namespaces(spelling: &str) -> String {
    spelling
        .split("::")
        .map(|segment| format!("(?:_bindgen_mod_id_[0-9]+::)*{segment}"))
        .join("::")
}

/// `spelling`, a C++ type as clang spells it, with the anonymous namespaces
/// clang writes in it left out: C++ finds what one declares by the name of
/// the enclosing scope, which the hoist makes the only declaration of it.
pub(crate) fn spelled_without_anonymous_namespaces(spelling: &str) -> String {
    spelling.replace("(anonymous namespace)::", "")
}

/// Whether a namespace segment is spelled like the module bindgen invents for
/// an anonymous namespace: `_bindgen_mod_id_` and the item's decimal id.
fn is_anonymous_namespace_segment(segment: &str) -> bool {
    segment
        .strip_prefix("_bindgen_mod_id_")
        .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
}

impl Display for Namespace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.to_cpp_path())
    }
}

/// How C++ spells the namespaces bindgen renamed.
///
/// A [`Namespace`] holds bindgen's module names, which are Rust identifiers: a
/// C++ `namespace loop` is the module `loop_`, as is a C++ `namespace loop_`.
/// That is the spelling autocxx names a namespace by everywhere else - in the
/// `ffi` mod, and in the directives - so only C++ text is written from this.
///
/// bindgen gives one module to a C++ `namespace loop` and a `namespace loop_`
/// declared beside it, and autocxx one [`Namespace`]; which of the two an item
/// in it came from is not kept. Such a namespace is [`Self::ambiguous`].
#[derive(Default, Clone, Debug)]
pub struct NamespaceSpellings(
    /// Every namespace bindgen reported, by its bindgen path, and each
    /// distinct way C++ writes that whole path.
    indexmap::map::IndexMap<Namespace, Vec<String>>,
);

impl NamespaceSpellings {
    /// Records that C++ writes a namespace bindgen calls `ns` as `cpp_path`.
    pub(crate) fn insert(&mut self, ns: Namespace, cpp_path: String) {
        let spellings = self.0.entry(ns).or_default();
        if !spellings.contains(&cpp_path) {
            spellings.push(cpp_path);
            spellings.sort();
        }
    }

    /// The C++ spellings of `ns`, where C++ has more than one for it.
    pub(crate) fn ambiguous(&self, ns: &Namespace) -> Option<&[String]> {
        self.0
            .get(ns)
            .filter(|spellings| spellings.len() > 1)
            .map(Vec::as_slice)
    }

    /// `ns` as C++ writes it: `a::loop` for bindgen's `a::loop_`. An
    /// [`Self::ambiguous`] one keeps bindgen's spelling; nothing is generated
    /// in it.
    pub(crate) fn cpp_path(&self, ns: &Namespace) -> String {
        match self.0.get(ns).map(Vec::as_slice) {
            Some([only]) => only.clone(),
            _ => ns.to_cpp_path(),
        }
    }

    /// `name` as C++ names it, given the C++ spelling of its final segment.
    pub(crate) fn cpp_name_with_final_item(
        &self,
        name: &QualifiedName,
        final_item: &str,
    ) -> CppName {
        CppName::in_namespace(&self.cpp_path(name.get_namespace()), final_item)
    }
}

impl<'a> IntoIterator for &'a Namespace {
    type Item = &'a String;

    type IntoIter = std::slice::Iter<'a, String>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

/// Any time we store a qualified name, we should use this. Stores the type
/// and its namespace. Namespaces should be stored without any
/// `bindgen::root` prefix; that means a type not in any C++
/// namespace should have an empty namespace segment list.
/// Some types have names that change as they flow through the
/// autocxx pipeline. e.g. you start with `std::string`
/// and end up with `CxxString`. This `TypeName` type can store
/// either. It doesn't directly have functionality to convert
/// from one to the other; `replace_type_path_without_arguments`
/// does that.
#[derive(PartialEq, PartialOrd, Eq, Hash, Clone)]
pub struct QualifiedName(Namespace, String);

impl QualifiedName {
    /// From a `TypePath` which starts with 'root'
    pub(crate) fn from_type_path(typ: &TypePath) -> Self {
        let mut seg_iter = typ.path.segments.iter().peekable();
        let first_seg = seg_iter.next().unwrap().ident.clone();
        if first_seg == "root" || first_seg == "output" {
            // This is a C++ type prefixed with a namespace,
            // e.g. std::string or something the user has defined.
            Self::from_segments(seg_iter) // all but 'root'
        } else {
            // This is actually a Rust type e.g.
            // std::os::raw::c_ulong. Start iterating from the beginning again.
            Self::from_segments(typ.path.segments.iter().peekable())
        }
    }

    fn from_segments<'a, T: Iterator<Item = &'a PathSegment>>(mut seg_iter: Peekable<T>) -> Self {
        let mut ns = Namespace::new();
        while let Some(seg) = seg_iter.next() {
            if seg_iter.peek().is_some() {
                ns = ns.push(seg.ident.to_string());
            } else {
                return Self(ns, seg.ident.to_string());
            }
        }
        unreachable!()
    }

    /// Create from a type encountered in the code.
    pub(crate) fn new(ns: &Namespace, id: Ident) -> Self {
        Self(ns.clone(), id.to_string())
    }

    /// Create from user input, e.g. a name in an `AllowPOD` directive.
    pub(crate) fn new_from_cpp_name(id: &str) -> Self {
        let mut seg_iter = id.split("::").peekable();
        let mut ns = Namespace::new();
        while let Some(seg) = seg_iter.next() {
            if seg_iter.peek().is_some() {
                if !seg.to_string().is_empty() {
                    ns = ns.push(seg.to_string());
                }
            } else {
                return Self(ns, seg.to_string());
            }
        }
        unreachable!()
    }

    /// Return the actual type name, without any namespace
    /// qualification. Avoid unless you have a good reason.
    pub(crate) fn get_final_item(&self) -> &str {
        &self.1
    }

    /// cxx doesn't accept names containing double underscores,
    /// but these are OK elsewhere in our output mod.
    pub(crate) fn validate_ok_for_cxx(&self) -> Result<(), InvalidIdentError> {
        validate_ident_ok_for_cxx(self.get_final_item())
    }

    /// Return the actual type name as an [Ident], without any namespace
    /// qualification. Avoid unless you have a good reason.
    pub(crate) fn get_final_ident(&self) -> Ident {
        make_ident(self.get_final_item())
    }

    pub(crate) const fn get_namespace(&self) -> &Namespace {
        &self.0
    }

    pub(crate) fn get_bindgen_path_idents(&self) -> Vec<Ident> {
        ["bindgen", "root"]
            .iter()
            .map(make_ident)
            .chain(self.get_root_path_idents())
            .collect()
    }

    pub(crate) fn get_root_path_idents(&self) -> Vec<Ident> {
        self.ns_segment_iter()
            .map(make_ident)
            .chain(std::iter::once(self.get_final_ident()))
            .collect()
    }

    /// Output the fully-qualified C++ name of this type.
    pub(crate) fn to_cpp_name(&self) -> String {
        let special_cpp_name = known_types().special_cpp_name(self);
        match special_cpp_name {
            Some(name) => name,
            None => self
                .0
                .iter()
                .chain(std::iter::once(self.1.as_str()))
                .join("::"),
        }
    }

    /// Whether a segment of the namespace is spelled like the module bindgen
    /// invents for an anonymous namespace. For messages only: what is one is
    /// decided by [`AnonymousNamespaces`].
    pub(crate) fn is_in_anonymous_namespace(&self) -> bool {
        self.0.is_within_anonymous_namespace()
    }

    /// The C++ name for a message, with each anonymous namespace written the
    /// way clang writes it: `foo::(anonymous namespace)::A`.
    pub(crate) fn to_cpp_name_for_diagnostics(&self) -> String {
        if !self.is_in_anonymous_namespace() {
            return self.to_cpp_name();
        }
        self.0
            .iter()
            .map(|segment| {
                if is_anonymous_namespace_segment(segment) {
                    "(anonymous namespace)"
                } else {
                    segment
                }
            })
            .chain(std::iter::once(self.1.as_str()))
            .join("::")
    }

    /// Generates a type path prefixed with `output::`
    pub(crate) fn to_type_path(&self) -> TypePath {
        if let Some(known_type_path) = known_types().known_type_type_path(self) {
            known_type_path
        } else {
            let segs = std::iter::once("output")
                .chain(self.ns_segment_iter())
                .chain(std::iter::once(self.1.as_str()))
                .map(make_ident);
            parse_quote! {
                #(#segs)::*
            }
        }
    }

    /// Iterator over segments in the namespace of this name.
    pub(crate) fn ns_segment_iter(&self) -> impl Iterator<Item = &str> {
        self.0.iter()
    }

    /// Iterate over all segments of this name.
    pub(crate) fn segment_iter(&self) -> impl Iterator<Item = &str> {
        self.ns_segment_iter()
            .chain(std::iter::once(self.get_final_item()))
    }
}

impl Display for QualifiedName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for seg in &self.0 {
            f.write_str(seg)?;
            f.write_str("::")?;
        }
        f.write_str(&self.1)
    }
}

impl std::fmt::Debug for QualifiedName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        Display::fmt(self, f)
    }
}

/// What to tell a user who has run into `std::function`.
///
/// Two different failures lead here, because the two standard libraries put
/// `std::function` beyond bindgen in two different ways, so the advice is
/// shared rather than written twice. See
/// [`crate::conversion::ConvertErrorFromCpp::UnsupportedStdFunction`] and
/// [`InvalidIdentError::BindgenOpaqueType`].
pub const STD_FUNCTION_ADVICE: &str = "A std::function parameter taken by value or by const reference is passed a Rust closure or a std::function C++ handed to Rust. One returned by value or by const reference reaches Rust as a type with a call method. Both hold where its signature returns void, a scalar or a raw pointer and takes only bool, integers, floating-point numbers, raw pointers and const references to classes autocxx binds or to std::string. Beyond that, std::function is not supported by bindgen or cxx, so autocxx cannot bind it. For C++ to call back into Rust otherwise, take a plain function pointer, subclass a C++ observer class from Rust or use extern_rust_function. See https://autocxx.dev/rust_calls.html#callbacks and https://github.com/google/autocxx/issues/1279.";

/// What autocxx does with a function pointer, for the refusals which name
/// one.
pub const FUNCTION_POINTER_ADVICE: &str = "A pointer to a function taken by value as a parameter is passed a Rust function or a closure which captures nothing, or, through the `_fn` entry point, an `Option<unsafe extern \"C\" fn(..)>`. Its signature may return void, bool, an integer, a floating-point number, a raw pointer or an enum autocxx binds as an integer newtype, and take any of those but plain char by value, or a reference to one of them or to a class autocxx binds, all with the default calling convention; a non-const reference only through the `_fn` entry point. See https://autocxx.dev/rust_calls.html#callbacks and https://github.com/google/autocxx/issues/227.";

/// Whether this is `std::function`, by name.
///
/// libstdc++ and libc++ hide it behind reserved implementation-detail names,
/// so bindgen erases it to an opaque blob and this never gets the chance to
/// fire; MSVC's standard library spells it as a partial specialization over a
/// function type, which bindgen keeps as a named class whose template parameter
/// it has discarded. That is the case this recognises: the name is right there
/// to be read, so the diagnostic should say what the user wrote rather than
/// which of bindgen's limits it landed on.
pub fn is_std_function(name: &QualifiedName) -> bool {
    StdKind::of(name) == Some(StdKind::Function)
}

/// What to tell a user who has run into `va_list`.
///
/// Refusal is the whole of the support, so the message has to carry the reason
/// there is nothing better: the type is a different type on each ABI, and
/// autocxx binds the by-value form on none of them. See
/// [`crate::conversion::ConvertErrorFromCpp::UnsupportedVaList`].
pub const VA_LIST_ADVICE: &str = "va_list is not bound by autocxx on any target. It is a different type on each ABI - a struct on AAPCS64 (arm64 Linux and Android), an array of one struct on x86-64 System V, which includes x86-64 macOS, and a plain char* on arm64 Apple platforms and on Windows - and the by-value form which most declarations use is one autocxx cannot bind where it is a struct. Rather than binding it on the targets whose ABI happens to fit and refusing it on the rest, which would make what a header binds depend on where it is built, autocxx refuses it everywhere. Give the C++ an overload which takes the arguments directly, or one which does the whole va_list traversal in C++, and bind that instead.";

/// The spellings `va_list` reaches bindgen under, per ABI.
///
/// `va_list` is a typedef for a builtin whose definition the target chooses,
/// so which of these a header produces is decided by the triple, not by the
/// header: `char *` on arm64 Apple platforms and on Windows, `__va_list_tag[1]`
/// on x86-64 System V - x86-64 macOS included, where a parameter decays to
/// `__va_list_tag *` and loses the typedef sugar entirely - and a struct on
/// AAPCS. Every spelling is listed because recognising only the portable one
/// would let the ABI decide whether autocxx refuses.
const VA_LIST_SPELLINGS: [&str; 8] = [
    "va_list",
    "__builtin_va_list",
    "__builtin_ms_va_list",
    "__builtin_sysv_va_list",
    "__gnuc_va_list",
    "__isoc_va_list",
    "__darwin_va_list",
    "__va_list_tag",
];

/// Whether this is `va_list` or one of the target-specific types it is an
/// alias for.
///
/// Only at the top level, and in `std` for the AAPCS `__va_list`, which is
/// where the C and C++ standards reserve these names. Somebody's own
/// `mylib::va_list` is their own type.
///
/// One route past this, on the targets which spell `va_list` as a typedef for
/// `char *` and only there: reached through a using-declaration - which is how
/// `<cstdarg>` provides `std::va_list` - the parameter arrives from bindgen as
/// `*mut c_char` with no name left to read, and binds. On every other target
/// the same route ends at a struct, which is refused. What the name would buy
/// there is uniformity, not correctness: where the typedef is `char *` the
/// binding it produces is that same type under its own name.
pub fn is_va_list(name: &QualifiedName) -> bool {
    let mut ns = name.ns_segment_iter();
    match ns.next() {
        None => VA_LIST_SPELLINGS.contains(&name.get_final_item()),
        // Clang declares the AAPCS `__va_list` in namespace std when
        // compiling C++, and nowhere else.
        Some("std") => ns.next().is_none() && name.get_final_item() == "__va_list",
        Some(_) => false,
    }
}

/// Problems representing C++ identifiers in a way which is compatible with
/// cxx.
#[derive(Error, Clone, Debug)]
pub enum InvalidIdentError {
    #[error("Union are not supported by autocxx (and their bindgen names have __ so are not acceptable to cxx)")]
    Union,
    #[error("Names containing __ are reserved by C++ so not acceptable to cxx")]
    TooManyUnderscores,
    #[error("bindgen could not represent this C++ type, and replaced it with an opaque blob of bytes, so autocxx has nothing it can pass across the language boundary. std::function is the usual cause. {}", STD_FUNCTION_ADVICE)]
    BindgenOpaqueType,
    #[error("bindgen decided to call this type _bindgen_ty_N because it couldn't deduce the correct name for it. That means we can't generate C++ bindings to it.")]
    BindgenTy,
    #[error("The item name '{0}' is a reserved word in Rust.")]
    ReservedName(String),
    #[error("The name '{0}' is reserved: autocxx names what it generates beside a type it manufactures '<type>_autocxx_<role>', where '<type>' contains 'AutocxxConcrete'")]
    ReservedForGeneratedName(String),
    #[error("The name '{0}' is reserved: autocxx gives it to a trait of its string utilities in every module of the bindings. Rename the C++ type, or add exclude_utilities!() if the utilities are not wanted.")]
    ReservedForStringUtility(String),
    #[error("The C++ namespace '{0}' is a Rust module of that name, and the bindings already have one: autocxx builds them from modules named 'bindgen', 'cxxbridge', 'output' and, at the top level, 'root'. cxx also reserves every name starting 'cxxbridge'.")]
    NamespaceReservedForBindings(String),
    #[error("The name '{0}' is reserved: autocxx names the glue it generates for a closure passed as a std::function 'AutocxxClosure<n>_0x<hash>'")]
    ReservedForClosureGlue(String),
    #[error("This item is in the namespace autocxx calls '{namespace}', which is one Rust module for the C++ namespaces {}: Rust names a namespace after a keyword with a trailing underscore, so the two cannot be told apart. Rename one of the namespaces, or generate nothing from either.", .cpp_spellings.iter().map(|s| format!("'{s}'")).collect::<Vec<_>>().join(" and "))]
    AmbiguousNamespace {
        namespace: String,
        cpp_spellings: Vec<String>,
    },
}

/// cxx doesn't allow identifiers containing __. These are OK elsewhere
/// in our output mod. It would be nice in future to think of a way we
/// can enforce this using the Rust type system, e.g. a newtype
/// wrapper for a `CxxCompatibleIdent` which is used in any context
/// where code will be output as part of the `#[cxx::bridge]` mod.
pub fn validate_ident_ok_for_cxx(id: &str) -> Result<(), InvalidIdentError> {
    validate_str_ok_for_rust(id)?;
    // Provide a couple of more specific diagnostics if we can.
    // Note there is no `__BindgenBitfieldUnit` case: a bitfield allocation
    // unit never reaches the bridge under that name, because
    // `type_helpers::unwrap_bitfield` replaces it with the byte array it
    // wraps. The type itself still can't be named in cxx, and falls through
    // to the `__` rule below, which is the truth about it.
    if id.starts_with("__BindgenUnionField") {
        Err(InvalidIdentError::Union)
    } else if id.starts_with("__BindgenOpaqueArray") {
        // bindgen's stand-in for a type it could not model: an array of bytes
        // of the right size and alignment. It reaches us as a parameter type,
        // a typedef target or a type in its own right, and in each case the
        // only thing wrong with it that the caller would otherwise hear about
        // is the `__` in its name, which explains nothing at all.
        Err(InvalidIdentError::BindgenOpaqueType)
    } else if id.contains("__") && !id.starts_with("__bindgen_marker") {
        Err(InvalidIdentError::TooManyUnderscores)
    } else if id.starts_with("_bindgen_ty_") {
        Err(InvalidIdentError::BindgenTy)
    } else {
        Ok(())
    }
}

pub fn validate_ident_ok_for_rust(label: &CppOriginalName) -> Result<(), InvalidIdentError> {
    validate_str_ok_for_rust(label.for_validation())
}

pub fn validate_str_ok_for_rust(label: &str) -> Result<(), InvalidIdentError> {
    let id = make_ident(label);
    syn::parse2::<syn::Ident>(id.into_token_stream())
        .map_err(|_| InvalidIdentError::ReservedName(label.to_string()))
        .map(|_| ())
}

/// When we're given a name like `some_function_bindgen_original1` returns
/// `some_function_autocxx_dedup_1`
pub fn strip_bindgen_original_suffix(effective_fun_name: &str) -> String {
    static BINDGEN_ORIGINAL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(.*)_bindgen_original(\d*)").expect("a valid regex literal")
    });
    let bindgen_original_re = &*BINDGEN_ORIGINAL;
    bindgen_original_re
        .captures(effective_fun_name)
        .map_or_else(
            || effective_fun_name.to_string(),
            |m| {
                let stem = m.get(1).unwrap().as_str();
                let overload_digits = m.get(2).unwrap().as_str();
                if overload_digits.is_empty() {
                    stem.to_string()
                } else {
                    // bindgen appended digits to disambiguate an overload.
                    // Do NOT reconstruct this as `{stem}{digits}`: that can
                    // collide with a *real* function of that name (e.g.
                    // overloads of `byteSwap` colliding with an actual
                    // `byteSwap2`), whereupon ApiVec's duplicate handling
                    // silently drops both. See google/autocxx#1316. This
                    // name is engine-internal (user-visible names come from
                    // the C++ original-name annotation plus the overload
                    // tracker), so make it collision-proof by construction.
                    crate::conversion::generated_names::companion(
                        stem,
                        &format!("dedup_{overload_digits}"),
                    )
                }
            },
        )
}

/// If this is an internal dedup name (`{stem}_autocxx_dedup_{N}`, or
/// `{stem}autocxx_underscored_dedup_{N}` for a stem ending in `_`),
/// return `{stem}`: the name shared by every overload which bindgen had
/// to disambiguate. Anything else returns `None`.
///
/// This is deliberately *not* a way to work out what such an overload
/// will be called in the generated `ffi` mod. Bindgen's `{N}` counts
/// overloads globally; the name users see is chosen much later by the
/// overload tracker, which numbers within a scope and skips names
/// belonging to real functions. The two agree only by coincidence.
pub fn dedup_name_stem(name: &str) -> Option<&str> {
    static DEDUP: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^(?:(.*[^_])_autocxx|(.*_)autocxx_underscored)_dedup_\d+$")
            .expect("a valid regex literal")
    });
    let dedup_re = &*DEDUP;
    dedup_re
        .captures(name)
        .map(|m| m.get(1).or_else(|| m.get(2)).unwrap().as_str())
}

/// When we're given a name like `some_function_bindgen_original1` returns
/// `some_function_autocxx_dedup_1`
pub fn strip_bindgen_original_suffix_from_ident(effective_fun_name: &syn::Ident) -> syn::Ident {
    make_ident(strip_bindgen_original_suffix(
        &effective_fun_name.to_string(),
    ))
    .0
}

#[cfg(test)]
mod tests {
    use crate::types::{
        dedup_name_stem, is_std_function, is_va_list, strip_bindgen_original_suffix, Namespace,
        NamespaceSpellings,
    };

    use super::QualifiedName;

    /// The name recognition behind the MSVC half of google/autocxx#1279. It
    /// cannot be reached from an integration test on a libstdc++ or libc++
    /// host, where bindgen erases `std::function` before autocxx ever sees the
    /// name, so this is what pins it.
    #[test]
    fn std_function_is_recognised_by_name() {
        assert!(is_std_function(&QualifiedName::new_from_cpp_name(
            "std::function"
        )));
        // Somebody else's `function` is not std::function.
        assert!(!is_std_function(&QualifiedName::new_from_cpp_name(
            "function"
        )));
        assert!(!is_std_function(&QualifiedName::new_from_cpp_name(
            "mylib::function"
        )));
        assert!(!is_std_function(&QualifiedName::new_from_cpp_name(
            "std::inner::function"
        )));
        // Nor are its neighbours in std.
        assert!(!is_std_function(&QualifiedName::new_from_cpp_name(
            "std::string"
        )));
        // Nor the MSVC base class it inherits from, which fails for its own
        // reasons and should keep saying so.
        assert!(!is_std_function(&QualifiedName::new_from_cpp_name(
            "std::_Get_function_impl"
        )));
    }

    /// Which name `va_list` arrives under is the target's choice, and no one
    /// host can produce more than its own. This is what pins the spellings
    /// the other ABIs use.
    #[test]
    fn va_list_is_recognised_under_every_abi_spelling() {
        for spelling in [
            // Every target which has <stdarg.h> at all.
            "va_list",
            // What the typedef resolves to, per target.
            "__builtin_va_list",
            "__builtin_ms_va_list",
            "__builtin_sysv_va_list",
            "__gnuc_va_list",
            "__isoc_va_list",
            "__darwin_va_list",
            // x86-64 System V, which is what a parameter decays to a pointer
            // to, the typedef having been lost.
            "__va_list_tag",
        ] {
            assert!(
                is_va_list(&QualifiedName::new_from_cpp_name(spelling)),
                "{spelling} went unrecognised"
            );
        }
        // AAPCS, which clang declares in std when compiling C++.
        assert!(is_va_list(&QualifiedName::new_from_cpp_name(
            "std::__va_list"
        )));
        // Somebody else's va_list is their own type.
        assert!(!is_va_list(&QualifiedName::new_from_cpp_name(
            "mylib::va_list"
        )));
        assert!(!is_va_list(&QualifiedName::new_from_cpp_name(
            "std::va_list"
        )));
        assert!(!is_va_list(&QualifiedName::new_from_cpp_name(
            "std::inner::__va_list"
        )));
        // Neighbouring names which are not it.
        assert!(!is_va_list(&QualifiedName::new_from_cpp_name("va_start")));
        assert!(!is_va_list(&QualifiedName::new_from_cpp_name(
            "__va_list_x"
        )));
    }

    #[test]
    fn test_ints() {
        assert_eq!(
            QualifiedName::new_from_cpp_name("i8").to_cpp_name(),
            "int8_t"
        );
        assert_eq!(
            QualifiedName::new_from_cpp_name("u64").to_cpp_name(),
            "uint64_t"
        );
    }

    #[test]
    fn test_strip() {
        assert_eq!(strip_bindgen_original_suffix("foo"), "foo");
        assert_eq!(strip_bindgen_original_suffix("foo_bindgen_original"), "foo");
        assert_eq!(
            strip_bindgen_original_suffix("foo_bindgen_original1"),
            "foo_autocxx_dedup_1"
        );
        assert_eq!(
            strip_bindgen_original_suffix("foo_bindgen_original1234"),
            "foo_autocxx_dedup_1234"
        );
        // The reconstruction must never equal a plausible real
        // function name: a real foo1 strips to itself.
        assert_ne!(
            strip_bindgen_original_suffix("foo_bindgen_original1"),
            strip_bindgen_original_suffix("foo1_bindgen_original")
        );
    }

    #[test]
    fn test_dedup_name_stem() {
        assert_eq!(dedup_name_stem("foo_autocxx_dedup_1"), Some("foo"));
        assert_eq!(
            dedup_name_stem("A::B::foo_autocxx_dedup_12"),
            Some("A::B::foo")
        );
        assert_eq!(dedup_name_stem("foo"), None);
        assert_eq!(dedup_name_stem("foo_autocxx_dedup_"), None);
        // Only a trailing marker counts, so a name which merely mentions
        // one isn't mistaken for an overload.
        assert_eq!(dedup_name_stem("foo_autocxx_dedup_1_bar"), None);
        // Anchored at the start too, and the stem never ends in `_` on the
        // `_autocxx` spelling.
        assert_eq!(dedup_name_stem("\nfoo_autocxx_dedup_1"), None);
        assert_eq!(dedup_name_stem("foo__autocxx_dedup_1"), None);
        assert_eq!(dedup_name_stem("foo_autocxxunderscored_dedup_1"), None);
        assert_eq!(
            dedup_name_stem("foo_autocxx_underscored_dedup_3"),
            Some("foo_")
        );
    }

    #[test]
    fn test_strip_takes_the_last_marker_and_its_digits_only() {
        assert_eq!(
            strip_bindgen_original_suffix("a_bindgen_original_b_bindgen_original"),
            "a_bindgen_original_b"
        );
        assert_eq!(
            strip_bindgen_original_suffix("foo_bindgen_original2bar"),
            "foo_autocxx_dedup_2"
        );
        assert_eq!(
            strip_bindgen_original_suffix("foo_bindgen_origina"),
            "foo_bindgen_origina"
        );
    }

    #[test]
    fn test_namespace_spellings() {
        let mut spellings = NamespaceSpellings::default();
        let ns = Namespace::from_user_input;
        spellings.insert(ns("a"), "a".to_string());
        spellings.insert(ns("a::type_"), "a::type".to_string());
        spellings.insert(ns("a::type_::mod_"), "a::type::mod".to_string());
        spellings.insert(ns("loop_"), "loop".to_string());
        spellings.insert(ns("loop_"), "loop_".to_string());
        spellings.insert(ns("loop_::inner"), "loop::inner".to_string());
        assert_eq!(spellings.cpp_path(&ns("a::type_::mod_")), "a::type::mod");
        assert_eq!(spellings.cpp_path(&ns("a")), "a");
        assert_eq!(spellings.cpp_path(&ns("b::loop_")), "b::loop_");
        assert_eq!(spellings.cpp_path(&ns("loop_::inner")), "loop::inner");
        assert_eq!(
            spellings.ambiguous(&ns("loop_")),
            Some(&["loop".to_string(), "loop_".to_string()][..])
        );
        assert_eq!(spellings.cpp_path(&ns("loop_")), "loop_");
        assert_eq!(spellings.ambiguous(&ns("a::type_")), None);
        assert_eq!(
            spellings
                .cpp_name_with_final_item(
                    &QualifiedName::new_from_cpp_name("a::type_::Plain"),
                    "Plain"
                )
                .written(),
            "a::type::Plain"
        );
        assert_eq!(
            spellings
                .cpp_name_with_final_item(&QualifiedName::new_from_cpp_name("Plain"), "Plain")
                .written(),
            "Plain"
        );
    }

    /// Anonymous namespaces at either end of a name and in its middle.
    #[test]
    fn anonymous_namespaces_are_recognised_and_spelled_as_clang_does() {
        let cases = [
            ("A", false, "A"),
            ("outer::A", false, "outer::A"),
            ("_bindgen_mod_id_4::A", true, "(anonymous namespace)::A"),
            (
                "outer::_bindgen_mod_id_4::A",
                true,
                "outer::(anonymous namespace)::A",
            ),
            (
                "_bindgen_mod_id_4::inner::A",
                true,
                "(anonymous namespace)::inner::A",
            ),
            (
                "_bindgen_mod_id_4::_bindgen_mod_id_5::A",
                true,
                "(anonymous namespace)::(anonymous namespace)::A",
            ),
            // Named namespaces which only look like bindgen's.
            (
                "library::_bindgen_mod_user::E",
                false,
                "library::_bindgen_mod_user::E",
            ),
            ("_bindgen_mod_id_::E", false, "_bindgen_mod_id_::E"),
            ("_bindgen_mod_id_4x::E", false, "_bindgen_mod_id_4x::E"),
        ];
        for (name, anonymous, spelled) in cases {
            let name = QualifiedName::new_from_cpp_name(name);
            assert_eq!(name.is_in_anonymous_namespace(), anonymous, "{name}");
            assert_eq!(name.to_cpp_name_for_diagnostics(), spelled);
        }
    }

    #[test]
    fn clang_spellings_lose_their_anonymous_namespaces() {
        for (spelling, expected) in [
            ("(anonymous namespace)::A", "A"),
            (
                "std::map<int, outer::(anonymous namespace)::B>",
                "std::map<int, outer::B>",
            ),
            (
                "int (*)((anonymous namespace)::(anonymous namespace)::A *)",
                "int (*)(A *)",
            ),
            (
                "(anonymous struct at a.h:1:1)",
                "(anonymous struct at a.h:1:1)",
            ),
        ] {
            assert_eq!(
                super::spelled_without_anonymous_namespaces(spelling),
                expected
            );
        }
    }

    /// A directive's name reaches what an anonymous namespace declares in
    /// the scope it names, however deep, and nothing else.
    #[test]
    fn spellings_reach_through_anonymous_namespaces() {
        for (spelling, path, matches) in [
            ("A", "A", true),
            ("A", "_bindgen_mod_id_17::A", true),
            ("A", "_bindgen_mod_id_17::_bindgen_mod_id_18::A", true),
            ("A", "ns::A", false),
            ("A", "_bindgen_mod_id_17::B", false),
            ("ns::A", "ns::_bindgen_mod_id_17::A", true),
            ("ns::A", "_bindgen_mod_id_3::ns::A", true),
            ("ns::A", "_bindgen_mod_id_3::ns::_bindgen_mod_id_4::A", true),
            ("ns::A", "ns::_bindgen_mod_user::A", false),
            ("ns::.*", "ns::_bindgen_mod_id_17::A", true),
            (
                "A_bindgen_original",
                "_bindgen_mod_id_17::A_bindgen_original",
                true,
            ),
        ] {
            let pattern = regex::Regex::new(&format!(
                "^({})$",
                super::through_anonymous_namespaces(spelling)
            ))
            .expect("a valid pattern");
            assert_eq!(pattern.is_match(path), matches, "{spelling} {path}");
        }
    }

    #[test]
    fn test_dedup_name_stem_ending_in_underscore() {
        let deduped = strip_bindgen_original_suffix("Range__Range__bindgen_original1");
        assert!(!deduped.ends_with("__autocxx_dedup_1"));
        assert_eq!(dedup_name_stem(&deduped), Some("Range__Range_"));
        assert_ne!(
            deduped,
            strip_bindgen_original_suffix("Range__Range_bindgen_original1")
        );
    }
}
