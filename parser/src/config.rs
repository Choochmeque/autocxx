// Copyright 2020 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use indexmap::map::IndexMap as HashMap;
use indexmap::set::IndexSet as HashSet;
use std::borrow::Cow;
use std::cell::Cell;
use std::hash::{Hash, Hasher};

use itertools::Itertools;
use proc_macro2::Span;
use quote::ToTokens;

#[cfg(feature = "reproduction_case")]
use quote::format_ident;
use syn::{
    parse::{Parse, ParseStream},
    Signature, Token, TypePath,
};
use syn::{Ident, Result as ParseResult};
use thiserror::Error;

use crate::borrow_source::BorrowSource;
use crate::callback_request::CallbackRequest;
use crate::cpp_names::{
    canonical_spacing, same_cpp_name, without_global_qualifiers, DirectiveSpelling, SpellingKind,
};
use crate::derives::DeriveMap;
use crate::enum_style::{EnumStyle, EnumStyleMap};
use crate::exception_request::ExceptionRequest;
use crate::stable_hash::stable_hash;
use crate::{
    directives::{
        get_directives, BLOCK_FUNCTIONS, CALLBACK, EXCEPTION, ITERABLE, MOVABLE,
        OVERRIDE_INHERITED, RETURNS_BORROW_FROM,
    },
    RustPath,
};

use quote::quote;

#[derive(PartialEq, Eq, Clone, Debug, Hash, Default)]
pub enum UnsafePolicy {
    AllFunctionsSafe,
    #[default]
    AllFunctionsUnsafe,
    ReferencesWrappedAllFunctionsSafe,
}

impl Parse for UnsafePolicy {
    fn parse(input: ParseStream) -> ParseResult<Self> {
        if input.parse::<Option<Token![unsafe]>>()?.is_some() {
            return Ok(Self::AllFunctionsSafe);
        }
        let r = match input.parse::<Option<syn::Ident>>()? {
            Some(id) => {
                if id == "unsafe_ffi" {
                    Ok(Self::AllFunctionsSafe)
                } else if id == "unsafe_references_wrapped" {
                    Ok(Self::ReferencesWrappedAllFunctionsSafe)
                } else {
                    Err(syn::Error::new(
                        id.span(),
                        "expected unsafe_ffi or unsafe_references_wrapped",
                    ))
                }
            }
            None => Ok(Self::AllFunctionsUnsafe),
        };
        if !input.is_empty() {
            return Err(syn::Error::new(
                Span::call_site(),
                "unexpected tokens within safety directive",
            ));
        }
        r
    }
}

impl ToTokens for UnsafePolicy {
    fn to_tokens(&self, tokens: &mut proc_macro2::TokenStream) {
        if *self == Self::AllFunctionsSafe {
            tokens.extend(quote! { unsafe });
        } else if *self == Self::ReferencesWrappedAllFunctionsSafe {
            tokens.extend(quote! { unsafe_references_wrapped });
        }
    }
}

impl UnsafePolicy {
    /// Whether we are treating C++ references as a different thing from Rust
    /// references and therefore have to generate lots of code for a `CppRef` type
    #[must_use]
    pub const fn requires_cpprefs(&self) -> bool {
        matches!(self, Self::ReferencesWrappedAllFunctionsSafe)
    }
}

/// An entry in the allowlist.
#[derive(Hash, Debug)]
pub enum AllowlistEntry {
    Item(DirectiveSpelling),
    Namespace(DirectiveSpelling),
}

impl AllowlistEntry {
    /// The names to give bindgen for this entry. A namespace has just the one;
    /// a named item may have several, because we can't tell which `::` in what
    /// the user wrote separates namespaces from nesting - see
    /// [`bindgen_spellings`].
    fn to_bindgen_items(&self) -> Box<dyn Iterator<Item = String>> {
        match self {
            Self::Item(i) => Box::new(bindgen_spellings(i.cpp())),
            Self::Namespace(ns) => Box::new(std::iter::once(format!("{}::.*", ns.cpp()))),
        }
    }
}

/// Every name bindgen might know an item by, given the name the user wrote.
///
/// bindgen flattens nesting, so a `struct Inner` inside a `struct Outer` in
/// namespace `ns` is `ns::Outer_Inner` to bindgen but `ns::Outer::Inner` to
/// C++ and to the person writing the directive. We can't tell which `::` in
/// what they wrote separates namespaces from nesting, so we offer bindgen
/// every split: for `a::b::c` that is `a::b::c`, `a::b_c` and `a_b_c`. Only
/// one can match anything, and an allowlist entry which matches nothing costs
/// nothing. See google/autocxx#1422.
fn bindgen_spellings(item: &str) -> impl Iterator<Item = String> {
    let segments: Vec<String> = item
        .split("::")
        .map(std::string::ToString::to_string)
        .collect();
    // Split point `k` treats everything from segment `k` on as one nested
    // type name, so those segments join with `_` and the namespaces before
    // them keep their `::`. `k == segments.len() - 1` reproduces what the
    // user wrote.
    (0..segments.len()).rev().map(move |k| {
        let nested = segments[k..].join("_");
        if k == 0 {
            nested
        } else {
            format!("{}::{}", segments[..k].join("::"), nested)
        }
    })
}

/// Whether the name autocxx knows a type by is one a directive naming
/// `directive` claims.
///
/// bindgen flattens a nested class into its enclosing one, so C++'s
/// `ns::Outer::MyPtr` is `ns::Outer_MyPtr`, and which `::` in what the user
/// wrote separates namespaces from nesting is not something this can know -
/// so every split is tried, exactly as an allowlist entry offers bindgen every
/// split.
///
/// A name may also be written without its namespaces, which is the latitude
/// `throws!` gives and carries the same cost: a short name claims every
/// template of that name, in every namespace. Both are compared by
/// [`canonical_spacing`].
#[must_use]
pub fn name_matches_directive(cpp_name: &str, directive: &str) -> bool {
    // Both sides are split, not just the directive: the name a template is
    // known by is bindgen's where a conversion asks, and C++'s where it was
    // rebuilt from a `concrete!` expression, and a directive written either way
    // means the same template.
    let candidates: Vec<String> = bindgen_spellings(&canonical_spacing(cpp_name)).collect();
    bindgen_spellings(&canonical_spacing(directive)).any(|spelling| {
        candidates.iter().any(|candidate| {
            *candidate == spelling || candidate.ends_with(&format!("::{spelling}"))
        })
    })
}

/// Whether the name autocxx knows a function by is one a directive naming
/// `directive` claims.
///
/// A member function is named by the class which declares it - `Outer::foo`,
/// and `ns::Outer::foo` with the namespaces in front - and the namespaces may
/// be left off, which is the latitude `throws!` has always given. That costs
/// what it costs everywhere else: a name written short claims every function
/// answering to it, in every class and every namespace.
///
/// `directive` is a [`DirectiveSpelling::cpp`], spaced already, and
/// `cpp_name` is spaced the same way, so that a name such as
/// `operator const ns::Box<int, char> &` matches however either is spaced.
fn function_name_matches_directive(cpp_name: &str, directive: &str) -> bool {
    let cpp_name = as_directives_name(cpp_name);
    cpp_name == directive || cpp_name.ends_with(&format!("::{directive}"))
}

/// A function name autocxx offers, read by the rule a directive's name is:
/// the name of a conversion operator to `::Alias` holds a `::` which
/// qualifies from the global namespace, as `A::operator ::Alias`, and the
/// name is spaced by [`canonical_spacing`].
fn as_directives_name(cpp_name: &str) -> String {
    let unqualified =
        without_global_qualifiers(cpp_name, SpellingKind::Name).unwrap_or(Cow::Borrowed(cpp_name));
    canonical_spacing(&unqualified).into_owned()
}

/// Whether a `throws!` request claims the function autocxx knows by
/// `cpp_name`.
///
/// `*` claims every function. `Scope::*` claims every name in which the
/// components of `Scope` appear in a row with at least one component after
/// them, wherever in the name they begin - the same latitude a name written
/// without its namespaces has. Anything else is a name, matched as
/// [`function_name_matches_directive`] matches one.
fn throws_request_matches(cpp_name: &str, request: &str) -> bool {
    if request == THROWS_ALL {
        return true;
    }
    match request.strip_suffix(THROWS_SCOPE_SUFFIX) {
        Some(scope) => {
            let cpp_name = as_directives_name(cpp_name);
            let scope: Vec<&str> = scope.split("::").collect();
            let name: Vec<&str> = cpp_name.split("::").collect();
            // `windows` over all but the last component, so that something
            // is left after the scope.
            name.last().is_some_and(|last| !last.is_empty())
                && name[..name.len() - 1]
                    .windows(scope.len())
                    .any(|window| window == scope.as_slice())
        }
        None => function_name_matches_directive(cpp_name, request),
    }
}

const THROWS_ALL: &str = "*";
const THROWS_SCOPE_SUFFIX: &str = "::*";

fn is_throws_wildcard(request: &str) -> bool {
    request == THROWS_ALL || request.ends_with(THROWS_SCOPE_SUFFIX)
}

/// How `throws!` designates a function which it designates at all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThrowsDesignation {
    /// Only wildcards match it.
    Wildcard,
    /// A request naming it matches it, whatever wildcards do too. Carries the
    /// first such request as written.
    Named(String),
}

impl ThrowsDesignation {
    /// The designation of a function asked about under several names: a
    /// request naming it under any of them outweighs wildcards.
    #[must_use]
    pub fn strongest(a: Option<Self>, b: Option<Self>) -> Option<Self> {
        match (a, b) {
            (Some(named @ Self::Named(_)), _) | (_, Some(named @ Self::Named(_))) => Some(named),
            (a, b) => a.or(b),
        }
    }
}

/// Refuses a `throws!` request with a `*` anywhere but in the two places
/// [`throws_request_matches`] reads one, or in the name of an operator, such as
/// a conversion operator to a pointer.
pub fn check_throws_request(spelling: &DirectiveSpelling) -> Result<(), String> {
    let request = spelling.cpp();
    let in_operator_name = !request.ends_with(THROWS_SCOPE_SUFFIX)
        && request
            .find("operator")
            .is_some_and(|start| !request[..start].contains('*'));
    let well_formed = !request.contains('*')
        || in_operator_name
        || request == THROWS_ALL
        || request
            .strip_suffix(THROWS_SCOPE_SUFFIX)
            .is_some_and(|scope| {
                scope
                    .split("::")
                    .all(|component| !component.is_empty() && !component.contains([':', '*']))
            });
    if well_formed {
        Ok(())
    } else {
        Err(format!(
            "throws!(\"{}\") has a `*` where throws! does not accept one. A wildcard \
             is either \"{THROWS_ALL}\", which designates every function, or a scope \
             followed by a final `{THROWS_SCOPE_SUFFIX}`, as in \"ns::MyClass::*\", which \
             designates every function in that scope.",
            spelling.written()
        ))
    }
}

/// The names one name-matching directive asked about, and which of them
/// matched something.
///
/// A directive which names nothing autocxx met - a misspelling, a name written
/// without the namespace which declares it, a name which used to exist - does
/// not do what it was written to do, and autocxx used to say nothing about it.
/// The most expensive silence is `throws!`: an
/// unmatched designation leaves the binding declared non-throwing, and the
/// first exception to escape meets cxx's `noexcept` boundary and terminates
/// the process.
///
/// Whether a request matched is recorded here, as each query is answered,
/// rather than derived afterwards from the APIs. Two reasons, both decisive.
/// `block!` and `block_constructors!` *remove* what they match, so by the time
/// analysis is over there is nothing left for a later pass to find. And a
/// confirmation written separately from the consumer can disagree with it -
/// `throws!` alone is asked three different ways at three spellings - which is
/// the failure `confirm_smart_pointer_directives_obeyed` avoids by hand and
/// this avoids by construction.
#[derive(Debug, Default)]
pub struct DirectiveList(Vec<DirectiveRequest>);

#[derive(Debug)]
struct DirectiveRequest {
    spelling: DirectiveSpelling,
    /// `Cell` because every consumer holds a shared `&IncludeCppConfig`; the
    /// config is threaded through the whole conversion and never held across
    /// threads.
    matched: Cell<bool>,
}

impl Hash for DirectiveList {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // The same byte stream `Vec<String>` feeds a hasher which takes the
        // default `write_length_prefix` - `crate::stable_hash`'s does - because
        // this list used to be a `Vec<String>` and [`ConfigHash`] keys archives
        // already on disk. What matched is an observation about one conversion,
        // not part of the block the user wrote, so it is deliberately not
        // hashed; `test_config_hash_ignores_what_matched` pins that.
        self.0.len().hash(state);
        for request in &self.0 {
            request.spelling.hash(state);
        }
    }
}

/// Each C++ name once, as the first of `spellings` naming it spells it: a
/// name written twice, or with and without a leading `::`, is one request.
fn first_of_each<'a>(
    spellings: impl Iterator<Item = &'a DirectiveSpelling>,
) -> impl Iterator<Item = &'a DirectiveSpelling> {
    let mut seen = std::collections::HashSet::new();
    spellings.filter(move |spelling| seen.insert(spelling.cpp()))
}

impl DirectiveList {
    pub(crate) fn push(&mut self, request: DirectiveSpelling) {
        self.0.push(DirectiveRequest {
            spelling: request,
            matched: Cell::new(false),
        });
    }

    /// Every request as autocxx matches it, without recording anything.
    ///
    /// For callers which hand the whole list somewhere rather than ask it
    /// about a name - `bindgen`, a reproduction case - since handing a request
    /// on is not evidence that anything answered to it.
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.spellings().map(DirectiveSpelling::cpp)
    }

    /// Every request, as written and as matched, without recording anything:
    /// each C++ name once, as the first request naming it spells it.
    pub fn spellings(&self) -> impl Iterator<Item = &DirectiveSpelling> {
        first_of_each(self.as_written())
    }

    /// Every request in the order written, repeats included: for a list kept
    /// beside another by position, and for a reproduction case.
    pub(crate) fn as_written(&self) -> impl Iterator<Item = &DirectiveSpelling> {
        self.0.iter().map(|request| &request.spelling)
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether any request matches `is_match`, recording those which do.
    ///
    /// Every request is tried rather than stopping at the first hit: a second
    /// request which also matches has equally done its job, and short-circuiting
    /// would leave it looking unmatched.
    fn matches(&self, mut is_match: impl FnMut(&str) -> bool) -> bool {
        let mut matched_any = false;
        for request in &self.0 {
            if is_match(request.spelling.canonical()) {
                request.matched.set(true);
                matched_any = true;
            }
        }
        matched_any
    }

    /// Whether any request names `cpp_name`, however it is spaced, recording
    /// those which do.
    fn matches_name(&self, cpp_name: &str) -> bool {
        let cpp_name = canonical_spacing(cpp_name);
        self.matches(|request| request == cpp_name)
    }

    /// The requests which match `is_match`, by position in this list,
    /// recording each of them as matched.
    ///
    /// For a directive which carries something alongside the name, so the
    /// caller needs to know *which* requests answered rather than only that
    /// one did. Every request is tried, for the reason [`Self::matches`]
    /// gives.
    fn matching_indices(&self, mut is_match: impl FnMut(&str) -> bool) -> Vec<usize> {
        let mut hits = Vec::new();
        for (index, request) in self.0.iter().enumerate() {
            if is_match(request.spelling.canonical()) {
                request.matched.set(true);
                hits.push(index);
            }
        }
        hits
    }

    fn clear_matches(&self) {
        for request in &self.0 {
            request.matched.set(false);
        }
    }

    /// The requests which nothing matched during this conversion, as
    /// written.
    fn unmatched(&self) -> impl Iterator<Item = &str> {
        self.0
            .iter()
            .filter(|request| !request.matched.get())
            .map(|request| request.spelling.written())
    }
}

/// A [`DirectiveList`] for a directive added after [`ConfigHash`] keyed
/// archives: it feeds the hasher nothing while empty, so a block which does not
/// use the directive keeps the hash it had before the directive existed.
#[derive(Debug, Default)]
pub struct AddedDirectiveList(pub(crate) DirectiveList);

impl Hash for AddedDirectiveList {
    fn hash<H: Hasher>(&self, state: &mut H) {
        if !self.0.is_empty() {
            self.0.hash(state);
        }
    }
}

/// The `exception!` requests: an [`AddedDirectiveList`] which, when not
/// empty, also feeds the hasher the directive's name, so that a block
/// registering a class never hashes like one writing a `movable!` of it.
#[derive(Debug, Default)]
pub struct ExceptionClassList(pub(crate) DirectiveList);

