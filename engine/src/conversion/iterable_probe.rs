// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! How `iterable!` learns what each request's range and element types are:
//! two aliases per request appended to the header bindgen parses, one naming
//! the range and one naming what dereferencing its `begin` yields, read back
//! once the typedefs are converted and then removed.

use syn::{GenericArgument, Item, ItemMod, ItemType, PathArguments, Type, TypePath};

use super::{
    analysis::{
        pod::PodPhase,
        tdef::TypedefAnalysis,
        type_converter::{TypeKind, UnwrittenVolatile},
    },
    api::{Api, OpaqueTypedefReason, TypedefKind},
    apivec::ApiVec,
    std_kinds::StdKind,
    ConvertErrorFromCpp,
};
use crate::conversion::analysis::cv_policy::{
    self, CvPosition, CvRefusal, CvShape, Decision, Object,
};
use crate::conversion::cpp_name::CppName;
use crate::types::QualifiedName;
use autocxx_parser::{DirectiveSpelling, IncludeCppConfig};

use super::generated_names;

/// The names the probe declares for one block's requests, each made
/// per-bridge so that a header is unlikely to declare one too. One that does
/// fails the parse with [`ProbeFailure::NameTaken`].
pub struct ProbeNames {
    /// The namespace of the lookup helpers.
    detail: String,
    /// Per request, the alias naming the range and the alias naming what
    /// dereferencing its iterator yields, reference and all.
    aliases: Vec<(String, String)>,
    /// The text of each `concrete!` directive by the name it chose, which
    /// C++ does not know.
    concrete_texts: Vec<(String, String)>,
}

impl ProbeNames {
    pub(crate) fn new(config: &IncludeCppConfig) -> Self {
        let name = |name: &str| generated_names::per_bridge(config, name);
        Self {
            detail: name("autocxx_iterable_detail"),
            aliases: (0..config.iterable_requests().count())
                .map(|index| {
                    (
                        name(&format!("autocxx_iterable_range_{index}")),
                        name(&format!("autocxx_iterable_item_{index}")),
                    )
                })
                .collect(),
            concrete_texts: config
                .concretes
                .iter()
                .map(|(text, name)| (name.to_string(), text.cpp().to_string()))
                .collect(),
        }
    }

    const fn is_empty(&self) -> bool {
        self.aliases.is_empty()
    }

    pub(crate) fn range_alias(&self, index: usize) -> &str {
        &self.aliases[index].0
    }

    pub(crate) fn item_alias(&self, index: usize) -> &str {
        &self.aliases[index].1
    }

    /// Every alias, for bindgen's allowlist.
    pub(crate) fn all_aliases(&self) -> impl Iterator<Item = &str> {
        self.aliases
            .iter()
            .flat_map(|(range, item)| [range.as_str(), item.as_str()])
    }

    pub(crate) fn is_alias(&self, name: &str) -> bool {
        self.all_aliases().any(|alias| alias == name)
    }

    /// The lookup helpers: a member `begin` or `end` callable on a `const R&`
    /// where there is one, else one found by argument-dependent lookup with
    /// `std::begin` and `std::end` in scope. Every call but those is
    /// qualified, so argument-dependent lookup reaches no helper. Declared
    /// only: they are named in unevaluated operands alone.
    fn helpers(&self) -> Vec<String> {
        let detail = &self.detail;
        let helper = |name: &str| CppName::global(detail).member(name).cpp();
        let (adl_begin, adl_end) = (helper("adl_begin"), helper("adl_end"));
        vec![
            "#include <iterator>".to_string(),
            "#include <utility>".to_string(),
            format!("namespace {detail} {{"),
            format!("using {};", CppName::std("begin").cpp()),
            format!("using {};", CppName::std("end").cpp()),
            "template <typename R> auto adl_begin(const R& r) -> decltype(begin(r));".to_string(),
            "template <typename R> auto adl_end(const R& r) -> decltype(end(r));".to_string(),
            "template <typename R> auto first(const R& r, int) -> decltype(r.begin());".to_string(),
            format!(
                "template <typename R> auto first(const R& r, long) -> decltype({adl_begin}(r));"
            ),
            "template <typename R> auto last(const R& r, int) -> decltype(r.end());".to_string(),
            format!("template <typename R> auto last(const R& r, long) -> decltype({adl_end}(r));"),
            "}".to_string(),
        ]
    }