impl Hash for ExceptionClassList {
    fn hash<H: Hasher>(&self, state: &mut H) {
        if !self.0.is_empty() {
            EXCEPTION.hash(state);
            self.0.hash(state);
        }
    }
}

/// The `iterable!` requests: an [`AddedDirectiveList`] which, when not empty,
/// also feeds the hasher the directive's name, as [`ExceptionClassList`] does.
#[derive(Debug, Default)]
pub struct IterableList(pub(crate) DirectiveList);

impl Hash for IterableList {
    fn hash<H: Hasher>(&self, state: &mut H) {
        if !self.0.is_empty() {
            ITERABLE.hash(state);
            self.0.hash(state);
        }
    }
}

/// The `override_inherited!` requests, as superclass and method name, in the
/// order written. Hashed only when not empty, with the directive's name, so a
/// block without the directive keeps the hash it had before it existed.
#[derive(Debug, Default)]
pub struct OverrideInheritedList(pub(crate) Vec<(DirectiveSpelling, DirectiveSpelling)>);

impl Hash for OverrideInheritedList {
    fn hash<H: Hasher>(&self, state: &mut H) {
        if !self.0.is_empty() {
            OVERRIDE_INHERITED.hash(state);
            self.0.hash(state);
        }
    }
}

/// Name-matching requests which each carry something alongside the name,
/// held together so that a payload is only ever reached through its own
/// request.
///
/// The names are a [`DirectiveList`], so that a request naming nothing
/// autocxx met is reported by the same machinery as every other name-matching
/// directive.
#[derive(Debug)]
struct PairedRequests<P> {
    names: DirectiveList,
    payloads: Vec<P>,
}

impl<P> Default for PairedRequests<P> {
    fn default() -> Self {
        Self {
            names: DirectiveList::default(),
            payloads: Vec::new(),
        }
    }
}

impl<P: Hash> Hash for PairedRequests<P> {
    /// The names, then the payloads: the bytes the two lists fed the hasher
    /// when they were held apart.
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.names.hash(state);
        self.payloads.hash(state);
    }
}

impl<P: PartialEq + Clone> PairedRequests<P> {
    /// Record a request, or return the payload of an earlier one naming the
    /// same C++ name which `payload` contradicts.
    fn push(&mut self, name: DirectiveSpelling, payload: P) -> Result<(), P> {
        if let Some(previous) = self
            .iter()
            .find(|(earlier, _)| earlier.cpp() == name.cpp())
            .map(|(_, earlier)| earlier.clone())
        {
            if previous != payload {
                return Err(previous);
            }
        }
        self.names.push(name);
        self.payloads.push(payload);
        Ok(())
    }
}

impl<P> PairedRequests<P> {
    /// Every request in the order written, repeats included.
    fn iter(&self) -> impl Iterator<Item = (&DirectiveSpelling, &P)> {
        self.names.as_written().zip(self.payloads.iter())
    }

    /// The requests which match `is_match`, by position, with their
    /// payloads, recording each as matched.
    fn matching(&self, is_match: impl FnMut(&str) -> bool) -> Vec<(usize, &P)> {
        self.names
            .matching_indices(is_match)
            .into_iter()
            .filter_map(|index| self.payloads.get(index).map(|payload| (index, payload)))
            .collect()
    }

    const fn is_empty(&self) -> bool {
        self.payloads.is_empty()
    }
}

/// The `returns_borrow_from!` requests, as function name and borrowed-from
/// parameter.
#[derive(Debug, Default, Hash)]
pub struct BorrowSourceList(PairedRequests<BorrowSource>);

/// What the `returns_borrow_from!` directives say about one function.
#[derive(Debug, PartialEq, Eq)]
pub enum BorrowSourceMatch {
    /// No directive named this function.
    None,
    /// One parameter, which every directive naming this function agreed on.
    One(BorrowSource),
    /// Directives naming this function disagreed about which parameter it
    /// borrows from, so there is no promise to act on. The two spellings which
    /// disagree, in the order they were written.
    Conflict(BorrowSource, BorrowSource),
}

impl BorrowSourceList {
    /// Record that the reference `function` returns borrows from `source`, or
    /// report the directive it contradicts.
    ///
    /// A contradiction is caught here only where the two directives name the
    /// function identically; one written short - `"set"` against
    /// `"ns::C::set"` - is a name whose reach nothing knows until the C++ has
    /// been read, and is settled by [`Self::borrow_source`] instead.
    pub(crate) fn push(
        &mut self,
        function: DirectiveSpelling,
        source: BorrowSource,
    ) -> Result<(), BorrowSource> {
        self.0.push(function, source)
    }

    /// The parameter the reference returned by `cpp_name` borrows from.
    ///
    /// `cpp_name` is one of the names the function answers to, as
    /// [`IncludeCppConfig::is_on_function_blocklist`] takes it, so a caller
    /// asks about every one of them and each records its own match.
    fn borrow_source(&self, cpp_name: &str) -> BorrowSourceMatch {
        let hits = self
            .0
            .matching(|request| function_name_matches_directive(cpp_name, request));
        let mut found: Option<&BorrowSource> = None;
        for (_, source) in hits {
            match found {
                None => found = Some(source),
                Some(first) if first != source => {
                    return BorrowSourceMatch::Conflict(first.clone(), source.clone())
                }
                Some(_) => {}
            }
        }
        found.map_or(BorrowSourceMatch::None, |source| {
            BorrowSourceMatch::One(source.clone())
        })
    }

    /// The names, for the machinery reporting a request which matched
    /// nothing.
    const fn functions(&self) -> &DirectiveList {
        &self.0.names
    }

    /// Every request, as written. For a caller which hands the whole list
    /// somewhere - a reproduction case - rather than asking it about a name;
    /// see [`DirectiveList::iter`].
    #[cfg(feature = "reproduction_case")]
    pub fn iter(&self) -> impl Iterator<Item = (&str, &BorrowSource)> {
        self.0
            .iter()
            .map(|(function, source)| (function.written(), source))
    }
}

/// The `callback!` requests, as function name and what the directive says
/// of it, held as `returns_borrow_from!` requests are.
#[derive(Debug, Default)]
pub struct CallbackList(PairedRequests<CallbackRequest>);

impl Hash for CallbackList {
    /// Nothing for an empty list, so that a block without the directive keeps
    /// the hash it had before the directive existed.
    fn hash<H: Hasher>(&self, state: &mut H) {
        if !self.0.is_empty() {
            CALLBACK.hash(state);
            self.0.hash(state);
        }
    }
}

/// What the `callback!` directives say about one function.
#[derive(Debug, PartialEq, Eq)]
pub enum CallbackMatch {
    /// No directive named this function.
    None,
    /// One request, which every directive naming this function agrees with,
    /// and the position of each of those directives among the `callback!`
    /// directives.
    One(Vec<usize>, CallbackRequest),
    /// Two directives naming this function which say different things, by
    /// position, in the order they were written.
    Conflict(usize, usize),
}

impl CallbackList {
    /// Record a request, or report the one naming `function` identically
    /// which it contradicts.
    pub(crate) fn push(
        &mut self,
        function: DirectiveSpelling,
        request: CallbackRequest,
    ) -> Result<(), CallbackRequest> {
        self.0.push(function, request)
    }

    fn request(&self, cpp_name: &str) -> CallbackMatch {
        let hits = self
            .0
            .matching(|request| function_name_matches_directive(cpp_name, request));
        let Some(&(first, first_request)) = hits.first() else {
            return CallbackMatch::None;
        };
        if let Some(&(other, _)) = hits.iter().find(|(_, request)| *request != first_request) {
            return CallbackMatch::Conflict(first, other);
        }
        CallbackMatch::One(
            hits.iter().map(|&(index, _)| index).collect(),
            first_request.clone(),
        )
    }

    /// The function name of the request at `index`, as written.
    #[must_use]
    pub fn function(&self, index: usize) -> &str {
        self.0
            .iter()
            .nth(index)
            .map_or("", |(function, _)| function.written())
    }

    /// Every request, in the order written.
    pub fn iter(&self) -> impl Iterator<Item = (&DirectiveSpelling, &CallbackRequest)> {
        self.0.iter()
    }
}

/// A name-matching directive request which nothing answered to. See
/// [`IncludeCppConfig::unmatched_directives`].
pub struct UnmatchedDirective {
    /// The directive as written in `include_cpp!`, without its `!`.
    pub directive: &'static str,
    /// The name it asked about.
    pub request: String,
}

/// Allowlist configuration.
#[derive(Hash, Debug)]
pub enum Allowlist {
    Unspecified(Vec<AllowlistEntry>),
    All,
    Specific(Vec<AllowlistEntry>),
}

/// Errors that may be encountered while adding allowlist entries.
#[derive(Error, Debug)]
pub enum AllowlistErr {
    #[error("Conflict between generate/generate_ns! and generate_all! - use one not both")]
    ConflictingGenerateAndGenerateAll,
}

impl Allowlist {
    pub fn push(&mut self, item: AllowlistEntry) -> Result<(), AllowlistErr> {
        match self {
            Self::Unspecified(ref mut uncommitted_list) => {
                let new_list = uncommitted_list
                    .drain(..)
                    .chain(std::iter::once(item))
                    .collect();
                *self = Self::Specific(new_list);
            }
            Self::All => {
                return Err(AllowlistErr::ConflictingGenerateAndGenerateAll);
            }
            Self::Specific(list) => list.push(item),
        }
        Ok(())
    }

    pub(crate) fn set_all(&mut self) -> Result<(), AllowlistErr> {
        if matches!(self, Self::Specific(..)) {
            return Err(AllowlistErr::ConflictingGenerateAndGenerateAll);
        }
        *self = Self::All;
        Ok(())
    }
}

#[allow(clippy::derivable_impls)] // nightly-only
impl Default for Allowlist {
    fn default() -> Self {
        Self::Unspecified(Vec::new())
    }
}

#[derive(Debug)]
pub struct Subclass {
    pub superclass: DirectiveSpelling,
    pub subclass: Ident,
    /// Whether the subclass may be shared between threads: `sync` in the
    /// `subclass!` directive or the `#[subclass]` attribute.
    pub sync: bool,
}

/// The global function a subclass's peer is upcast through inside a
/// `UniquePtr`, `<subclass>Cpp_As_<superclass>_UniquePtr`, joined as autocxx
/// joins it: no `__` where the superclass's name ends in `_`.
fn peer_unique_ptr_upcast(sc: &Subclass) -> String {
    let superclass = sc.superclass.cpp();
    let superclass = superclass
        .rsplit("::")
        .next()
        .unwrap_or(superclass)
        .trim_start_matches('_');
    let joint = if superclass.ends_with('_') { "" } else { "_" };
    format!("{}Cpp_As_{superclass}{joint}UniquePtr", sc.subclass)
}

/// `sync` is hashed only when set, so a block with no `sync` subclass keeps
/// the key it had before the flag existed.
impl std::hash::Hash for Subclass {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.superclass.hash(state);
        self.subclass.hash(state);
        if self.sync {
            self.sync.hash(state);
        }
    }
}

#[derive(Clone, Hash)]
pub struct RustFun {
    pub path: RustPath,
    pub sig: Signature,
    pub has_receiver: bool,
}

impl std::fmt::Debug for RustFun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RustFun")
            .field("path", &self.path)
            .field("sig", &self.sig.to_token_stream().to_string())
            .finish()
    }
}

#[derive(Debug, Clone, Hash)]
pub struct ExternCppType {
    pub rust_path: TypePath,
    pub opaque: bool,
}

/// What directives say about C++ types, by each type's name as autocxx
/// matches it, so that a name written with and without a leading `::` is one
/// key. Each key keeps the spelling it was first written with, and the map is
/// hashed as written.
#[derive(Debug)]
pub struct SpelledMap<V>(HashMap<String, (DirectiveSpelling, V)>);

impl<V> Default for SpelledMap<V> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

impl<V: Hash> Hash for SpelledMap<V> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        for (spelling, value) in self.0.values() {
            spelling.hash(state);
            value.hash(state);
        }
    }
}

impl<V> SpelledMap<V> {
    /// What is held for the type autocxx matches as `cpp`, however it is
    /// spaced.
    #[must_use]
    pub fn get(&self, cpp: &str) -> Option<&V> {
        self.get_spelled(cpp).map(|(_, value)| value)
    }

    /// The spelling and value held for the type autocxx matches as `cpp`,
    /// however it is spaced.
    #[must_use]
    pub fn get_spelled(&self, cpp: &str) -> Option<(&DirectiveSpelling, &V)> {
        self.0
            .get(canonical_spacing(cpp).as_ref())
            .map(|(spelling, value)| (spelling, value))
    }

    /// Hold `value` for `spelling`'s type, replacing what was held for it
    /// but keeping the spelling first written.
    pub(crate) fn insert(&mut self, spelling: DirectiveSpelling, value: V) {
        match self.0.get_mut(spelling.cpp()) {
            Some((_, held)) => *held = value,
            None => {
                self.0.insert(spelling.cpp().to_string(), (spelling, value));
            }
        }
    }

    /// The value held for `spelling`'s type, made by `make` if there is none.
    pub(crate) fn entry_or_insert_with(
        &mut self,
        spelling: DirectiveSpelling,
        make: impl FnOnce() -> V,
    ) -> &mut V {
        &mut self
            .0
            .entry(spelling.cpp().to_string())
            .or_insert_with(|| (spelling, make()))
            .1
    }

    /// Every type's spelling and value, in the order first written.
    pub fn iter(&self) -> impl Iterator<Item = (&DirectiveSpelling, &V)> {
        self.0.values().map(|(spelling, value)| (spelling, value))
    }

    /// Every value, in the order first written.
    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.0.values().map(|(_, value)| value)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// The `extern_cpp_type!` and `extern_cpp_opaque_type!` imports.
pub type ExternCppTypeMap = SpelledMap<ExternCppType>;

/// The `concrete!` names, by the C++ type each names.
pub type ConcretesMap = SpelledMap<Ident>;

/// The key an `include_cpp!` block's generated bindings are filed under in a
/// JSON archive (see [`crate::MultiBindings`]).
///
/// The codegen phase and the macro phase are separate processes which never
/// share a config: the codegen augments its copy - `confirm_complete`, plus
/// every subclass, `extern_rust_function` and `--auto-allowlist` use it
/// discovers in the file - while the macro sees only what the user wrote.
/// Both must therefore key on the block *as written*, so the hash is taken
/// when the block is parsed, before anything can augment it, and carried from
/// there: `IncludeCpp::config_hash` on the macro side and
/// `IncludeCppEngine::config_hash` on the codegen side. Hashing a config after
/// something has augmented it gives a key nothing looks up.
#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub struct ConfigHash(pub(crate) u64);

#[derive(Debug, Default, Hash)]
pub struct IncludeCppConfig {
    pub inclusions: Vec<String>,
    pub unsafe_policy: UnsafePolicy,
    pub parse_only: bool,
    pub exclude_impls: bool,
    pub prettify: bool,
    pub(crate) pod_requests: DirectiveList,
    pub allowlist: Allowlist,
    pub(crate) blocklist: DirectiveList,
    pub(crate) constructor_blocklist: DirectiveList,
    /// The functions and methods a `block_functions!` directive withholds,
    /// named as C++ names them.
    pub(crate) function_blocklist: DirectiveList,
    pub(crate) instantiable: DirectiveList,
    /// The class templates a `smart_pointer!` directive says hold a pointer to
    /// their argument, named as C++ names them. Every instantiation of one gets
    /// an accessor for what it points at.
    pub smart_pointers: DirectiveList,
    pub(crate) exclude_utilities: bool,
    pub(crate) mod_name: Option<Ident>,
    pub rust_types: Vec<RustPath>,
    pub subclasses: Vec<Subclass>,
    pub extern_rust_funs: Vec<RustFun>,
    pub concretes: ConcretesMap,
    pub externs: ExternCppTypeMap,
    pub(crate) opaquelist: DirectiveList,
    pub(crate) throws_list: DirectiveList,
    /// What each `returns_borrow_from!` directive promises about the lifetime
    /// of a reference a named C++ function returns.
    pub(crate) returns_borrow_from: BorrowSourceList,
    pub(crate) enum_styles: EnumStyleMap,
    pub(crate) derives: DeriveMap,
    /// The classes a `movable!` directive states are nothrow move-constructible
    /// and nothrow move-assignable, named as C++ spells them.
    pub(crate) movable: AddedDirectiveList,
    /// The classes an `exception!` directive registers, named as C++ spells
    /// them: a `throws!` function which throws one hands Rust a copy.
    pub(crate) exception_classes: ExceptionClassList,
    /// The C++ types an `iterable!` directive asks to iterate from Rust, as
    /// written.
    pub(crate) iterables: IterableList,
    /// The functions a `callback!` directive pairs a callback and its
    /// context pointer in.
    pub(crate) callbacks: CallbackList,
    /// The inherited virtual methods an `override_inherited!` directive lets
    /// Rust subclasses of a class override.
    pub(crate) override_inherited: OverrideInheritedList,
    /// See [`Self::set_reached_through_using`].
    pub(crate) reached_through_using: ReachedThroughUsing,
}

/// The declarations `generate!` directives reach through namespace-scope
/// using-declarations. Learned from the header for one conversion, like what
/// a directive matched, so it is not hashed.
#[derive(Debug, Default)]
pub struct ReachedThroughUsing(Vec<String>);

impl Hash for ReachedThroughUsing {
    fn hash<H: Hasher>(&self, _state: &mut H) {}
}

impl Parse for IncludeCppConfig {
    fn parse(input: ParseStream) -> ParseResult<Self> {
        let mut config = Self::default();

        while !input.is_empty() {
            let has_hexathorpe = input.parse::<Option<syn::token::Pound>>()?.is_some();
            let ident: syn::Ident = input.parse()?;
            let args;
            let (possible_directives, to_parse, parse_completely) = if has_hexathorpe {
                (&get_directives().need_hexathorpe, input, false)
            } else {
                input.parse::<Option<syn::token::Not>>()?;
                syn::parenthesized!(args in input);
                (&get_directives().need_exclamation, &args, true)
            };
            let all_possible = possible_directives.keys().join(", ");
            let ident_str = ident.to_string();
            match possible_directives.get(&ident_str) {
                None => {
                    return Err(syn::Error::new(
                        ident.span(),
                        format!("expected {all_possible}"),
                    ));
                }
                Some(directive) => directive.parse(to_parse, &mut config, &ident.span())?,
            }
            if parse_completely && !to_parse.is_empty() {
                return Err(syn::Error::new(
                    ident.span(),
                    format!("found unexpected input within the directive {ident_str}"),
                ));
            }
            if input.is_empty() {
                break;
            }
        }
        Ok(config)
    }
}

impl IncludeCppConfig {
    pub fn get_pod_requests(&self) -> impl Iterator<Item = &str> {
        self.pod_requests.iter()
    }

    #[must_use]
    pub fn get_mod_name(&self) -> Ident {
        self.mod_name
            .clone()
            .unwrap_or_else(|| Ident::new("ffi", Span::call_site()))
    }

    /// Whether to avoid generating the standard helpful utility
    /// functions which we normally include in every mod.
    #[must_use]
    pub const fn exclude_utilities(&self) -> bool {
        self.exclude_utilities
    }

    /// Items which the user has explicitly asked us to generate;
    /// we should raise an error if we weren't able to do so.
    pub fn must_generate_list(&self) -> Box<dyn Iterator<Item = &DirectiveSpelling> + '_> {
        if let Allowlist::Specific(items) = &self.allowlist {
            Box::new(first_of_each(
                items
                    .iter()
                    .filter_map(|i| match i {
                        AllowlistEntry::Item(i) => Some(i),
                        super::AllowlistEntry::Namespace(_) => None,
                    })
                    .chain(self.pod_requests.spellings()),
            ))
        } else {
            Box::new(self.pod_requests.spellings())
        }
    }

    /// The allowlist of items to be passed into bindgen, if any.
    pub fn bindgen_allowlist(&self) -> Option<Box<dyn Iterator<Item = String> + '_>> {
        match &self.allowlist {
            Allowlist::All => None,
            Allowlist::Specific(items) => Some(Box::new(
                items
                    .iter()
                    .flat_map(AllowlistEntry::to_bindgen_items)
                    .chain(
                        self.pod_requests
                            .iter()
                            .chain(self.exception_classes())
                            .flat_map(bindgen_spellings),
                    )
                    .chain(self.active_utilities())
                    // A subclass needs the C++ peer class autocxx generates for
                    // it, plus the superclass it derives from. Its other
                    // companions are named so that bindgen reports a C++ item
                    // which already has one of their names, which the
                    // subclass would then meet. The plain subclass name is
                    // deliberately absent: that names a Rust struct, and no
                    // C++ entity is ever emitted under it, so allowlisting it
                    // could only ever match a user's own type by coincidence.
                    // A `sync` subclass's superclass has the plain traits
                    // as well as the `sync` ones.
                    .chain(self.subclasses.iter().flat_map(|sc| {
                        let superclass = sc.superclass.cpp();
                        let sync_traits = sc.sync.then(|| {
                            [
                                format!("{superclass}_sync_methods"),
                                format!("{superclass}_sync_supers"),
                            ]
                        });
                        [
                            format!("{}Cpp", sc.subclass),
                            format!("{}Holder", sc.subclass),
                            format!("{}_remove_ownership", sc.subclass),
                            format!("{superclass}_methods"),
                            format!("{superclass}_supers"),
                            peer_unique_ptr_upcast(sc),
                            superclass.to_string(),
                        ]
                        .into_iter()
                        .chain(sync_traits.into_iter().flatten())
                    })),
            )),
            // `IncludeCppEngine::generate` settles the allowlist before
            // anything reads it.
            Allowlist::Unspecified(_) => {
                unreachable!("the allowlist was read before it was settled")
            }
        }
    }

    fn active_utilities(&self) -> Vec<String> {
        if self.exclude_utilities {
            Vec::new()
        } else {
            vec![self.get_makestring_name()]
        }
    }

    fn is_subclass_or_superclass(&self, cpp_name: &str) -> bool {
        self.subclasses
            .iter()
            .flat_map(|sc| {
                [
                    Cow::Owned(sc.subclass.to_string()),
                    Cow::Borrowed(sc.superclass.canonical()),
                ]
            })
            .any(|item| same_cpp_name(cpp_name, &item))
    }

    /// Whether this type is on the allowlist specified by the user.
    ///
    /// A note on the allowlist handling in general. It's used in two places:
    /// 1) As directives to bindgen
    /// 2) After bindgen has generated code, to filter the APIs which
    ///    we pass to cxx.
    ///
    /// This second pass may seem redundant. But sometimes bindgen generates
    /// unnecessary stuff.
    #[must_use]
    pub fn is_on_allowlist(&self, cpp_name: &str) -> bool {
        self.active_utilities().iter().any(|item| *item == cpp_name)
            || self
                .reached_through_using
                .0
                .iter()
                .any(|item| item == cpp_name)
            || self.is_subclass_or_superclass(cpp_name)
            || self.is_subclass_holder(cpp_name)
            || self.is_subclass_cpp(cpp_name)
            || self.is_rust_fun(cpp_name)
            || self.is_rust_type_name(cpp_name)
            || self.is_concrete_type(cpp_name)
            || self.is_exception_class(cpp_name)
            || match &self.allowlist {
                Allowlist::Unspecified(_) => {
                    unreachable!("the allowlist was read before it was settled")
                }
                Allowlist::All => true,
                Allowlist::Specific(items) => {
                    let cpp_name = canonical_spacing(cpp_name);
                    items.iter().any(|entry| match entry {
                        AllowlistEntry::Item(i) => i.canonical() == cpp_name,
                        AllowlistEntry::Namespace(ns) => cpp_name.starts_with(ns.canonical()),
                    })
                }
            }
    }

    pub fn is_on_blocklist(&self, cpp_name: &str) -> bool {
        self.blocklist.matches_name(cpp_name)
    }

    pub fn is_on_constructor_blocklist(&self, cpp_name: &str) -> bool {
        self.constructor_blocklist.matches_name(cpp_name)
    }

    /// Whether a `block_functions!` directive names this function.
    ///
    /// `cpp_name` is one of the names the function answers to - a method is
    /// asked about under each spelling of the class which declares it - so a
    /// caller asks about every one of them and lets each record its own match.
    pub fn is_on_function_blocklist(&self, cpp_name: &str) -> bool {
        self.function_blocklist
            .matches(|request| function_name_matches_directive(cpp_name, request))
    }

    /// Whether an `instantiable!` directive named this template instantiation,
    /// which is the user promising that C++ can make one.
    pub fn is_instantiable(&self, cpp_name: &str) -> bool {
        self.instantiable.matches_name(cpp_name)
    }

    /// Whether a `smart_pointer!` directive named this class template.
    ///
    /// `cpp_name` is the name autocxx knows the template by, which is the one
    /// bindgen reported: namespaces separated by `::`, and any enclosing class
    /// flattened into the final segment with an `_`, so a `MyPtr` declared
    /// inside `Outer` is `Outer_MyPtr`. A directive may be written either way -
    /// `smart_pointer!("Outer::MyPtr")` is what C++ calls it - and may leave the
    /// namespaces off, as `throws!` may for a function.
    #[must_use]
    pub fn is_smart_pointer_template(&self, cpp_name: &str) -> bool {
        // Deliberately not recorded: `confirm_smart_pointer_directives_obeyed`
        // already reports an unmatched `smart_pointer!`, and it asks a
        // different question - which *instantiations* got a surface - than
        // this, which is also asked about templates autocxx went on to refuse.
        self.smart_pointers
            .iter()
            .any(|entry| name_matches_directive(cpp_name, entry))
    }

    /// What a `callback!` directive says of the function autocxx knows by
    /// `cpp_name`, one of the names it answers to.
    pub fn callback_request(&self, cpp_name: &str) -> CallbackMatch {
        self.callbacks.request(cpp_name)
    }

    /// The `callback!` directives, as written.
    #[must_use]
    pub const fn callback_requests(&self) -> &CallbackList {
        &self.callbacks
    }

    /// What a `returns_borrow_from!` directive promises the reference returned
    /// by this function borrows from.
    ///
    /// `cpp_name` is one of the names the function answers to - a method is
    /// asked about under each spelling of the class which declares it - so a
    /// caller asks about every one of them and lets each record its own match.
    pub fn borrow_source(&self, cpp_name: &str) -> BorrowSourceMatch {
        self.returns_borrow_from.borrow_source(cpp_name)
    }

    /// Whether a `throws!` directive designates this function.
    ///
    /// `cpp_name` is one of the names the function answers to, on the same
    /// terms as [`Self::is_on_function_blocklist`]: a method is asked about
    /// under each spelling of the class which declares it and never under its
    /// class-less name, and a caller asks about every spelling so that each
    /// records its own match. A wildcard request answers for every name
    /// under its scope: `"ns::*"` answers for `ns::f` and `other::ns::C::f`.
    pub fn is_on_throws_list(&self, cpp_name: &str) -> bool {
        self.throws_designation(cpp_name).is_some()
    }

    /// As [`Self::is_on_throws_list`], also saying whether a request names
    /// the function or only wildcards cover it. Every matching request is
    /// recorded as matched either way.
    pub fn throws_designation(&self, cpp_name: &str) -> Option<ThrowsDesignation> {
        let hits = self
            .throws_list
            .matching_indices(|entry| throws_request_matches(cpp_name, entry));
        if hits.is_empty() {
            return None;
        }
        Some(
            hits.into_iter()
                .map(|index| &self.throws_list.0[index].spelling)
                .find(|spelling| !is_throws_wildcard(spelling.cpp()))
                .map_or(ThrowsDesignation::Wildcard, |spelling| {
                    ThrowsDesignation::Named(spelling.written().to_string())
                }),
        )
    }

    /// Whether a `movable!` directive names this class, which is the user
    /// stating that its move constructor and move assignment exist and do not
    /// throw.
    ///
    /// `cpp_name` is the class as C++ spells it, a member class with its
    /// enclosing class: `ns::Outer::Value`. The directive is written the same
    /// way, in full.
    pub fn is_movable(&self, cpp_name: &str) -> bool {
        self.movable.0.matches_name(cpp_name)
    }

    /// The classes and enums `exception!` registers, in the order written,
    /// as C++ spells them. Deliberately not recorded as matched: the engine
    /// settles each against the type it found, which says more than "matched
    /// nothing" can.
    pub fn exception_classes(&self) -> impl Iterator<Item = &str> {
        self.exception_requests()
            .filter_map(|request| match request {
                ExceptionRequest::Named(name) => Some(name.cpp()),
                _ => None,
            })
    }

    /// Everything `exception!` registers, in the order written.
    ///
    /// # Panics
    ///
    /// Panics on a request [`ExceptionRequest::new`] refuses. Parsing the
    /// `exception!` directive refuses those, so a parsed configuration holds
    /// none.
    pub fn exception_requests(&self) -> impl Iterator<Item = ExceptionRequest<'_>> {
        self.exception_classes.0.spellings().map(|request| {
            ExceptionRequest::new(request).expect("exception! refuses what it cannot register")
        })
    }

    /// Whether an `exception!` directive names `cpp_name`, which is asked on
    /// the terms [`Self::is_on_allowlist`] is asked: a nested class under each
    /// of its spellings.
    fn is_exception_class(&self, cpp_name: &str) -> bool {
        let cpp_name = canonical_spacing(cpp_name);
        self.exception_classes().any(|request| request == cpp_name)
    }

    /// The `override_inherited!` requests, as superclass and method name, in
    /// the order written. Deliberately not recorded as matched: the engine
    /// settles each against what C++ name lookup finds in the superclass.
    pub fn override_inherited_requests(
        &self,
    ) -> impl Iterator<Item = (&DirectiveSpelling, &DirectiveSpelling)> {
        self.override_inherited
            .0
            .iter()
            .map(|(superclass, method)| (superclass, method))
    }

    /// The C++ types `iterable!` names, in the order written. Deliberately
    /// not recorded as matched: the engine settles each against the range it
    /// resolved to.
    pub fn iterable_requests(&self) -> impl Iterator<Item = &DirectiveSpelling> {
        self.iterables.0.spellings()
    }

    /// Note the directives which name a C++ type autocxx met, whatever it
    /// goes on to do with the type.
    ///
    /// Called where bindgen's output is parsed, before the name is validated
    /// and before the item is filtered. `block!` and `block_constructors!` are
    /// confirmed against what they matched, and what they match is removed or
    /// never synthesized: a type autocxx then refuses for a reason of its own -
    /// a reserved name, say, which is exactly what `block!` is written for -
    /// or one another directive had already withheld would otherwise reach no
    /// consumer at all and look as though the directive named nothing.
    ///
    /// So for these two the rule is that the directive named a type bindgen
    /// reported. That is weaker than "the directive took effect": a `block!`
    /// naming a type autocxx has no way to block is recorded as matched and
    /// stays silent. It is the misspelling and the missing namespace this is
    /// here to catch, and a name nothing reported is still a name which did
    /// nothing.
    pub fn note_type_named(&self, cpp_name: &str) {
        // Asked for the record they keep; the answers are the consumers'
        // business, not this one's.
        let _ = self.is_on_blocklist(cpp_name);
        let _ = self.is_on_constructor_blocklist(cpp_name);
    }

    /// As [`Self::note_type_named`], plus `instantiable!`, which names an alias
    /// to a template instantiation and so is only ever written for a typedef
    /// or a `concrete!` name.
    pub fn note_alias_named(&self, cpp_name: &str) {
        self.note_type_named(cpp_name);
        let _ = self.is_instantiable(cpp_name);
    }

    /// The `enum_style!` a given C++ type was given, if any.
    #[must_use]
    pub fn enum_style(&self, cpp_name: &str) -> Option<EnumStyle> {
        self.enum_styles.get(cpp_name)
    }

    /// Every `enum_style!` request, so that the engine can pass them on to
    /// `bindgen`.
    pub fn enum_styles(&self) -> impl Iterator<Item = (&str, EnumStyle)> {
        self.enum_styles.iter()
    }

    /// Every name bindgen might know each `enum_style!` request by, with its
    /// style: a nested enum is `ns::Outer_Status` to bindgen.
    pub fn enum_styles_for_bindgen(&self) -> impl Iterator<Item = (String, EnumStyle)> + '_ {
        self.enum_styles.iter().flat_map(|(name, style)| {
            bindgen_spellings(name).map(move |spelling| (spelling, style))
        })
    }

    /// Each `enum_style!` request with every name bindgen might know it by.
    pub fn enum_style_spellings(&self) -> impl Iterator<Item = (&DirectiveSpelling, Vec<String>)> {
        self.enum_styles
            .spellings()
            .map(|(name, _)| (name, bindgen_spellings(name.cpp()).collect()))
    }

    /// Every `derive!` request, as (C++ type name, traits).
    pub fn derives(&self) -> impl Iterator<Item = (&DirectiveSpelling, &[syn::Path])> {
        self.derives.iter()
    }

    /// Whether any `derive!` was written at all.
    #[must_use]
    pub fn has_derives(&self) -> bool {
        !self.derives.is_empty()
    }

    /// Every `block!` request, for a caller which acts on all of them rather
    /// than asking about a name. Deliberately not recorded as a match: see
    /// [`DirectiveList::iter`].
    pub fn get_blocklist(&self) -> impl Iterator<Item = &str> {
        self.blocklist.iter()
    }

    /// Every `opaque!` request, to hand on to `bindgen`. Not recorded as a
    /// match for the same reason as [`Self::get_blocklist`], and see
    /// [`Self::unmatched_directives`] for why `opaque!` is unconfirmed.
    pub fn get_opaquelist(&self) -> impl Iterator<Item = &str> {
        self.opaquelist.iter()
    }

    fn is_concrete_type(&self, cpp_name: &str) -> bool {
        self.concretes.values().any(|val| *val == cpp_name)
    }

    /// Get a hash of the contents of this `include_cpp!` block *as it stands*.
    ///
    /// Only an archive key while the block is still as the user wrote it - see
    /// [`ConfigHash`].
    #[must_use]
    pub fn get_hash(&self) -> ConfigHash {
        ConfigHash(stable_hash(self))
    }

    /// In case there are multiple sets of ffi mods in a single binary,
    /// endeavor to return a name which can be used to make symbols
    /// unique.
    #[must_use]
    pub fn uniquify_name_per_mod(&self, name: &str) -> String {
        format!("{}_{:#x}", name, self.get_hash().0)
    }

    #[must_use]
    pub fn get_makestring_name(&self) -> String {
        self.uniquify_name_per_mod("autocxx_make_string")
    }

    #[must_use]
    pub fn is_rust_type(&self, id: &Ident) -> bool {
        let id_string = id.to_string();
        self.is_rust_type_name(&id_string) || self.is_subclass_holder(&id_string)
    }

    fn is_rust_type_name(&self, possible_ty: &str) -> bool {
        self.rust_types
            .iter()
            .any(|rt| rt.get_final_ident() == possible_ty)
    }

    fn is_rust_fun(&self, possible_fun: &str) -> bool {
        self.extern_rust_funs
            .iter()
            .map(|fun| &fun.sig.ident)
            .any(|id| id == possible_fun)
    }

    /// Each class a `subclass!` directive names, once, as autocxx matches it.
    pub fn superclasses(&self) -> impl Iterator<Item = &str> {
        let mut uniquified = HashSet::new();
        uniquified.extend(self.subclasses.iter().map(|sc| sc.superclass.cpp()));
        uniquified.into_iter()
    }

    /// Whether a `subclass!` directive or `#[subclass]` attribute marks the
    /// subclass `id` as `sync`.
    #[must_use]
    pub fn is_sync_subclass(&self, id: &str) -> bool {
        self.subclasses
            .iter()
            .any(|sc| sc.sync && sc.subclass == id)
    }

    #[must_use]
    pub fn is_subclass_holder(&self, id: &str) -> bool {
        self.subclasses
            .iter()
            .any(|sc| format!("{}Holder", sc.subclass) == id)
    }

    fn is_subclass_cpp(&self, id: &str) -> bool {
        self.subclasses
            .iter()
            .any(|sc| format!("{}Cpp", sc.subclass) == id)
    }

    /// Return the filename to which generated .rs should be written.
    pub fn get_rs_filename(&self) -> String {
        format!(
            "autocxx-{}-gen.rs",
            self.mod_name
                .as_ref()
                .map_or_else(|| "ffi-default".into(), std::string::ToString::to_string)
        )
    }

    /// Each name-matching directive this confirms, with the requests made of
    /// it.
    ///
    /// The destructure below has no `..`. A field added to
    /// [`IncludeCppConfig`] is therefore `error[E0027]` here until somebody
    /// writes down what confirmation the directive behind it needs - which is
    /// the whole mechanism. Nothing else forces a directive invented tomorrow
    /// to be confirmed, and six of them reached this codebase unconfirmed,
    /// among them `throws!`, whose silence costs a `std::terminate` rather
    /// than a missing binding.
    const fn name_matching_directives(&self) -> [(&'static str, &DirectiveList); 7] {
        let Self {
            // Confirmed here, each against the query the conversion itself
            // asked. Three of these remove what they match, so this is the only
            // place the evidence still exists.
            throws_list,
            blocklist,
            constructor_blocklist,
            function_blocklist,
            instantiable,
            returns_borrow_from,
            movable,

            // Confirmed elsewhere, and left alone here so that one directive
            // cannot draw two different complaints:
            // `confirm_all_generate_directives_still_obeyed` settles
            // `generate!`/`generate_pod!`/`pod!` against what survived
            // analysis, which says more than "matched nothing" can;
            // `confirm_smart_pointer_directives_obeyed` settles
            // `smart_pointer!` against the instantiations which got a surface.
            allowlist: _,
            pod_requests: _,
            smart_pointers: _,
            // `exception!`, settled by the engine against the class each
            // request found, refusing one which found none.
            exception_classes: _,
            // `iterable!`, settled by the engine against the range each
            // request resolved to.
            iterables: _,
            // `derive!`, settled by `derives::resolve_derive_directives`.
            derives: _,
            // `callback!`, settled by the engine against the bindings the
            // directive changed, which says more than "matched nothing" can.
            callbacks: _,
            // `override_inherited!`, settled by the engine against what C++
            // name lookup finds in the superclass.
            override_inherited: _,

            // `enum_style!`, settled by the engine against the enums bindgen
            // wrote out.
            enum_styles: _,

            // Matched inside `bindgen`: `opaque!` becomes
            // `Builder::opaque_type`. bindgen records which of its regexes
            // matched, for every set, but reports the unused ones only for its
            // four allowlist sets and only into its log - so confirming this
            // needs bindgen to hand the fact back. Unconfirmed until it does.
            opaquelist: _,

            // Directives which create something unconditionally rather than
            // match a name, so there is nothing for them to fail to match; a
            // definition which is wrong is the C++ compiler's to reject.
            concretes: _,
            externs: _,
            subclasses: _,
            rust_types: _,
            extern_rust_funs: _,

            // Not name-matching at all: settings, flags and the header list.
            inclusions: _,
            unsafe_policy: _,
            parse_only: _,
            exclude_impls: _,
            prettify: _,
            exclude_utilities: _,
            mod_name: _,

            // Learned from the header, not written by the user.
            reached_through_using: _,
        } = self;
        [
            ("throws", throws_list),
            ("block", blocklist),
            ("block_constructors", constructor_blocklist),
            (BLOCK_FUNCTIONS, function_blocklist),
            ("instantiable", instantiable),
            (RETURNS_BORROW_FROM, returns_borrow_from.functions()),
            (MOVABLE, &movable.0),
        ]
    }

    /// Every request made by a name-matching directive which, by the end of a
    /// conversion, matched nothing.
    ///
    /// A `Vec` rather than an iterator so that the borrow of the `Cell`s ends
    /// here: the caller reports what is already decided, not a view which
    /// could still change under it.
    #[must_use]
    pub fn unmatched_directives(&self) -> Vec<UnmatchedDirective> {
        self.name_matching_directives()
            .into_iter()
            .flat_map(|(directive, list)| {
                list.unmatched().map(move |request| UnmatchedDirective {
                    directive,
                    request: request.to_string(),
                })
            })
            .collect()
    }

    /// Put on the allowlist the declarations, by C++ name, which `generate!`
    /// directives reach through namespace-scope using-declarations, replacing
    /// those of an earlier conversion. Each is generated without being
    /// required to be: the directive naming it is.
    pub fn set_reached_through_using(&mut self, cpp_names: Vec<String>) {
        self.reached_through_using.0 = cpp_names;
    }

    /// Forget which requests matched.
    ///
    /// Called as a conversion begins, because `IncludeCppEngine::generate` may
    /// be called again after one has failed part way through: what an
    /// abandoned attempt matched is not evidence about this one, whose headers
    /// or clang arguments may differ.
    pub fn clear_directive_matches(&self) {
        for (_, list) in self.name_matching_directives() {
            list.clear_matches();
        }
    }

    pub fn confirm_complete(&mut self) {
        if matches!(self.allowlist, Allowlist::Unspecified(_)) {
            self.allowlist = Allowlist::Specific(Vec::new());
        }
    }

    /// Used in reduction to substitute all included headers with a single
    /// preprocessed replacement.
    pub fn replace_included_headers(&mut self, replacement: &str) {
        self.inclusions.clear();
        self.inclusions.push(replacement.to_string());
    }
}