    /// What to append to the header bindgen parses for `requests`: nothing
    /// where there are none. One line per alias, so that a line clang reports
    /// an error on names the request and the alias. The iterator is
    /// dereferenced as an lvalue, as the generated C++ dereferences it.
    pub(crate) fn probe_text(&self, requests: &[&DirectiveSpelling]) -> String {
        if self.is_empty() {
            return String::new();
        }
        let helper = |name: &str| CppName::global(&self.detail).member(name).cpp();
        let (first, last) = (helper("first"), helper("last"));
        let declval = CppName::std("declval").cpp();
        let mut lines = self.helpers();
        for (index, request) in requests.iter().enumerate() {
            let range = self.range_alias(index);
            let request = self
                .concrete_texts
                .iter()
                .find(|(name, _)| name == request.cpp())
                .map_or(request.cpp(), |(_, text)| text.as_str());
            // The request is the user's own C++, as `concrete!` text is.
            lines.push(format!("using {range} = {request};"));
            let range = CppName::global(range).cpp();
            lines.push(format!(
                "using {} = decltype((void){last}({declval}<const {range}&>(), 0), *{declval}<decltype({first}({declval}<const {range}&>(), 0))&>());",
                self.item_alias(index)
            ));
        }
        let mut text = lines.join("\n");
        text.push('\n');
        text
    }

    /// What a clang error in `diagnostics` on the probe says, given that the
    /// probe text starts on line `first_line` of `file`.
    pub(crate) fn failure(
        &self,
        diagnostics: &str,
        file: &str,
        first_line: usize,
    ) -> Option<ProbeFailure> {
        failed_request(
            diagnostics,
            file,
            first_line,
            self.helpers().len(),
            self.aliases.len(),
        )
    }

    /// The names a [`ProbeFailure::NameTaken`] is about.
    pub(crate) fn describe(&self) -> String {
        std::iter::once(self.detail.as_str())
            .chain(self.all_aliases())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Which of a request's two aliases clang refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailedAlias {
    /// The request names no type.
    Range,
    /// The type has no `begin` and `end` callable on a `const` object, or
    /// what they return cannot be compared and dereferenced.
    Item,
}

/// Why clang refused the probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeFailure {
    /// The headers already declare one of the probe's names.
    NameTaken,
    /// The `index`th request's alias.
    Request(usize, FailedAlias),
}

/// See [`ProbeNames::failure`]. The first request with an error wins, and its
/// range alias over its item alias, which names the range.
fn failed_request(
    diagnostics: &str,
    file: &str,
    first_line: usize,
    helper_lines: usize,
    request_count: usize,
) -> Option<ProbeFailure> {
    let first_alias_line = first_line + helper_lines;
    let mut found: Option<(usize, FailedAlias)> = None;
    for (number, message) in clang_errors_in(diagnostics, file) {
        if number < first_line || number >= first_alias_line + 2 * request_count {
            continue;
        }
        if message.contains("redefinition") {
            return Some(ProbeFailure::NameTaken);
        }
        let Some(offset) = number.checked_sub(first_alias_line) else {
            continue;
        };
        let index = offset / 2;
        let alias = if offset % 2 == 0 {
            FailedAlias::Range
        } else {
            FailedAlias::Item
        };
        found = match found {
            Some((earlier, _)) if earlier < index => found,
            Some((earlier, FailedAlias::Range)) if earlier == index => found,
            _ => Some((index, alias)),
        };
    }
    found.map(|(index, alias)| ProbeFailure::Request(index, alias))
}

/// Each error or fatal error clang reported in `diagnostics` on a line of
/// `file`, with that line's number.
pub fn clang_errors_in<'a>(
    diagnostics: &'a str,
    file: &str,
) -> impl Iterator<Item = (usize, &'a str)> {
    let located = format!("{file}:");
    diagnostics.lines().filter_map(move |line| {
        // clang names the file by its path, which on Windows holds a colon.
        let rest = line.match_indices(&located).find_map(|(at, _)| {
            let before = line[..at].chars().next_back();
            matches!(before, None | Some('/' | '\\')).then(|| &line[at + located.len()..])
        })?;
        let mut parts = rest.splitn(3, ':');
        let (Some(number), Some(_column), Some(message)) =
            (parts.next(), parts.next(), parts.next())
        else {
            return None;
        };
        let message = message.trim_start();
        if !message.starts_with("error") && !message.starts_with("fatal error") {
            return None;
        }
        Some((number.parse::<usize>().ok()?, message))
    })
}

/// What the item alias of one request was, as bindgen wrote it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawItem {
    /// An lvalue reference, `T&` or `const T&`.
    LvalueReference,
    /// Anything else: a value, such as a proxy object, or an rvalue
    /// reference.
    NotAnLvalueReference,
    /// Absent from bindgen's output.
    Missing,
}

const REFERENCE_MARKER: &str = "__bindgen_marker_Reference";
const SPECIALIZATION_MARKER: &str = "__bindgen_marker_Specialization";
const CPP_NAME_MARKER: &str = "__bindgen_marker_CppName";
const CONST_MARKER: &str = "__bindgen_marker_Const";

/// The arguments of `typ` if it is the single-segment path `marker<...>`.
fn marker_arguments<'a>(typ: &'a TypePath, marker: &str) -> Option<Vec<&'a Type>> {
    if typ.qself.is_some() || typ.path.segments.len() != 1 {
        return None;
    }
    let segment = typ.path.segments.first()?;
    if segment.ident != marker {
        return None;
    }
    match &segment.arguments {
        PathArguments::AngleBracketed(args) => Some(
            args.args
                .iter()
                .filter_map(|arg| match arg {
                    GenericArgument::Type(ty) => Some(ty),
                    _ => None,
                })
                .collect(),
        ),
        _ => None,
    }
}

/// Whether `ty` is the completed specialization of `std::basic_string` which
/// `std::string` names: `char`, `std::char_traits<char>` and
/// `std::allocator<char>`, whichever inline namespace the standard library
/// keeps `basic_string` in. A `decltype` hands bindgen that specialization
/// rather than the `std::string` typedef the rest of autocxx recognises.
fn is_std_string_specialization(ty: &Type) -> bool {
    let Type::Path(typ) = ty else {
        return false;
    };
    let Some(parts) = marker_arguments(typ, SPECIALIZATION_MARKER) else {
        return false;
    };
    let [written, arguments] = parts.as_slice() else {
        return false;
    };
    let Type::Path(written) = written else {
        return false;
    };
    let in_std = written
        .path
        .segments
        .first()
        .is_some_and(|root| root.ident == "root")
        && StdKind::within_std(&QualifiedName::from_type_path(written))
            == Some(StdKind::BasicString);
    let Type::Tuple(arguments) = arguments else {
        return false;
    };
    let spellings: Option<Vec<String>> = arguments
        .elems
        .iter()
        .map(|argument| match argument {
            Type::Path(argument) => cpp_name_spelling(argument),
            _ => None,
        })
        .collect();
    in_std
        && spellings.is_some_and(|spellings| {
            StdKind::of_spelling(&format!("std::basic_string<{}>", spellings.join(", ")))
                == Some(StdKind::String)
        })
}