#[cfg(feature = "reproduction_case")]
impl ToTokens for IncludeCppConfig {
    fn to_tokens(&self, tokens: &mut proc_macro2::TokenStream) {
        let directives = get_directives();
        let hexathorpe = syn::token::Pound(Span::call_site());
        for (id, directive) in &directives.need_hexathorpe {
            let id = format_ident!("{}", id);
            for output in directive.output(self) {
                tokens.extend(quote! {
                    #hexathorpe #id #output
                });
            }
        }
        for (id, directive) in &directives.need_exclamation {
            let id = format_ident!("{}", id);
            for output in directive.output(self) {
                tokens.extend(quote! {
                    #id ! (#output)
                });
            }
        }
    }
}

#[cfg(test)]
mod parse_tests {
    use crate::config::{BorrowSourceMatch, CallbackMatch, ThrowsDesignation, UnsafePolicy};
    use crate::cpp_names::DirectiveSpelling;
    use crate::{
        BorrowSource, CallbackRequest, CallbackScope, ConfigHash, EnumStyle, ExceptionRequest,
        IncludeCppConfig,
    };
    use syn::parse_quote;

    /// A request repeated is paired with its own payload, not with that of
    /// the request at its position among the names taken once.
    #[test]
    fn test_repeated_requests_keep_their_payloads() {
        let config: IncludeCppConfig = parse_quote! {
            generate_all!()
            callback!("f", scope = call)
            callback!("f", scope = call)
            callback!("g", scope = once)
            callback!("g", scope = once)
            returns_borrow_from!("A::f", "self")
            returns_borrow_from!("A::f", "self")
            returns_borrow_from!("A::g", "#0")
            returns_borrow_from!("A::g", "#0")
        };
        assert!(matches!(
            config.callback_request("g"),
            CallbackMatch::One(indices, _) if indices == [2, 3]
        ));
        assert_eq!(
            config.borrow_source("A::g"),
            BorrowSourceMatch::One(BorrowSource::Position(0))
        );
    }

    /// A name listed twice is handed on once, and both requests are
    /// confirmed by what matches it.
    #[test]
    fn test_name_listed_twice_is_requested_once() {
        let config: IncludeCppConfig = parse_quote! {
            generate!("ns::A")
            generate!("ns::A")
            generate_pod!("ns::P")
            pod!("ns::P")
            block!("ns::B")
            block!("ns::B")
            iterable!("ns::R")
            iterable!("ns::R")
        };
        let must: Vec<&str> = config
            .must_generate_list()
            .map(DirectiveSpelling::cpp)
            .collect();
        assert_eq!(must, ["ns::A", "ns::P"]);
        assert_eq!(config.get_blocklist().collect::<Vec<_>>(), ["ns::B"]);
        assert_eq!(config.iterable_requests().count(), 1);
        assert!(config.is_on_blocklist("ns::B"));
        let unmatched: Vec<String> = config
            .unmatched_directives()
            .into_iter()
            .map(|u| format!("{}!({})", u.directive, u.request))
            .collect();
        assert!(
            !unmatched.iter().any(|u| u.starts_with("block!")),
            "{unmatched:?}"
        );
    }

    #[test]
    fn test_enum_style() {
        let config: IncludeCppConfig = parse_quote! {
            enum_style!(BitfieldEnum, "Flags", "MoreFlags")
            enum_style!(RustifiedNonExhaustiveEnum, "ns::Error")
            generate_pod!("Flags")
        };
        assert_eq!(config.enum_style("Flags"), Some(EnumStyle::BitfieldEnum));
        assert_eq!(
            config.enum_style("MoreFlags"),
            Some(EnumStyle::BitfieldEnum)
        );
        assert_eq!(
            config.enum_style("ns::Error"),
            Some(EnumStyle::RustifiedNonExhaustiveEnum)
        );
        assert_eq!(config.enum_style("Unmentioned"), None);
    }

    /// The reproduction case has to re-parse to the same configuration, so
    /// the style has to come out before the names, as `enum_style!` reads it.
    #[cfg(feature = "reproduction_case")]
    #[test]
    fn test_enum_style_reproduction_case_round_trips() {
        let config: IncludeCppConfig = parse_quote! {
            enum_style!(BitfieldEnum, "Flags", "MoreFlags")
            enum_style!(NewtypeEnum, "Other")
            generate_pod!("Flags")
        };
        let reparsed: IncludeCppConfig =
            syn::parse2(quote::ToTokens::to_token_stream(&config)).unwrap();
        assert_eq!(reparsed.enum_style("Flags"), Some(EnumStyle::BitfieldEnum));
        assert_eq!(
            reparsed.enum_style("MoreFlags"),
            Some(EnumStyle::BitfieldEnum)
        );
        assert_eq!(reparsed.enum_style("Other"), Some(EnumStyle::NewtypeEnum));
    }

    /// A discovered item is recorded by the path from which the block's own
    /// mod can reach it, which for a block inside a mod starts with `super`.
    /// A reproduction case has to read that back.
    #[cfg(feature = "reproduction_case")]
    #[test]
    fn test_paths_out_of_a_mod_round_trip() {
        let config: IncludeCppConfig = parse_quote! {
            generate_all!()
            extern_rust_function!(super::super::called_from_cpp, fn called_from_cpp())
            extern_rust_type!(super::UsedFromCpp)
        };
        let reparsed: IncludeCppConfig =
            syn::parse2(quote::ToTokens::to_token_stream(&config)).unwrap();
        assert_eq!(reparsed.extern_rust_funs.len(), 1);
        assert_eq!(
            quote::ToTokens::to_token_stream(&reparsed.extern_rust_funs[0].path).to_string(),
            "super :: super :: called_from_cpp"
        );
        assert_eq!(
            quote::ToTokens::to_token_stream(&reparsed.rust_types[0]).to_string(),
            "super :: UsedFromCpp"
        );
    }

    #[test]
    fn test_subclass_sync_argument() {
        let config: IncludeCppConfig = parse_quote! {
            subclass!("Listener", Plain)
            subclass!("Listener", Shared, sync)
        };
        assert!(!config.subclasses[0].sync);
        assert!(config.subclasses[1].sync);
        assert!(!config.is_sync_subclass("Plain"));
        assert!(config.is_sync_subclass("Shared"));
        assert!(!config.is_sync_subclass("Unmentioned"));
        let plain: IncludeCppConfig = parse_quote! {
            subclass!("Listener", Plain)
            subclass!("Listener", Shared)
        };
        assert_ne!(config.get_hash(), plain.get_hash());
    }

    #[test]
    fn test_subclass_unknown_third_argument_rejected() {
        let err = syn::parse2::<IncludeCppConfig>(quote::quote! {
            subclass!("Listener", Shared, send)
        })
        .expect_err("a third argument other than sync was accepted")
        .to_string();
        assert!(err.contains("can only be sync"), "unhelpful error: {err}");
    }

    #[cfg(feature = "reproduction_case")]
    #[test]
    fn test_subclass_sync_reproduction_case_round_trips() {
        let config: IncludeCppConfig = parse_quote! {
            generate_all!()
            subclass!("Listener", Plain)
            subclass!("Listener", Shared, sync)
        };
        let reparsed: IncludeCppConfig =
            syn::parse2(quote::ToTokens::to_token_stream(&config)).expect("reparse");
        assert!(!reparsed.is_sync_subclass("Plain"));
        assert!(reparsed.is_sync_subclass("Shared"));
    }

    /// Only `super` leads a path, and only at the front of one.
    #[test]
    fn test_no_other_keyword_is_a_path_segment() {
        for directive in [
            quote::quote! { extern_rust_type!(fn::T) },
            quote::quote! { extern_rust_type!(T::fn) },
            quote::quote! { extern_rust_type!(T::super::U) },
        ] {
            syn::parse2::<IncludeCppConfig>(directive.clone())
                .expect_err(&format!("accepted {directive}"));
        }
    }