/// The spelling of `__bindgen_marker_CppName<T, "spelling">`.
fn cpp_name_spelling(typ: &TypePath) -> Option<String> {
    if typ.qself.is_some() || typ.path.segments.len() != 1 {
        return None;
    }
    let segment = typ.path.segments.first()?;
    if segment.ident != CPP_NAME_MARKER {
        return None;
    }
    let PathArguments::AngleBracketed(args) = &segment.arguments else {
        return None;
    };
    let mut args = args.args.iter();
    match (args.next(), args.next(), args.next()) {
        (
            Some(GenericArgument::Type(_)),
            Some(GenericArgument::Const(syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(spelling),
                ..
            }))),
            None,
        ) => Some(spelling.value()),
        _ => None,
    }
}

/// `std::string`'s typedef, which the type converter knows as
/// `cxx::CxxString`.
fn std_string() -> Type {
    syn::parse_quote! { root::std::string }
}

/// Rewrites a `std::string` element, wherever the item alias names one, to
/// the typedef autocxx recognises, under whatever `const` and reference
/// markers wrap it.
fn recognise_std_string(ty: &mut Type) {
    if is_std_string_specialization(ty) {
        *ty = std_string();
        return;
    }
    let Type::Path(typ) = ty else {
        return;
    };
    if typ.qself.is_some() || typ.path.segments.len() != 1 {
        return;
    }
    let segment = &mut typ.path.segments[0];
    if segment.ident != REFERENCE_MARKER && segment.ident != CONST_MARKER {
        return;
    }
    if let PathArguments::AngleBracketed(args) = &mut segment.arguments {
        for arg in &mut args.args {
            if let GenericArgument::Type(inner) = arg {
                match inner {
                    Type::Ptr(ptr) => recognise_std_string(&mut ptr.elem),
                    _ => recognise_std_string(inner),
                }
            }
        }
    }
}

fn root_items(module: &mut ItemMod) -> Option<&mut Vec<Item>> {
    let items = &mut module.content.as_mut()?.1;
    items.iter_mut().find_map(|item| match item {
        Item::Mod(m) if m.ident == "root" => m.content.as_mut().map(|(_, items)| items),
        _ => None,
    })
}

fn probe_alias<'a>(items: &'a mut [Item], name: &str) -> Option<&'a mut ItemType> {
    items.iter_mut().find_map(|item| match item {
        Item::Type(alias) if alias.ident == name => Some(alias),
        _ => None,
    })
}

/// Reads whether each item alias is an lvalue reference, before anything
/// converts them, and rewrites a `std::string` element to the typedef autocxx
/// recognises.
pub fn read_raw_items(module: &mut ItemMod, names: &ProbeNames) -> Vec<RawItem> {
    let request_count = names.aliases.len();
    let Some(items) = root_items(module) else {
        return vec![RawItem::Missing; request_count];
    };
    (0..request_count)
        .map(|index| {
            let Some(alias) = probe_alias(items, names.item_alias(index)) else {
                return RawItem::Missing;
            };
            let is_lvalue_reference = matches!(&*alias.ty, Type::Path(typ)
                if marker_arguments(typ, REFERENCE_MARKER).is_some());
            recognise_std_string(&mut alias.ty);
            if is_lvalue_reference {
                RawItem::LvalueReference
            } else {
                RawItem::NotAnLvalueReference
            }
        })
        .collect()
}

/// Removes the probe from the bindgen mod, which is otherwise emitted
/// verbatim.
pub fn strip_from_bindgen_mod(module: &mut ItemMod, names: &ProbeNames) {
    if names.is_empty() {
        return;
    }
    if let Some(items) = root_items(module) {
        items.retain(|item| match item {
            Item::Type(alias) => !names.is_alias(&alias.ident.to_string()),
            Item::Mod(m) => m.ident != names.detail,
            _ => true,
        });
    }
}

/// What a request's range alias resolved to.
#[derive(Debug, Clone)]
pub enum FoundRange {
    /// A type whose Rust binding iterates by itself: a `cxx::CxxVector` or an
    /// array.
    Native,
    /// The type autocxx knows by this name, at the end of any typedefs.
    Named(QualifiedName),
}