    fn enum_style_parse_error(directive: proc_macro2::TokenStream) -> String {
        syn::parse2::<IncludeCppConfig>(directive)
            .expect_err("expected the enum_style! directive to be rejected")
            .to_string()
    }

    #[test]
    fn test_enum_style_unknown_style_rejected() {
        let err = enum_style_parse_error(quote::quote! {
            enum_style!(ConstifiedEnum, "Flags")
        });
        assert!(
            err.contains("unknown enum style `ConstifiedEnum`") && err.contains("BitfieldEnum"),
            "unhelpful error: {err}"
        );
    }

    #[test]
    fn test_enum_style_conflicting_styles_rejected() {
        let err = enum_style_parse_error(quote::quote! {
            enum_style!(BitfieldEnum, "Flags")
            enum_style!(NewtypeEnum, "Flags")
        });
        assert!(
            err.contains("Flags") && err.contains("BitfieldEnum") && err.contains("NewtypeEnum"),
            "unhelpful error: {err}"
        );
    }

    /// A pattern would reach bindgen but not autocxx's own bookkeeping, so it
    /// is refused rather than silently half-honoured.
    #[test]
    fn test_enum_style_regex_rejected() {
        let err = enum_style_parse_error(quote::quote! {
            enum_style!(BitfieldEnum, ".*Flags")
        });
        assert!(
            err.contains("not a plain enum name"),
            "unhelpful error: {err}"
        );
    }

    fn vec_of(names: &[&str]) -> Vec<String> {
        names.iter().map(std::string::ToString::to_string).collect()
    }

    /// Each `derive!` request with its traits written back out as strings,
    /// since `syn::Path` is awkward to write in an expected value.
    fn rendered_derives(config: &IncludeCppConfig) -> Vec<(String, Vec<String>)> {
        config
            .derives()
            .map(|(name, traits)| {
                (
                    name.to_string(),
                    traits
                        .iter()
                        .map(|path| {
                            quote::ToTokens::to_token_stream(path)
                                .to_string()
                                .replace(' ', "")
                        })
                        .collect(),
                )
            })
            .collect()
    }

    #[test]
    fn test_derive() {
        let config: IncludeCppConfig = parse_quote! {
            derive!("Point", "Debug", "PartialEq")
            derive!("Point", "Clone")
            derive!("ns::Thing", "num_enum::TryFromPrimitive")
            generate_pod!("Point")
        };
        let derives = rendered_derives(&config);
        assert_eq!(
            derives,
            vec![
                (
                    "Point".to_string(),
                    vec_of(&["Debug", "PartialEq", "Clone"])
                ),
                (
                    "ns::Thing".to_string(),
                    vec_of(&["num_enum::TryFromPrimitive"])
                ),
            ]
        );
    }

    #[cfg(feature = "reproduction_case")]
    #[test]
    fn test_derive_reproduction_case_round_trips() {
        let config: IncludeCppConfig = parse_quote! {
            derive!("Point", "Debug", "PartialEq")
            derive!("Other", "Clone")
            generate_pod!("Point")
        };
        let reparsed: IncludeCppConfig =
            syn::parse2(quote::ToTokens::to_token_stream(&config)).unwrap();
        let derives = rendered_derives(&reparsed);
        assert_eq!(
            derives,
            vec![
                ("Point".to_string(), vec_of(&["Debug", "PartialEq"])),
                ("Other".to_string(), vec_of(&["Clone"])),
            ]
        );
    }

    fn derive_parse_error(directive: proc_macro2::TokenStream) -> String {
        syn::parse2::<IncludeCppConfig>(directive)
            .expect_err("expected the derive! directive to be rejected")
            .to_string()
    }

    /// Deriving the same trait twice would be two `#[derive]`s of it, which
    /// is a conflicting implementation rather than a no-op.
    #[test]
    fn test_derive_duplicate_trait_rejected() {
        let err = derive_parse_error(quote::quote! {
            derive!("Point", "Debug")
            derive!("Point", "Debug")
        });
        assert!(
            err.contains("Point") && err.contains("already"),
            "unhelpful error: {err}"
        );
    }

    /// A pattern would reach nothing: autocxx matches the name literally
    /// against the types it generated.
    #[test]
    fn test_derive_regex_rejected() {
        let err = derive_parse_error(quote::quote! {
            derive!(".*Point", "Debug")
        });
        assert!(
            err.contains("not a plain type name"),
            "unhelpful error: {err}"
        );
    }

    /// The trait has to be something Rust could name inside `#[derive(..)]`.
    #[test]
    fn test_derive_non_trait_rejected() {
        let err = derive_parse_error(quote::quote! {
            derive!("Point", "not a trait")
        });
        assert!(
            err.contains("is not the name of a trait"),
            "unhelpful error: {err}"
        );
    }

    /// The bindgen allowlist for a subclass carries the C++ peer class autocxx
    /// generates and the superclass being derived from, and nothing else. The
    /// plain subclass name used to be in there too, but it names a Rust
    /// struct which has no C++ counterpart, so it matched nothing.
    #[test]
    fn test_subclass_bindgen_allowlist() {
        let config: IncludeCppConfig = parse_quote! {
            generate!("Bar")
            subclass!("Observer", MyObserver)
        };
        let allowlist: Vec<String> = config.bindgen_allowlist().unwrap().collect();
        let has = |name: &str| allowlist.iter().any(|entry| entry == name);
        assert!(has("MyObserverCpp"));
        assert!(has("Observer"));
        assert!(!has("MyObserver"));
    }

    /// `block_functions!` names a function the way `throws!` does: by the
    /// class which declares it, with the namespaces in front of that optional.
    /// The latitude runs one way only - a directive may be shorter than the
    /// name autocxx knows the function by, never longer.
    #[test]
    fn test_block_functions_matching() {
        let config: IncludeCppConfig = parse_quote! {
            generate_all!()
            block_functions!("ns::Thing::method")
            block_functions!("free_fn")
        };
        assert!(config.is_on_function_blocklist("ns::Thing::method"));
        assert!(!config.is_on_function_blocklist("Thing::method"));
        assert!(!config.is_on_function_blocklist("ns::Other::method"));
        assert!(!config.is_on_function_blocklist("ns::Thing::method2"));
        assert!(config.is_on_function_blocklist("free_fn"));
        assert!(config.is_on_function_blocklist("ns::deep::free_fn"));
        assert!(!config.is_on_function_blocklist("ns::other_free_fn"));
        assert!(config.unmatched_directives().is_empty());
    }

    /// A `block_functions!` nothing answered to is reported, like every other
    /// directive which matches by name.
    #[test]
    fn test_unmatched_block_functions_reported() {
        let config: IncludeCppConfig = parse_quote! {
            generate_all!()
            block_functions!("Thing::mispelt")
        };
        assert!(!config.is_on_function_blocklist("Thing::method"));
        let unmatched = config.unmatched_directives();
        assert_eq!(unmatched.len(), 1);
        assert_eq!(unmatched[0].directive, "block_functions");
        assert_eq!(unmatched[0].request, "Thing::mispelt");
    }

    /// `returns_borrow_from!` names a function the way `block_functions!`
    /// does, and carries the parameter alongside the name.
    #[test]
    fn test_returns_borrow_from_matching() {
        let config: IncludeCppConfig = parse_quote! {
            generate_all!()
            returns_borrow_from!("ns::Thing::set", "self")
            returns_borrow_from!("ns::Thing::find", "key")
            returns_borrow_from!("free_fn", "#1")
        };
        assert_eq!(
            config.borrow_source("ns::Thing::set"),
            BorrowSourceMatch::One(BorrowSource::Receiver)
        );
        assert_eq!(
            config.borrow_source("ns::Thing::find"),
            BorrowSourceMatch::One(BorrowSource::Named("key".into()))
        );
        assert_eq!(
            config.borrow_source("ns::deep::free_fn"),
            BorrowSourceMatch::One(BorrowSource::Position(1))
        );
        assert_eq!(
            config.borrow_source("ns::Thing::other"),
            BorrowSourceMatch::None
        );
        assert_eq!(config.borrow_source("Thing::set"), BorrowSourceMatch::None);
        assert!(config.unmatched_directives().is_empty());
    }

    /// Two directives reaching the same function under different spellings
    /// cannot both be honoured, and picking one would be picking a lifetime at
    /// random. The caller is told instead.
    #[test]
    fn test_conflicting_returns_borrow_from_reported() {
        let config: IncludeCppConfig = parse_quote! {
            generate_all!()
            returns_borrow_from!("ns::Thing::set", "self")
            returns_borrow_from!("set", "key")
        };
        assert_eq!(
            config.borrow_source("ns::Thing::set"),
            BorrowSourceMatch::Conflict(BorrowSource::Receiver, BorrowSource::Named("key".into()))
        );
    }

    /// A `returns_borrow_from!` nothing answered to is reported, like every
    /// other directive which matches by name.
    #[test]
    fn test_unmatched_returns_borrow_from_reported() {
        let config: IncludeCppConfig = parse_quote! {
            generate_all!()
            returns_borrow_from!("Thing::mispelt", "self")
        };
        assert_eq!(config.borrow_source("Thing::set"), BorrowSourceMatch::None);
        let unmatched = config.unmatched_directives();
        assert_eq!(unmatched.len(), 1);
        assert_eq!(unmatched[0].directive, "returns_borrow_from");
        assert_eq!(unmatched[0].request, "Thing::mispelt");
    }

    fn returns_borrow_from_parse_error(directive: proc_macro2::TokenStream) -> String {
        syn::parse2::<IncludeCppConfig>(directive)
            .expect_err("expected the returns_borrow_from! directive to be rejected")
            .to_string()
    }

    /// The parameter has to be something a C++ declaration could name, or a
    /// position; anything else is a mistake worth catching where the user
    /// wrote it.
    #[test]
    fn test_returns_borrow_from_unreadable_parameter_rejected() {
        let err = returns_borrow_from_parse_error(quote::quote! {
            returns_borrow_from!("Thing::set", "const K&")
        });
        assert!(err.contains("is not a parameter"), "unhelpful error: {err}");
        let err = returns_borrow_from_parse_error(quote::quote! {
            returns_borrow_from!("Thing::set", "#last")
        });
        assert!(
            err.contains("is not a parameter position"),
            "unhelpful error: {err}"
        );
    }

    /// Naming one function twice with two different parameters is a
    /// contradiction, and honouring whichever came last would be honouring a
    /// promise the user also contradicted.
    #[test]
    fn test_contradicting_returns_borrow_from_rejected() {
        let err = returns_borrow_from_parse_error(quote::quote! {
            returns_borrow_from!("Thing::set", "self")
            returns_borrow_from!("Thing::set", "key")
        });
        assert!(
            err.contains("Thing::set") && err.contains("already"),
            "unhelpful error: {err}"
        );
    }

    /// The same directive written twice is a repetition, not a contradiction.
    #[test]
    fn test_repeated_returns_borrow_from_accepted() {
        let config: IncludeCppConfig = parse_quote! {
            generate_all!()
            returns_borrow_from!("Thing::set", "self")
            returns_borrow_from!("Thing::set", "self")
        };
        assert_eq!(
            config.borrow_source("Thing::set"),
            BorrowSourceMatch::One(BorrowSource::Receiver)
        );
        assert!(config.unmatched_directives().is_empty());
    }

    /// The reproduction case has to re-parse to the same promises, so each
    /// parameter has to come back out in the spelling the directive reads.
    #[cfg(feature = "reproduction_case")]
    #[test]
    fn test_returns_borrow_from_reproduction_case_round_trips() {
        let config: IncludeCppConfig = parse_quote! {
            generate_all!()
            returns_borrow_from!("Thing::set", "self")
            returns_borrow_from!("Thing::find", "key")
            returns_borrow_from!("free_fn", "#2")
        };
        let reparsed: IncludeCppConfig =
            syn::parse2(quote::ToTokens::to_token_stream(&config)).unwrap();
        assert_eq!(
            reparsed.borrow_source("Thing::set"),
            BorrowSourceMatch::One(BorrowSource::Receiver)
        );
        assert_eq!(
            reparsed.borrow_source("Thing::find"),
            BorrowSourceMatch::One(BorrowSource::Named("key".into()))
        );
        assert_eq!(
            reparsed.borrow_source("free_fn"),
            BorrowSourceMatch::One(BorrowSource::Position(2))
        );
    }

    #[test]
    fn test_safety_unsafe() {
        let us: UnsafePolicy = parse_quote! {
            unsafe
        };
        assert_eq!(us, UnsafePolicy::AllFunctionsSafe);
    }

    #[test]
    fn test_safety_unsafe_ffi() {
        let us: UnsafePolicy = parse_quote! {
            unsafe_ffi
        };
        assert_eq!(us, UnsafePolicy::AllFunctionsSafe);
    }

    #[test]
    fn test_safety_safe() {
        let us: UnsafePolicy = parse_quote! {};
        assert_eq!(us, UnsafePolicy::AllFunctionsUnsafe);
    }

    /// The archive key crosses a process boundary - `autocxx-gen` writes it and
    /// a separately compiled proc macro looks it up - and hash-derived
    /// identifiers cross into generated Rust and C++, where a build system
    /// caching on file contents notices every change. Neither can afford a hash
    /// which moves on its own, so the values are pinned here.
    ///
    /// Two configs, because the hash is only as fixed as the least fixed thing
    /// fed to it: the plain one covers the strings and the `Allowlist`
    /// discriminant every block has, and the second reaches the `syn` types -
    /// `Ident`, `TypePath`, `Signature` - whose `Hash` impls are the part
    /// `stable_hash` cannot promise anything about.
    ///
    /// Nothing about a failure here is safe to settle by updating the literal
    /// without knowing why it moved. If this crate deliberately changed what
    /// goes into the hash, then archives already on disk are unreadable to
    /// macros built from this code and the hash-derived symbols in generated
    /// output have moved with them, so both have to be regenerated together and
    /// it needs a release note. If instead a compiler or dependency upgrade
    /// moved it, then `stable_hash`'s promise has a hole in it - the
    /// `#[derive(Hash)]` input stream, most likely - and the fix belongs there.
    ///
    /// Two configs are two values, not a proof: a change reaching only fields
    /// neither of them exercises moves neither literal.
    #[test]
    fn test_config_hash_is_pinned() {
        let hexathorpe = syn::token::Pound(proc_macro2::Span::call_site());
        let plain: IncludeCppConfig = parse_quote! {
            #hexathorpe include "a.h"
            generate!("Foo")
        };
        assert_eq!(plain.get_hash(), ConfigHash(0xdeb8_238f_4441_6b7b));

        let with_syn_types: IncludeCppConfig = parse_quote! {
            #hexathorpe include "a.h"
            name!(ffi2)
            generate_pod!("Foo")
            subclass!("Base", MySub)
            concrete!("Templated<int>", TemplatedInt)
            extern_cpp_opaque_type!("Opaque", crate::Opaque)
            extern_rust_type!(MyType)
            extern_rust_function!(some_mod::called_from_cpp, fn called_from_cpp(a: u32) -> bool)
            derive!("Foo", "Clone")
            enum_style!(BitfieldEnum, "Flags")
        };
        assert_eq!(with_syn_types.get_hash(), ConfigHash(0x2aa9_13dc_b229_5b51));
        // The point of the second config is the `syn` types, so it is worth
        // knowing they are in there rather than silently dropped.
        assert!(!with_syn_types.extern_rust_funs.is_empty());
        assert_ne!(with_syn_types.rust_types, []);
        assert!(with_syn_types.mod_name.is_some());

        // And a third for the name-matching directive lists the two above
        // leave empty. They are `DirectiveList`s with a hand-written
        // `Hash`, so a change to that impl - or to the fields it walks - moves
        // this literal and nothing else in the crate would have noticed.
        let directive_lists: IncludeCppConfig = parse_quote! {
            #hexathorpe include "a.h"
            generate_all!()
            throws!("Foo::bar")
            block!("Blocked")
            block_constructors!("Foo")
            block_functions!("Foo::baz")
            instantiable!("Conc")
            smart_pointer!("MyPtr")
            opaque!("Blob")
            returns_borrow_from!("Foo::set", "self")
        };
        assert_eq!(
            directive_lists.get_hash(),
            ConfigHash(0x390e_de57_956b_7071)
        );
    }