/// What the probe found for one request.
#[derive(Debug, Clone)]
pub struct Discovery {
    pub(crate) request: String,
    pub(crate) range: Result<FoundRange, ConvertErrorFromCpp>,
    /// The element type, converted, without the reference.
    pub(crate) item: Result<Type, ConvertErrorFromCpp>,
}

fn find<'a>(apis: &'a ApiVec<PodPhase>, name: &QualifiedName) -> Option<&'a Api<PodPhase>> {
    apis.iter().find(|api| api.name() == name)
}

const fn is_non_public(err: &ConvertErrorFromCpp) -> bool {
    matches!(err, ConvertErrorFromCpp::NonPublicNestedType)
}

/// The probe alias `alias`, or why it no longer stands for a type.
fn probe_target<'a>(
    apis: &'a ApiVec<PodPhase>,
    request: &str,
    alias: &str,
    range: bool,
) -> Result<(&'a Type, &'a TypedefAnalysis), ConvertErrorFromCpp> {
    let refused = |err: &ConvertErrorFromCpp| {
        if is_non_public(err) {
            ConvertErrorFromCpp::IterableNonPublic(request.to_string(), which(range))
        } else if range {
            ConvertErrorFromCpp::IterableRangeNotGenerated(
                request.to_string(),
                Box::new(err.clone()),
            )
        } else {
            ConvertErrorFromCpp::IterableElementNotGenerated(
                request.to_string(),
                Box::new(err.clone()),
            )
        }
    };
    match find(apis, &QualifiedName::new_from_cpp_name(alias)) {
        None => Err(ConvertErrorFromCpp::IterableNotFound(request.to_string())),
        Some(Api::Typedef {
            analysis:
                analysis @ TypedefAnalysis {
                    kind: TypedefKind::Type(item),
                    ..
                },
            ..
        }) => Ok((&item.ty, analysis)),
        Some(Api::OpaqueTypedef {
            reason: Some(OpaqueTypedefReason { culprit, reason }),
            ..
        }) => Err(if is_non_public(reason) {
            ConvertErrorFromCpp::IterableNonPublic(request.to_string(), which(range))
        } else if range {
            ConvertErrorFromCpp::IterableRangeUnrepresentable(
                request.to_string(),
                culprit.to_cpp_name(),
                reason.clone(),
            )
        } else {
            ConvertErrorFromCpp::IterableElementUnsupported(
                request.to_string(),
                culprit.to_cpp_name(),
            )
        }),
        Some(Api::IgnoredItem { err, .. }) => Err(refused(err)),
        Some(_) => Err(ConvertErrorFromCpp::IterableNotFound(request.to_string())),
    }
}

const fn which(range: bool) -> &'static str {
    if range {
        "range"
    } else {
        "element"
    }
}

fn is_cxx_vector(name: &QualifiedName) -> bool {
    name.segment_iter().eq(["cxx", "CxxVector"])
}

/// The type at the end of the typedefs `ty` names.
fn resolve_range(
    apis: &ApiVec<PodPhase>,
    request: &str,
    ty: &Type,
) -> Result<FoundRange, ConvertErrorFromCpp> {
    let unsupported =
        |what: String| ConvertErrorFromCpp::IterableRangeUnsupported(request.to_string(), what);
    let mut ty = ty;
    // Bounded, so that a cycle of typedefs ends.
    for _ in 0..=apis.iter().count() {
        let name = match ty {
            Type::Array(_) => return Ok(FoundRange::Native),
            Type::Path(typ) if typ.qself.is_none() => QualifiedName::from_type_path(typ),
            _ => {
                return Err(unsupported(
                    "is not a class, a typedef of one or a standard library container".into(),
                ))
            }
        };
        let Some(api) = find(apis, &name) else {
            return if is_cxx_vector(&name) {
                Ok(FoundRange::Native)
            } else {
                Err(unsupported(format!(
                    "is {}, which autocxx binds as a built-in type",
                    name.to_cpp_name()
                )))
            };
        };
        match api {
            Api::Typedef { analysis, .. } => match &analysis.kind {
                TypedefKind::Type(item) => ty = &item.ty,
                TypedefKind::Use(_) => return Ok(FoundRange::Named(name)),
            },
            Api::IgnoredItem { err, .. } if is_non_public(err) => {
                return Err(ConvertErrorFromCpp::IterableNonPublic(
                    request.to_string(),
                    "range",
                ))
            }
            Api::IgnoredItem { err, .. } => {
                return Err(ConvertErrorFromCpp::IterableRangeNotGenerated(
                    request.to_string(),
                    Box::new(err.clone()),
                ))
            }
            Api::Enum { .. } => return Err(unsupported("is an enum".into())),
            _ => return Ok(FoundRange::Named(name)),
        }
    }
    Err(unsupported("is a typedef which names itself".into()))
}