    /// `movable!` moves the hash where it is written and nowhere else: the
    /// literals above are those of blocks from before it existed.
    #[test]
    fn test_config_hash_moves_only_with_movable() {
        let hexathorpe = syn::token::Pound(proc_macro2::Span::call_site());
        let with: IncludeCppConfig = parse_quote! {
            #hexathorpe include "a.h"
            generate!("Foo")
            movable!("ns::V")
        };
        assert_ne!(with.get_hash(), ConfigHash(0xdeb8_238f_4441_6b7b));
        let other: IncludeCppConfig = parse_quote! {
            #hexathorpe include "a.h"
            generate!("Foo")
            movable!("ns::W")
        };
        assert_ne!(with.get_hash(), other.get_hash());
    }

    /// `exception!` moves the hash where it is written and nowhere else, like
    /// `movable!`.
    #[test]
    fn test_config_hash_moves_only_with_exception() {
        let hexathorpe = syn::token::Pound(proc_macro2::Span::call_site());
        let with: IncludeCppConfig = parse_quote! {
            #hexathorpe include "a.h"
            generate!("Foo")
            exception!("ns::Error")
        };
        assert_ne!(with.get_hash(), ConfigHash(0xdeb8_238f_4441_6b7b));
        let other: IncludeCppConfig = parse_quote! {
            #hexathorpe include "a.h"
            generate!("Foo")
            exception!("ns::Other")
        };
        assert_ne!(with.get_hash(), other.get_hash());
    }

    /// `exception!` asks for its class to be generated, under every spelling
    /// bindgen may know a nested class by, without itself being an allowlist
    /// entry: it coexists with `generate_all!`.
    #[test]
    fn test_exception_requests_generation() {
        let config: IncludeCppConfig = parse_quote! {
            generate!("parse")
            exception!("ns::Outer::Error")
            exception!("Plain")
        };
        assert_eq!(
            config.exception_classes().collect::<Vec<_>>(),
            ["ns::Outer::Error", "Plain"]
        );
        let allowlist: Vec<String> = config.bindgen_allowlist().unwrap().collect();
        for spelling in [
            "ns::Outer::Error",
            "ns::Outer_Error",
            "ns_Outer_Error",
            "Plain",
        ] {
            assert!(
                allowlist.iter().any(|entry| entry == spelling),
                "{spelling}"
            );
        }
        assert!(config.is_on_allowlist("ns::Outer::Error"));
        assert!(config.is_on_allowlist("Plain"));
        assert!(!config.is_on_allowlist("Error"));
        assert!(config
            .must_generate_list()
            .all(|item| item.cpp() == "parse"));
        assert!(config.unmatched_directives().is_empty());

        let all: IncludeCppConfig = parse_quote! {
            generate_all!()
            exception!("Plain")
        };
        assert!(all.bindgen_allowlist().is_none());
        assert_eq!(all.exception_classes().collect::<Vec<_>>(), ["Plain"]);

        let alone: IncludeCppConfig = parse_quote! {
            exception!("Plain")
        };
        let mut alone = alone;
        alone.confirm_complete();
        assert!(alone.is_on_allowlist("Plain"));
    }