fn resolve_item(
    apis: &ApiVec<PodPhase>,
    request: &str,
    alias: &str,
    raw: RawItem,
) -> Result<Type, ConvertErrorFromCpp> {
    if raw == RawItem::NotAnLvalueReference {
        return Err(ConvertErrorFromCpp::IterableElementNotLvalue(
            request.to_string(),
        ));
    }
    let not_lvalue = || ConvertErrorFromCpp::IterableElementNotLvalue(request.to_string());
    let (ty, analysis) = probe_target(apis, request, alias, false)?;
    let element = match (&analysis.target_kind, ty) {
        (TypeKind::Reference | TypeKind::MutableReference, Type::Reference(reference)) => {
            &*reference.elem
        }
        // `T&` from a `const` range, as `Pin<&mut T>`: handed out as `&T`.
        (TypeKind::MutableReference, Type::Path(typ)) => {
            match typ.path.segments.last().map(|s| &s.arguments) {
                Some(PathArguments::AngleBracketed(args)) => match args.args.first() {
                    Some(GenericArgument::Type(Type::Reference(reference))) => &*reference.elem,
                    _ => return Err(not_lvalue()),
                },
                _ => return Err(not_lvalue()),
            }
        }
        _ => return Err(not_lvalue()),
    };
    if cv_policy::decide(
        CvPosition::IterableElement,
        CvShape::new(
            false,
            analysis.target_unwritten_volatile != UnwrittenVolatile::Nowhere,
            Object::Any,
        ),
    ) == Decision::Refuse(CvRefusal::IterableElementVolatile)
    {
        return Err(ConvertErrorFromCpp::IterableElementVolatile(
            request.to_string(),
        ));
    }
    Ok(element.clone())
}

/// What the probe found for each of `requests`, with the probe aliases taken
/// out of `apis`. Read after the typedefs are converted and those naming
/// something autocxx cannot represent are made opaque, which is when the
/// aliases name what a signature spelling the same types would.
pub fn discover(
    apis: ApiVec<PodPhase>,
    names: &ProbeNames,
    requests: &[&DirectiveSpelling],
    raw: &[RawItem],
) -> (ApiVec<PodPhase>, Vec<Discovery>) {
    if names.is_empty() {
        return (apis, Vec::new());
    }
    let discoveries = requests
        .iter()
        .enumerate()
        .map(|(index, request)| {
            let request = request.written();
            let range = probe_target(&apis, request, names.range_alias(index), true)
                .and_then(|(ty, _)| resolve_range(&apis, request, ty));
            let item = resolve_item(&apis, request, names.item_alias(index), raw[index]);
            Discovery {
                request: request.to_string(),
                range,
                item,
            }
        })
        .collect();
    let apis = apis
        .into_iter()
        .filter(|api| {
            let name = api.name();
            !(name.get_namespace().is_empty() && names.is_alias(name.get_final_item()))
                && name.get_namespace().iter().next() != Some(names.detail.as_str())
        })
        .collect();
    (apis, discoveries)
}