    /// `exception!` names one class: an empty name or a wildcard is refused.
    #[test]
    fn test_exception_refuses_what_is_not_a_class_name() {
        for request in ["", "*", "ns::*"] {
            let err = syn::parse2::<IncludeCppConfig>(quote::quote! {
                exception!(#request)
            })
            .err()
            .unwrap();
            assert!(err.to_string().contains("does not name a class"), "{err}");
        }
    }

    /// Strings and scalars `exception!` registers are known without the
    /// headers: none is an allowlist entry or a class for the engine to find,
    /// and each is kept, in order, among the requests.
    #[test]
    fn test_exception_values_are_not_classes() {
        let config: IncludeCppConfig = parse_quote! {
            generate!("parse")
            exception!("std::string")
            exception!("Plain")
            exception!("const char*")
            exception!("int")
            exception!("int32_t")
        };
        assert_eq!(config.exception_classes().collect::<Vec<_>>(), ["Plain"]);
        let plain = DirectiveSpelling::new("Plain".to_string()).expect("a name");
        assert_eq!(
            config.exception_requests().collect::<Vec<_>>(),
            [
                ExceptionRequest::Text(crate::ThrownText::StdString),
                ExceptionRequest::Named(&plain),
                ExceptionRequest::Text(crate::ThrownText::ConstCharPointer),
                ExceptionRequest::Scalar("int"),
                ExceptionRequest::Scalar("int32_t"),
            ]
        );
        let allowlist: Vec<String> = config.bindgen_allowlist().unwrap().collect();
        for spelling in ["std::string", "const char*", "int", "int32_t"] {
            assert!(
                !allowlist.iter().any(|entry| entry == spelling),
                "{spelling}"
            );
            assert!(!config.is_on_allowlist(spelling), "{spelling}");
        }
        assert!(config.is_on_allowlist("Plain"));
    }

    /// A type `exception!` does not register is refused where it is written.
    #[test]
    fn test_exception_refuses_unregistrable_types() {
        for request in ["int&", "void*", "std::string_view", "int[2]"] {
            let err = syn::parse2::<IncludeCppConfig>(quote::quote! {
                exception!(#request)
            })
            .err()
            .unwrap();
            assert!(
                err.to_string()
                    .contains("std::string, const char* or char*"),
                "{err}"
            );
        }
    }

    #[cfg(feature = "reproduction_case")]
    #[test]
    fn test_exception_reproduction_case_round_trips() {
        let config: IncludeCppConfig = parse_quote! {
            generate_all!()
            exception!("ns::Outer::Error")
            exception!("Plain")
            exception!("const char *")
            exception!("unsigned")
        };
        let reparsed: IncludeCppConfig =
            syn::parse2(quote::ToTokens::to_token_stream(&config)).unwrap();
        assert_eq!(
            reparsed.exception_classes().collect::<Vec<_>>(),
            ["ns::Outer::Error", "Plain"]
        );
        assert_eq!(
            reparsed.exception_requests().collect::<Vec<_>>(),
            config.exception_requests().collect::<Vec<_>>()
        );
        assert_eq!(reparsed.get_hash(), config.get_hash());
    }

    /// A block registering a class does not hash like one writing a
    /// `movable!` of it, both directives being added since archives were
    /// keyed.
    #[test]
    fn test_config_hash_tells_exception_from_movable() {
        let movable: IncludeCppConfig = parse_quote! {
            generate!("E")
            movable!("E")
        };
        let exception: IncludeCppConfig = parse_quote! {
            generate!("E")
            exception!("E")
        };
        assert_ne!(movable.get_hash(), exception.get_hash());
    }

    /// `iterable!` moves the hash where it is written and nowhere else, and
    /// never hashes like `exception!` or `movable!` of the same text.
    #[test]
    fn test_config_hash_moves_only_with_iterable() {
        let hexathorpe = syn::token::Pound(proc_macro2::Span::call_site());
        let with: IncludeCppConfig = parse_quote! {
            #hexathorpe include "a.h"
            generate!("Foo")
            iterable!("ns::Range")
        };
        assert_ne!(with.get_hash(), ConfigHash(0xdeb8_238f_4441_6b7b));
        let other: IncludeCppConfig = parse_quote! {
            #hexathorpe include "a.h"
            generate!("Foo")
            iterable!("ns::Other")
        };
        assert_ne!(with.get_hash(), other.get_hash());
        for directive in [
            quote::quote! { exception!("E") },
            quote::quote! { movable!("E") },
        ] {
            let besides: IncludeCppConfig = syn::parse2(quote::quote! {
                generate!("E")
                #directive
            })
            .unwrap();
            let iterable: IncludeCppConfig = parse_quote! {
                generate!("E")
                iterable!("E")
            };
            assert_ne!(besides.get_hash(), iterable.get_hash());
        }
    }

    /// `iterable!` keeps its requests in order, as written, without making
    /// any of them an allowlist entry or a name-matching directive.
    #[test]
    fn test_iterable_requests() {
        let config: IncludeCppConfig = parse_quote! {
            generate!("make")
            iterable!("ns::Inventory")
            iterable!("std::set<Item, std::less<Item>>")
            iterable!("const Items")
        };
        assert_eq!(
            config
                .iterable_requests()
                .map(DirectiveSpelling::cpp)
                .collect::<Vec<_>>(),
            [
                "ns::Inventory",
                "std::set<Item, std::less<Item>>",
                "const Items"
            ]
        );
        let allowlist: Vec<String> = config.bindgen_allowlist().unwrap().collect();
        assert_eq!(
            allowlist.iter().filter(|e| e.contains("Inventory")).count(),
            0
        );
        assert!(!config.is_on_allowlist("ns::Inventory"));
        assert!(config.unmatched_directives().is_empty());
    }

    /// `iterable!` refuses text which could not be one C++ type pasted into a
    /// header line.
    #[test]
    fn test_iterable_refuses_what_is_not_a_type() {
        for (request, expected) in [
            ("", "names a C++ type, such as"),
            ("  ", "names a C++ type, such as"),
            ("A; int x", "';' has no place"),
            ("A {", "'{' has no place"),
            ("A // c", "'/' has no place"),
            ("A\u{7}B", "'\\u{7}' has no place"),
            ("#define", "'#' has no place"),
            ("A\"", "'\"' has no place"),
        ] {
            let err = syn::parse2::<IncludeCppConfig>(quote::quote! {
                iterable!(#request)
            })
            .err()
            .unwrap();
            assert!(err.to_string().contains(expected), "{request:?}: {err}");
        }
    }

    #[cfg(feature = "reproduction_case")]
    #[test]
    fn test_iterable_reproduction_case_round_trips() {
        let config: IncludeCppConfig = parse_quote! {
            generate_all!()
            iterable!("ns::Inventory")
            iterable!("std::vector<int>")
        };
        let reparsed: IncludeCppConfig =
            syn::parse2(quote::ToTokens::to_token_stream(&config)).unwrap();
        assert_eq!(
            reparsed
                .iterable_requests()
                .map(DirectiveSpelling::cpp)
                .collect::<Vec<_>>(),
            ["ns::Inventory", "std::vector<int>"]
        );
        assert_eq!(reparsed.get_hash(), config.get_hash());
    }

    /// `movable!` names a class exactly as C++ spells it, enclosing classes
    /// included, and one nothing asked about is reported.
    #[test]
    fn test_movable_matching() {
        let config: IncludeCppConfig = parse_quote! {
            generate_all!()
            movable!("ns::Outer::Value")
            movable!("ns::Mispelt")
        };
        assert!(config.is_movable("ns::Outer::Value"));
        assert!(!config.is_movable("Outer::Value"));
        assert!(!config.is_movable("ns::Outer_Value"));
        assert!(!config.is_movable("Value"));
        let unmatched = config.unmatched_directives();
        assert_eq!(unmatched.len(), 1);
        assert_eq!(unmatched[0].directive, "movable");
        assert_eq!(unmatched[0].request, "ns::Mispelt");
    }

    #[cfg(feature = "reproduction_case")]
    #[test]
    fn test_movable_reproduction_case_round_trips() {
        let config: IncludeCppConfig = parse_quote! {
            generate_all!()
            movable!("ns::Outer::Value")
            movable!("Pt")
        };
        let reparsed: IncludeCppConfig =
            syn::parse2(quote::ToTokens::to_token_stream(&config)).unwrap();
        assert!(reparsed.is_movable("ns::Outer::Value"));
        assert!(reparsed.is_movable("Pt"));
        assert_eq!(reparsed.get_hash(), config.get_hash());
    }

    /// The hash is an archive key for the block as written. What a conversion
    /// found the block to match is not part of that, so recording a match must
    /// not move it.
    #[test]
    fn test_config_hash_ignores_what_matched() {
        let config: IncludeCppConfig = parse_quote! {
            generate_all!()
            throws!("Foo::bar")
            block!("Blocked")
        };
        let before = config.get_hash();
        assert!(config.is_on_throws_list("Foo::bar"));
        assert!(config.is_on_blocklist("Blocked"));
        // The point of the assertion below, so it is worth knowing the matches
        // really were recorded rather than the queries having missed.
        assert!(config.unmatched_directives().is_empty());
        assert_eq!(config.get_hash(), before);
    }

    /// `*` names every function, and `Scope::*` every function a name places
    /// under `Scope::`, wherever in the name `Scope` begins - but only at a
    /// `::`, and with something after it.
    #[test]
    fn test_throws_wildcard_matching() {
        let all: IncludeCppConfig = parse_quote! {
            generate_all!()
            throws!("*")
        };
        for name in ["f", "ns::f", "Goat::Goat", "ns::Goat::bleat"] {
            assert!(all.is_on_throws_list(name), "{name}");
        }
        let scoped = |scope: &str, name: &str| {
            let request = format!("{scope}::*");
            let config: IncludeCppConfig = parse_quote! {
                generate_all!()
                throws!(#request)
            };
            config.is_on_throws_list(name)
        };
        for (scope, name) in [
            ("ns", "ns::f"),
            ("ns", "ns::C::f"),
            ("ns", "other::ns::C::f"),
            ("Goat", "Goat::Goat"),
            ("Goat", "Goat::bleat"),
            ("Goat", "farm::Goat::bleat"),
            ("Goat", "Goat::Kid::bleat"),
            ("ns::Goat", "ns::Goat::bleat"),
            ("ns::Goat", "outer::ns::Goat::bleat"),
            ("Outer::Inner", "Outer::Inner::f"),
            ("Outer_Inner", "Outer_Inner::f"),
        ] {
            assert!(scoped(scope, name), "{scope}::* should match {name}");
        }
        for (scope, name) in [
            ("ns", "otherns::f"),
            ("ns", "nsx::f"),
            ("ns", "ns"),
            ("ns", "f"),
            ("ns", "other::ns"),
            ("ns", "ns::"),
            ("ns", "other::ns::"),
            ("Goat", "Goats::bleat"),
            ("Goat", "MyGoat::bleat"),
            ("Goat", "farm::Goat"),
            ("ns::Goat", "Goat::bleat"),
            ("ns::Goat", "ns::Goats::bleat"),
            ("ns::Goat", "other::Goat::bleat"),
            ("Outer::Inner", "Outer_Inner::f"),
        ] {
            assert!(!scoped(scope, name), "{scope}::* should not match {name}");
        }
    }

    /// A function a wildcard and an exact name both reach counts as a match
    /// for each of them.
    #[test]
    fn test_throws_wildcard_and_exact_name_both_matched() {
        let config: IncludeCppConfig = parse_quote! {
            generate_all!()
            throws!("Goat::*")
            throws!("Goat::bleat")
            throws!("*")
        };
        assert!(config.is_on_throws_list("Goat::bleat"));
        assert!(config.unmatched_directives().is_empty());
    }

    /// A name with punctuation in it is matched however the directive and the
    /// name space it out.
    #[test]
    fn test_directives_match_names_spaced_either_way() {
        let config: IncludeCppConfig = parse_quote! {
            generate_all!()
            throws!("C::operator ns::Box<int,char> *")
            block_functions!("C::operator const  Unit&")
        };
        assert!(config.is_on_throws_list("C::operator ns::Box<int, char> *"));
        assert!(config.is_on_function_blocklist("ns::C::operator const Unit &"));
        assert!(!config.is_on_function_blocklist("C::operator Unit&"));
        assert!(config.unmatched_directives().is_empty());
    }

    /// A designation says whether a request names the function or only
    /// wildcards cover it, and records every request which matched either way.
    #[test]
    fn test_throws_designation_kind() {
        let config: IncludeCppConfig = parse_quote! {
            generate_all!()
            throws!("*")
            throws!("Goat::*")
            throws!("bleat")
            throws!("Goat::bleat")
        };
        assert_eq!(
            config.throws_designation("Goat::bleat"),
            Some(ThrowsDesignation::Named("bleat".to_string()))
        );
        assert!(config.unmatched_directives().is_empty());
        assert_eq!(
            config.throws_designation("Goat::kid"),
            Some(ThrowsDesignation::Wildcard)
        );
        assert_eq!(
            config.throws_designation("f"),
            Some(ThrowsDesignation::Wildcard)
        );

        let narrow: IncludeCppConfig = parse_quote! {
            generate_all!()
            throws!("Goat::*")
        };
        assert_eq!(narrow.throws_designation("Sheep::bleat"), None);
        assert!(!narrow.unmatched_directives().is_empty());
        assert_eq!(
            narrow.throws_designation("Goat::bleat"),
            Some(ThrowsDesignation::Wildcard)
        );
        assert!(narrow.unmatched_directives().is_empty());
    }

    /// A name asked about under several spellings is named if any spelling is.
    #[test]
    fn test_throws_designation_strongest() {
        use ThrowsDesignation::{Named, Wildcard};
        let named = || Some(Named("Goat::bleat".to_string()));
        assert_eq!(ThrowsDesignation::strongest(None, None), None);
        assert_eq!(
            ThrowsDesignation::strongest(None, Some(Wildcard)),
            Some(Wildcard)
        );
        assert_eq!(
            ThrowsDesignation::strongest(Some(Wildcard), named()),
            named()
        );
        assert_eq!(
            ThrowsDesignation::strongest(named(), Some(Wildcard)),
            named()
        );
        assert_eq!(
            ThrowsDesignation::strongest(named(), Some(Named("bleat".to_string()))),
            named()
        );
    }

    /// A wildcard nothing answered to is reported, like any other request.
    #[test]
    fn test_unmatched_throws_wildcard_reported() {
        let config: IncludeCppConfig = parse_quote! {
            generate_all!()
            throws!("Sheep::*")
        };
        assert!(!config.is_on_throws_list("Goat::bleat"));
        assert!(!config.is_on_throws_list("Sheep"));
        let unmatched = config.unmatched_directives();
        assert_eq!(unmatched.len(), 1);
        assert_eq!(unmatched[0].directive, "throws");
        assert_eq!(unmatched[0].request, "Sheep::*");
    }

    /// Every other place a `*` could go is refused where it is written, with
    /// the two forms which are accepted.
    #[test]
    fn test_throws_misplaced_wildcard_rejected() {
        for request in [
            "foo*",
            "*::f",
            "a::*::b",
            "**",
            "Goat::*::x",
            "*::*",
            "ns::**",
            "ns::*x",
            "a::::*",
            "ns:*",
            "ns::Go*",
        ] {
            let err = syn::parse2::<IncludeCppConfig>(quote::quote! {
                generate_all!()
                throws!(#request)
            })
            .expect_err(request)
            .to_string();
            assert!(
                err.contains(request) && err.contains("\"*\"") && err.contains("::*"),
                "unhelpful error for {request}: {err}"
            );
        }
    }

    #[cfg(feature = "reproduction_case")]
    #[test]
    fn test_throws_wildcard_reproduction_case_round_trips() {
        let config: IncludeCppConfig = parse_quote! {
            generate_all!()
            throws!("ns::Goat::*")
            throws!("*")
            throws!("Goat::bleat")
        };
        let reparsed: IncludeCppConfig =
            syn::parse2(quote::ToTokens::to_token_stream(&config)).unwrap();
        assert!(reparsed.is_on_throws_list("ns::Goat::kid"));
        assert_eq!(reparsed.get_hash(), config.get_hash());
    }

    /// `*` means something to `throws!` only.
    #[test]
    fn test_wildcard_only_in_throws() {
        let config: IncludeCppConfig = parse_quote! {
            generate_all!()
            block_functions!("*")
            block_functions!("ns::*")
        };
        assert!(!config.is_on_function_blocklist("f"));
        assert!(!config.is_on_function_blocklist("ns::f"));
        assert_eq!(config.unmatched_directives().len(), 2);
    }

    /// A wildcard is part of the block as written, so it moves the hash; the
    /// pinned literals above show a block without one keeps its own.
    #[test]
    fn test_config_hash_moves_with_throws_wildcard() {
        let exact: IncludeCppConfig = parse_quote! {
            generate_all!()
            throws!("Goat::bleat")
        };
        let wildcard: IncludeCppConfig = parse_quote! {
            generate_all!()
            throws!("Goat::*")
        };
        assert_ne!(exact.get_hash(), wildcard.get_hash());
    }

    fn callback_parse_error(directive: proc_macro2::TokenStream) -> String {
        syn::parse2::<IncludeCppConfig>(directive)
            .expect_err("expected the callback! directive to be rejected")
            .to_string()
    }

    /// `callback!` names a function as `block_functions!` does, and a
    /// request which nothing answered to stays unmatched.
    #[test]
    fn test_callback_matching() {
        let config: IncludeCppConfig = parse_quote! {
            generate_all!()
            callback!("ns::each", scope = call)
            callback!("visit", scope = call, callback = "f", context = "#2", context_arg = 1)
            callback!("ns::Thing::never", scope = call)
        };
        let short = CallbackRequest {
            scope: CallbackScope::Call,
            callback: None,
            context: None,
            context_arg: None,
            destroy: None,
        };
        assert_eq!(
            config.callback_request("ns::each"),
            CallbackMatch::One(vec![0], short)
        );
        assert_eq!(config.callback_request("other::each"), CallbackMatch::None);
        assert_eq!(
            config.callback_request("a::b::visit"),
            CallbackMatch::One(
                vec![1],
                CallbackRequest {
                    scope: CallbackScope::Call,
                    callback: Some(BorrowSource::Named("f".into())),
                    context: Some(BorrowSource::Position(2)),
                    context_arg: Some(1),
                    destroy: None,
                }
            )
        );
        assert_eq!(config.callback_requests().function(1), "visit");
        // Settled by the engine, not by the shared report.
        assert!(config.unmatched_directives().is_empty());
    }

    #[test]
    fn test_conflicting_callbacks_reported() {
        let config: IncludeCppConfig = parse_quote! {
            callback!("ns::each", scope = call)
            callback!("each", scope = call, callback = "f", context = "c")
        };
        assert_eq!(
            config.callback_request("ns::each"),
            CallbackMatch::Conflict(0, 1)
        );
    }

    #[test]
    fn test_replacing_included_headers_leaves_one_inclusion() {
        let mut config: IncludeCppConfig =
            syn::parse_str("#include \"a.h\" #include \"b.h\" generate!(\"f\")")
                .expect("the directives parse");
        assert_eq!(config.inclusions, ["a.h", "b.h"]);
        config.replace_included_headers("concat.h");
        assert_eq!(config.inclusions, ["concat.h"]);
    }

    #[test]
    fn test_callback_rejections() {
        for (directive, expected) in [
            (quote::quote! { callback!("f") }, "callback! needs a scope"),
            (
                quote::quote! { callback!("f", scope = later) },
                "later is not a callback scope; the scopes are call, notified, forever, manual, once",
            ),
            (
                quote::quote! { callback!("f", scope = call, scope = call) },
                "callback! takes scope once",
            ),
            (
                quote::quote! { callback!("f", scope = call, callback = "cb") },
                "callback! names both the callback and the context, or neither",
            ),
            (
                quote::quote! { callback!("f", scope = call, callback = "self", context = "c") },
                "is the object a method is called on",
            ),
            (
                quote::quote! { callback!("f", scope = call, callback = "#x", context = "c") },
                "is not a parameter",
            ),
            (
                quote::quote! { callback!("f", scope = call, undo = "d") },
                "callback! takes scope, callback, context, context_arg and destroy, not undo",
            ),
            (
                quote::quote! { callback!("f", scope = call, destroy = "d") },
                "callback! names a destroy function only with scope = notified, not scope = call",
            ),
            (
                quote::quote! { callback!("f", scope = forever, destroy = "d") },
                "only with scope = notified, not scope = forever",
            ),
            (
                quote::quote! { callback!("f", scope = notified) },
                "callback! with scope = notified names the destroy function",
            ),
            (
                quote::quote! { callback!("f", scope = call) callback!("f", scope = call, callback = "a", context = "b") },
                "callback!(\"f\") is written twice, saying different things",
            ),
        ] {
            let err = callback_parse_error(directive);
            assert!(err.contains(expected), "{err}");
        }
    }

    #[test]
    fn test_repeated_callback_accepted() {
        let config: IncludeCppConfig = parse_quote! {
            callback!("f", scope = call)
            callback!("f", scope = call,)
            callback!("ns::f", scope = call)
        };
        assert!(matches!(
            config.callback_request("ns::f"),
            CallbackMatch::One(indices, _) if indices == [0, 1, 2]
        ));
    }

    #[cfg(feature = "reproduction_case")]
    #[test]
    fn test_callback_reproduction_case_round_trips() {
        let config: IncludeCppConfig = parse_quote! {
            generate_all!()
            callback!("ns::each", scope = call)
            callback!("visit", scope = call, callback = "f", context = "#2", context_arg = 1)
            callback!("keep", scope = notified, destroy = "free")
            callback!("ever", scope = forever)
            callback!("by_hand", scope = manual)
            callback!("one_shot", scope = once)
        };
        let reparsed: IncludeCppConfig =
            syn::parse2(quote::ToTokens::to_token_stream(&config)).unwrap();
        assert_eq!(
            reparsed.callback_requests().iter().collect::<Vec<_>>(),
            config.callback_requests().iter().collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_config_hash_moves_only_with_callback() {
        let hexathorpe = syn::token::Pound(proc_macro2::Span::call_site());
        let with: IncludeCppConfig = parse_quote! {
            #hexathorpe include "a.h"
            generate!("Foo")
            callback!("each", scope = call)
        };
        assert_ne!(with.get_hash(), ConfigHash(0xdeb8_238f_4441_6b7b));
        let other: IncludeCppConfig = parse_quote! {
            #hexathorpe include "a.h"
            generate!("Foo")
            callback!("each", scope = call, callback = "f", context = "c")
        };
        assert_ne!(with.get_hash(), other.get_hash());
    }

    #[test]
    fn test_config_hash_moves_only_with_override_inherited() {
        let hexathorpe = syn::token::Pound(proc_macro2::Span::call_site());
        let with: IncludeCppConfig = parse_quote! {
            #hexathorpe include "a.h"
            generate!("Foo")
            override_inherited!("ns::B", "f")
        };
        assert_ne!(with.get_hash(), ConfigHash(0xdeb8_238f_4441_6b7b));
        let other: IncludeCppConfig = parse_quote! {
            #hexathorpe include "a.h"
            generate!("Foo")
            override_inherited!("ns::B", "g")
        };
        assert_ne!(with.get_hash(), other.get_hash());
    }

    /// Each request is kept once, in the order written.
    #[test]
    fn test_override_inherited_requests() {
        let config: IncludeCppConfig = parse_quote! {
            override_inherited!("ns::B", "f")
            override_inherited!("C", "g")
            override_inherited!("ns::B", "f")
        };
        assert_eq!(
            config
                .override_inherited_requests()
                .map(|(superclass, method)| (superclass.cpp(), method.cpp()))
                .collect::<Vec<_>>(),
            [("ns::B", "f"), ("C", "g")]
        );
    }

    /// The method is named without its class, which the first argument names,
    /// and each argument is refused saying what it should hold.
    #[test]
    fn test_override_inherited_qualified_method_rejected() {
        for (directive, says) in [
            (
                quote::quote! { override_inherited!("B", "A::f") },
                "names second the method as C++ declares it",
            ),
            (
                quote::quote! { override_inherited!("B", "") },
                "names second the method as C++ declares it",
            ),
            (
                quote::quote! { override_inherited!("", "f") },
                "names first the class a subclass! directive names",
            ),
        ] {
            let err = syn::parse2::<IncludeCppConfig>(directive)
                .expect_err("expected the override_inherited! directive to be rejected")
                .to_string();
            assert!(err.contains(says), "unhelpful error: {err}");
        }
        assert!(syn::parse2::<IncludeCppConfig>(quote::quote! {
            override_inherited!("B")
        })
        .is_err());
    }

    #[cfg(feature = "reproduction_case")]
    #[test]
    fn test_override_inherited_reproduction_case_round_trips() {
        let config: IncludeCppConfig = parse_quote! {
            generate_all!()
            override_inherited!("ns::B", "f")
            override_inherited!("C", "g")
        };
        let reparsed: IncludeCppConfig = syn::parse2(quote::ToTokens::to_token_stream(&config))
            .expect("a reproduction case parses as the block it came from");
        assert_eq!(
            reparsed
                .override_inherited_requests()
                .map(|(superclass, method)| (superclass.cpp(), method.cpp()))
                .collect::<Vec<_>>(),
            [("ns::B", "f"), ("C", "g")]
        );
        assert_eq!(reparsed.get_hash(), config.get_hash());
    }

    /// Each directive naming a C++ item takes its name with a leading `::`,
    /// and its message quotes the name as written.
    #[test]
    fn test_leading_colons_in_every_name_directive() {
        let config: IncludeCppConfig = parse_quote! {
            generate!("::ns::A")
            generate_pod!("::ns::Pod")
            pod!("::ns::Pod")
            generate_ns!("::other")
            block!("::ns::Blocked")
            block_constructors!("::ns::NoCtors")
            block_functions!("::ns::A::hidden")
            opaque!("::ns::Opaque")
            instantiable!("::ns::Alias")
            smart_pointer!("::ns::Ptr")
            throws!("::ns::fail")
            throws!("::ns::Thrower::*")
            movable!("::ns::Value")
            exception!("::ns::Failure")
            iterable!("::ns::Bag")
            returns_borrow_from!("::ns::A::get", "self")
            callback!("::ns::each", scope = call)
            override_inherited!("::ns::Derived", "f")
            subclass!("::ns::Base", MySub)
            concrete!("::std::vector<::ns::A>", AVec)
            extern_cpp_type!("::ns::Imported", crate::Imported)
            extern_cpp_opaque_type!("::ns::Hidden", crate::Hidden)
            enum_style!(RustifiedEnum, "::ns::Color")
            derive!("::ns::Color", "Hash")
        };
        let must: Vec<(&str, &str)> = config
            .must_generate_list()
            .map(|spelling| (spelling.written(), spelling.cpp()))
            .collect();
        assert_eq!(must, [("::ns::A", "ns::A"), ("::ns::Pod", "ns::Pod")]);
        assert!(config.is_on_allowlist("ns::A"));
        assert!(config.is_on_allowlist("other::B"));
        let allowlist: Vec<String> = config
            .bindgen_allowlist()
            .expect("a specific allowlist")
            .collect();
        for entry in ["ns::A", "ns_A", "other::.*", "ns::Base", "ns::Failure"] {
            assert!(allowlist.iter().any(|e| e == entry), "{entry}");
        }
        assert!(!allowlist.iter().any(|e| e.starts_with("::")));
        assert!(config.get_pod_requests().all(|pod| pod == "ns::Pod"));
        assert!(config.is_on_blocklist("ns::Blocked"));
        assert!(config.is_on_constructor_blocklist("ns::NoCtors"));
        assert!(config.is_on_function_blocklist("ns::A::hidden"));
        assert_eq!(config.get_opaquelist().collect::<Vec<_>>(), ["ns::Opaque"]);
        assert!(config.is_instantiable("ns::Alias"));
        assert!(config.is_smart_pointer_template("ns::Ptr"));
        assert_eq!(
            config.throws_designation("ns::fail"),
            Some(ThrowsDesignation::Named("::ns::fail".to_string()))
        );
        assert_eq!(
            config.throws_designation("ns::Thrower::run"),
            Some(ThrowsDesignation::Wildcard)
        );
        assert!(config.is_movable("ns::Value"));
        assert_eq!(
            config.exception_classes().collect::<Vec<_>>(),
            ["ns::Failure"]
        );
        assert_eq!(
            config
                .iterable_requests()
                .map(|spelling| (spelling.written(), spelling.cpp()))
                .collect::<Vec<_>>(),
            [("::ns::Bag", "ns::Bag")]
        );
        assert_eq!(
            config.borrow_source("ns::A::get"),
            BorrowSourceMatch::One(BorrowSource::Receiver)
        );
        assert!(matches!(
            config.callback_request("ns::each"),
            CallbackMatch::One(..)
        ));
        assert_eq!(config.callback_requests().function(0), "::ns::each");
        assert_eq!(
            config
                .override_inherited_requests()
                .map(|(superclass, method)| (superclass.written(), superclass.cpp(), method.cpp()))
                .collect::<Vec<_>>(),
            [("::ns::Derived", "ns::Derived", "f")]
        );
        assert_eq!(config.superclasses().collect::<Vec<_>>(), ["ns::Base"]);
        assert!(config.is_on_allowlist("ns::Base"));
        assert_eq!(
            config
                .concretes
                .get_spelled("std::vector<ns::A>")
                .map(|(spelling, name)| (spelling.written(), name.to_string())),
            Some(("::std::vector<::ns::A>", "AVec".to_string()))
        );
        assert!(config
            .externs
            .get("ns::Imported")
            .is_some_and(|e| !e.opaque));
        assert!(config.externs.get("ns::Hidden").is_some_and(|e| e.opaque));
        assert_eq!(
            config.enum_style("ns::Color"),
            Some(EnumStyle::RustifiedEnum)
        );
        assert_eq!(
            config
                .derives()
                .map(|(name, traits)| (name.written(), name.cpp(), traits.len()))
                .collect::<Vec<_>>(),
            [("::ns::Color", "ns::Color", 1)]
        );
        let unmatched: Vec<(&str, String)> = config
            .unmatched_directives()
            .into_iter()
            .map(|u| (u.directive, u.request))
            .collect();
        assert!(unmatched.is_empty(), "{unmatched:?}");
    }

    /// What nothing matched is reported as written.
    #[test]
    fn test_unmatched_reported_as_written() {
        let config: IncludeCppConfig = parse_quote! {
            generate_all!()
            block!("::ns::Missing")
            throws!(":: ns::gone")
        };
        let unmatched: Vec<String> = config
            .unmatched_directives()
            .into_iter()
            .map(|u| format!("{}!({})", u.directive, u.request))
            .collect();
        assert_eq!(unmatched, ["throws!(:: ns::gone)", "block!(::ns::Missing)"]);
    }

    /// A function name autocxx offers goes through the rule a directive's
    /// name does, so a conversion operator to a type qualified from the global
    /// namespace matches however each side writes it.
    #[test]
    fn test_offered_names_lose_global_qualifiers_too() {
        let config: IncludeCppConfig = parse_quote! {
            generate_all!()
            throws!("A::operator ::Alias")
            block_functions!("B::operator Alias")
            returns_borrow_from!("C::operator const ::Alias &", "self")
            callback!("D::operator ::Alias", scope = call)
        };
        assert!(config.is_on_throws_list("A::operator ::Alias"));
        assert!(config.is_on_function_blocklist("B::operator ::Alias"));
        assert_eq!(
            config.borrow_source("C::operator const ::Alias &"),
            BorrowSourceMatch::One(BorrowSource::Receiver)
        );
        assert!(matches!(
            config.callback_request("D::operator ::Alias"),
            CallbackMatch::One(..)
        ));
        assert!(config.unmatched_directives().is_empty());
    }

    #[test]
    fn test_dropped_colons_keep_words_apart() {
        let config: IncludeCppConfig = parse_quote! {
            generate_all!()
            concrete!("Box<const::ns::W>", BW)
            throws!("A::operator::ns::W")
        };
        let (text, _) = config.concretes.iter().next().expect("one concrete");
        assert_eq!(text.cpp(), "Box<const ns::W>");
        assert!(config.is_on_throws_list("A::operator ns::W"));
    }

    #[test]
    fn test_patterns_lose_only_a_leading_colons() {
        let config: IncludeCppConfig = parse_quote! {
            generate!(".*0::Foo")
            generate!("^::ns::Bar")
            generate_pod!(".*1::Pod")
            generate_ns!("::ns0::.*")
            opaque!(".*2::Foo")
            opaque!("::ns::Hidden")
            opaque!("::(a|b)::T")
            opaque!("^::[ab]::T")
        };
        let allowlist: Vec<String> = config.bindgen_allowlist().expect("specific").collect();
        assert!(
            allowlist.iter().any(|entry| entry == ".*0::Foo"),
            "{allowlist:?}"
        );
        assert!(
            allowlist.iter().any(|entry| entry == "^ns::Bar"),
            "{allowlist:?}"
        );
        assert!(
            allowlist.iter().any(|entry| entry == ".*1::Pod"),
            "{allowlist:?}"
        );
        assert!(
            allowlist.iter().any(|entry| entry == "ns0::.*::.*"),
            "{allowlist:?}"
        );
        let opaque: Vec<&str> = config.get_opaquelist().collect();
        assert_eq!(opaque, [".*2::Foo", "ns::Hidden", "(a|b)::T", "^[ab]::T"]);
    }

    #[test]
    fn test_digraph_space_names_the_same_type() {
        let config: IncludeCppConfig = parse_quote! {
            extern_cpp_type!("Box<W>", crate::BoxW)
            extern_cpp_type!("::Box< ::W>", crate::BoxW)
            extern_cpp_type!("Pair<A, W>", crate::P)
            extern_cpp_type!("Pair<A, ::W>", crate::P)
        };
        let keys: Vec<&str> = config.externs.iter().map(|(text, _)| text.cpp()).collect();
        assert_eq!(keys, ["Box<W>", "Pair<A, W>"]);
    }

    /// An item named with and without a leading `::` is one item: as naming it
    /// twice one way, a second request agreeing with the first is taken and one
    /// disagreeing with it is refused, quoting each as written.
    #[test]
    fn test_leading_colons_and_without_are_one_item() {
        let config: IncludeCppConfig = parse_quote! {
            enum_style!(RustifiedEnum, "ns::Color")
            enum_style!(RustifiedEnum, "::ns::Color")
            override_inherited!("ns::D", "f")
            override_inherited!("::ns::D", "f")
            returns_borrow_from!("ns::A::get", "self")
            returns_borrow_from!("::ns::A::get", "self")
            callback!("ns::each", scope = call)
            callback!("::ns::each", scope = call)
            extern_cpp_type!("ns::I", crate::I)
            extern_cpp_type!("::ns::I", crate::J)
        };
        assert_eq!(config.enum_styles().count(), 1);
        assert_eq!(config.override_inherited_requests().count(), 1);
        assert_eq!(
            config.borrow_source("ns::A::get"),
            BorrowSourceMatch::One(BorrowSource::Receiver)
        );
        assert!(matches!(
            config.callback_request("ns::each"),
            CallbackMatch::One(indices, _) if indices == [0, 1]
        ));
        let imported = config.externs.get_spelled("ns::I");
        assert_eq!(
            imported.map(|(spelling, e)| (
                spelling.written(),
                quote::ToTokens::to_token_stream(&e.rust_path).to_string()
            )),
            Some(("ns::I", "crate :: J".to_string()))
        );
        assert_eq!(config.externs.iter().count(), 1);

        for (directives, expected) in [
            (
                quote::quote! {
                    concrete!("std::vector<ns::A>", A1)
                    concrete!("::std::vector<::ns::A>", A2)
                },
                "concrete!(\"::std::vector<::ns::A>\", A2) names the same C++ type as concrete!(\"std::vector<ns::A>\", A1): one type takes one name",
            ),
            (
                quote::quote! {
                    enum_style!(RustifiedEnum, "ns::Color")
                    enum_style!(BitfieldEnum, "::ns::Color")
                },
                "enum ::ns::Color was already given the style RustifiedEnum, so it can't also be BitfieldEnum",
            ),
            (
                quote::quote! {
                    derive!("ns::Color", "Hash")
                    derive!("::ns::Color", "Hash")
                },
                "::ns::Color was already asked to derive Hash",
            ),
            (
                quote::quote! {
                    returns_borrow_from!("ns::A::get", "self")
                    returns_borrow_from!("::ns::A::get", "#0")
                },
                "::ns::A::get was already promised to return a borrow from self, so it can't also borrow from #0",
            ),
            (
                quote::quote! {
                    callback!("ns::each", scope = call)
                    callback!("::ns::each", scope = once)
                },
                "callback!(\"::ns::each\") is written twice, saying different things",
            ),
        ] {
            let err = syn::parse2::<IncludeCppConfig>(directives)
                .expect_err(expected)
                .to_string();
            assert_eq!(err, expected);
        }
    }

    /// `::` alone, and a leading `::` with no name after it, are refused
    /// wherever a directive takes a C++ name, a namespace or a pattern.
    #[test]
    fn test_global_namespace_alone_refused() {
        for directives in [
            quote::quote! { generate!("::") },
            quote::quote! { generate_ns!("::") },
            quote::quote! { block!(" :: ") },
            quote::quote! { generate_all!() throws!("::") },
            quote::quote! { subclass!("::", S) },
            quote::quote! { concrete!("::", C) },
            quote::quote! { enum_style!(BitfieldEnum, "::") },
        ] {
            let err = syn::parse2::<IncludeCppConfig>(directives.clone())
                .expect_err("the global namespace alone")
                .to_string();
            assert!(
                err.contains("is the global namespace, which no directive names"),
                "{directives}: {err}"
            );
        }
        for (directives, written) in [
            (quote::quote! { generate!(":::A") }, ":::A"),
            (quote::quote! { generate_all!() throws!("::*") }, "::*"),
            (
                quote::quote! { iterable!("std::vector<::>") },
                "std::vector<::>",
            ),
        ] {
            let err = syn::parse2::<IncludeCppConfig>(directives)
                .expect_err(written)
                .to_string();
            assert_eq!(
                err,
                format!("\"{written}\" has a `::` with no name after it: a name qualified from the global namespace is written as \"::ns::Widget\"")
            );
        }
    }

    /// A name spelled with other spacing is the same name to every directive,
    /// and one which differs by more than spacing is not.
    #[test]
    fn test_spacing_variants_are_one_item() {
        let config: IncludeCppConfig = parse_quote! {
            generate!("ns :: A")
            generate!("ns::A")
            block!("Box< A ,W >")
            block_constructors!("Box<A,W>")
            instantiable!("Box< A, W>")
            movable!(" ns::V ")
            smart_pointer!("ns :: Ptr")
            block_functions!("ns :: C :: operator const ns::U &")
            throws!("ns :: f")
            throws!("ns::G :: *")
            enum_style!(RustifiedEnum, "ns :: Color")
            enum_style!(RustifiedEnum, "ns::Color")
            override_inherited!("ns :: D", "f")
            override_inherited!("ns::D", "f")
            returns_borrow_from!("ns::A :: get", "self")
            returns_borrow_from!("ns::A::get", "self")
            callback!("ns :: each", scope = call)
            callback!("ns::each", scope = call)
            extern_cpp_type!("ns::I< int,char >", crate::I)
            extern_cpp_type!("ns::I<int, char>", crate::J)
            iterable!("std::vector< ns::A >")
            iterable!("std::vector<ns::A>")
            exception!("ns :: E")
            subclass!("ns :: Base", MySub)
        };
        assert_eq!(
            config
                .must_generate_list()
                .map(DirectiveSpelling::written)
                .collect::<Vec<_>>(),
            ["ns :: A"]
        );
        assert!(config.is_on_allowlist("ns::A"));
        assert!(config.is_on_blocklist("Box<A, W>"));
        assert!(config.is_on_constructor_blocklist("Box< A, W >"));
        assert!(config.is_instantiable("Box<A,W>"));
        assert!(config.is_movable("ns::V"));
        assert!(config.is_smart_pointer_template("ns::Ptr"));
        assert!(config.is_on_function_blocklist("ns::C::operator const ns::U&"));
        assert!(config.is_on_throws_list("ns::f"));
        assert!(config.is_on_throws_list("ns::G::g"));
        assert_eq!(config.enum_styles().count(), 1);
        assert_eq!(
            config.enum_style("ns::Color"),
            Some(EnumStyle::RustifiedEnum)
        );
        assert_eq!(config.override_inherited_requests().count(), 1);
        assert_eq!(
            config.borrow_source("ns::A::get"),
            BorrowSourceMatch::One(BorrowSource::Receiver)
        );
        assert!(matches!(
            config.callback_request("ns::each"),
            CallbackMatch::One(indices, _) if indices == [0, 1]
        ));
        assert_eq!(config.externs.iter().count(), 1);
        assert_eq!(
            config
                .externs
                .get_spelled("ns::I<int,char>")
                .map(|(spelling, _)| spelling.written()),
            Some("ns::I< int,char >")
        );
        assert_eq!(config.iterable_requests().count(), 1);
        assert_eq!(config.exception_classes().collect::<Vec<_>>(), ["ns::E"]);
        assert!(config.is_on_allowlist("ns::E"));
        assert_eq!(config.superclasses().collect::<Vec<_>>(), ["ns::Base"]);
        assert!(config.is_on_allowlist("ns::Base"));
        assert!(config.unmatched_directives().is_empty());

        let config: IncludeCppConfig = parse_quote! {
            generate_all!()
            block!("A<unsigned long>")
            instantiable!("Box<A, W>")
            throws!("ns::f")
        };
        assert!(!config.is_on_blocklist("A<unsignedlong>"));
        assert!(!config.is_on_blocklist("A<unsigned long long>"));
        assert!(!config.is_instantiable("Box<A, V>"));
        assert!(!config.is_instantiable("Box<A>"));
        assert!(!config.is_on_throws_list("ns::ff"));
        assert_eq!(
            config
                .unmatched_directives()
                .into_iter()
                .map(|unmatched| unmatched.request)
                .collect::<Vec<_>>(),
            ["ns::f", "A<unsigned long>", "Box<A, W>"]
        );
    }

    /// An `override_inherited!` method and a `generate!` string bindgen
    /// reads as a pattern are compared by tokens too.
    #[test]
    fn test_review_method_and_pattern_names_ignore_spacing() {
        let config: IncludeCppConfig = parse_quote! {
            override_inherited!("ns::D", " f ")
            override_inherited!("ns::D", "f")
            generate!("C::operator ()")
        };
        assert_eq!(
            config
                .override_inherited_requests()
                .map(|(_, method)| method.cpp())
                .collect::<Vec<_>>(),
            ["f"]
        );
        assert!(config.is_on_allowlist("C::operator ()"));
        assert!(config.is_on_allowlist("C::operator()"));
    }

    /// A regular expression is its own request as written: two which
    /// differ only in spacing both reach bindgen.
    #[test]
    fn test_patterns_differing_in_spacing_are_two_requests() {
        let config: IncludeCppConfig = parse_quote! {
            opaque!("Foo[a - z]")
            opaque!("Foo[a-z]")
            generate!("Bar[a - z]")
            generate!("Bar[a-z]")
        };
        assert_eq!(
            config.get_opaquelist().collect::<Vec<_>>(),
            ["Foo[a - z]", "Foo[a-z]"]
        );
        let super::Allowlist::Specific(items) = &config.allowlist else {
            panic!("generate! gives a specific allowlist");
        };
        let patterns: Vec<&str> = items
            .iter()
            .filter_map(|entry| match entry {
                super::AllowlistEntry::Item(item) => Some(item.cpp()),
                super::AllowlistEntry::Namespace(_) => None,
            })
            .collect();
        assert_eq!(patterns, ["Bar[a - z]", "Bar[a-z]"]);
    }

    /// Spelling variants of one name are the same request where a
    /// directive refuses a second one.
    #[test]
    fn test_spacing_variants_conflict_as_one_name() {
        for (directives, expected) in [
            (
                quote::quote! {
                    concrete!("std::map<int,ns::A>", A1)
                    concrete!("std::map< int, ns::A >", A2)
                },
                "concrete!(\"std::map< int, ns::A >\", A2) names the same C++ type as concrete!(\"std::map<int,ns::A>\", A1): one type takes one name",
            ),
            (
                quote::quote! {
                    enum_style!(RustifiedEnum, "ns::Color")
                    enum_style!(BitfieldEnum, "ns :: Color")
                },
                "enum ns :: Color was already given the style RustifiedEnum, so it can't also be BitfieldEnum",
            ),
            (
                quote::quote! {
                    derive!("ns::Color", "Hash")
                    derive!(" ns::Color", "Hash")
                },
                " ns::Color was already asked to derive Hash",
            ),
            (
                quote::quote! {
                    returns_borrow_from!("ns::A::get", "self")
                    returns_borrow_from!("ns::A :: get", "#0")
                },
                "ns::A :: get was already promised to return a borrow from self, so it can't also borrow from #0",
            ),
        ] {
            let err = syn::parse2::<IncludeCppConfig>(directives)
                .expect_err(expected)
                .to_string();
            assert_eq!(err, expected);
        }
    }

    /// A leading `::` does not change the hash of a block written without one,
    /// and a block written with one keys its own archive.
    #[test]
    fn test_config_hash_keeps_what_was_written() {
        let plain: IncludeCppConfig = parse_quote! { generate!("ns::A") };
        let colons: IncludeCppConfig = parse_quote! { generate!("::ns::A") };
        assert_ne!(plain.get_hash(), colons.get_hash());
    }

    #[cfg(feature = "reproduction_case")]
    #[test]
    fn test_leading_colons_reproduction_case_round_trips() {
        let config: IncludeCppConfig = parse_quote! {
            generate!("::ns::A")
            block!("::ns::B")
            concrete!("::std::vector<::ns::A>", AVec)
            subclass!("::ns::Base", MySub)
        };
        let reparsed: IncludeCppConfig = syn::parse2(quote::ToTokens::to_token_stream(&config))
            .expect("a reproduction case parses as the block it came from");
        assert_eq!(reparsed.get_hash(), config.get_hash());
        assert_eq!(
            reparsed
                .must_generate_list()
                .map(DirectiveSpelling::written)
                .collect::<Vec<_>>(),
            ["::ns::A"]
        );
    }
}