#[cfg(test)]
mod tests {
    use super::{failed_request, FailedAlias, ProbeFailure, ProbeNames};
    use autocxx_parser::IncludeCppConfig;
    use syn::parse_quote;

    #[test]
    fn probe_lines_name_their_request() {
        let config: IncludeCppConfig = parse_quote! {
            iterable!("A")
            iterable!("ns::B<int, char>")
        };
        let names = ProbeNames::new(&config);
        let requests: Vec<_> = config.iterable_requests().collect();
        let text = names.probe_text(&requests);
        let lines: Vec<&str> = text.lines().collect();
        let helpers = names.helpers().len();
        assert_eq!(lines.len(), helpers + 4);
        assert_eq!(
            lines[helpers],
            format!("using {} = A;", names.range_alias(0))
        );
        assert!(lines[helpers + 1].starts_with(&format!("using {} = ", names.item_alias(0))));
        assert_eq!(
            lines[helpers + 2],
            format!("using {} = ns::B<int, char>;", names.range_alias(1))
        );
        assert!(names
            .range_alias(0)
            .starts_with("autocxx_iterable_range_0_0x"));
        // No helper is reached by argument-dependent lookup.
        for line in names.helpers() {
            assert!(!line.contains("(adl_"), "{line}");
        }
        let named: IncludeCppConfig = parse_quote! {
            concrete!("Ring<int>", IntRing)
            iterable!("::IntRing")
        };
        let names = ProbeNames::new(&named);
        let requests: Vec<_> = named.iterable_requests().collect();
        let text = names.probe_text(&requests);
        assert!(
            text.contains(&format!("using {} = Ring<int>;", names.range_alias(0))),
            "{text}"
        );
        let none: IncludeCppConfig = parse_quote! { generate!("A") };
        assert_eq!(ProbeNames::new(&none).probe_text(&[]), "");
    }

    #[test]
    fn errors_map_to_requests() {
        let first = 10;
        let helpers = 12;
        let failed =
            |diagnostics: &str| failed_request(diagnostics, "example.hpp", first, helpers, 2);
        let range_1 = first + helpers + 2;
        let diagnostics = format!(
            "example.hpp:3:1: error: unrelated\n\
             example.hpp:{}:7: error: no matching function for call to 'first'\n\
             example.hpp:{range_1}:30: error: unknown type name 'Nope'\n\
             example.hpp:{}:9: error: use of undeclared identifier\n",
            range_1 - 1,
            range_1 + 1
        );
        assert_eq!(
            failed(&diagnostics),
            Some(ProbeFailure::Request(0, FailedAlias::Item))
        );
        let only_second = format!(
            "example.hpp:{}:9: error: x\nexample.hpp:{range_1}:30: error: y\n",
            range_1 + 1
        );
        assert_eq!(
            failed(&only_second),
            Some(ProbeFailure::Request(1, FailedAlias::Range))
        );
        assert_eq!(failed("example.hpp:3:1: error: x\n"), None);
        assert_eq!(
            failed(&format!("example.hpp:{}:1: error: x\n", range_1 + 2)),
            None
        );
        let warning = format!("example.hpp:{range_1}:1: warning: x\n");
        assert_eq!(failed(&warning), None);
        for path in ["/a/b/example.hpp", "C:\\a\\example.hpp"] {
            let located = format!("{path}:{range_1}:2: error: x\n");
            assert_eq!(
                failed(&located),
                Some(ProbeFailure::Request(1, FailedAlias::Range))
            );
        }
        let other_file = format!("/a/b/not_example.hpp:{range_1}:2: error: x\n");
        assert_eq!(failed(&other_file), None);
        for line in [first + 2, range_1] {
            let taken = format!(
                "example.hpp:{line}:11: error: redefinition of 'autocxx_iterable_detail_0x1' as different kind of symbol\n"
            );
            assert_eq!(failed(&taken), Some(ProbeFailure::NameTaken));
        }
    }
}
