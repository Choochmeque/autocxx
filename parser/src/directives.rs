// Copyright 2022 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use indexmap::map::IndexMap as HashMap;

use proc_macro2::Ident;
use proc_macro2::Span;
#[cfg(feature = "reproduction_case")]
use proc_macro2::TokenStream;
use std::sync::OnceLock;

#[cfg(feature = "reproduction_case")]
use quote::{quote, ToTokens};
use syn::parse::ParseStream;

use crate::borrow_source::{BorrowSource, BorrowSourceError};
use crate::callback_request::CallbackRequest;
use crate::config::AllowlistErr;
use crate::exception_request::ExceptionRequest;

#[cfg(feature = "reproduction_case")]
use crate::config::Allowlist;

use crate::config::{check_throws_request, DirectiveList};
use crate::cpp_names::{DirectiveSpelling, SpellingKind};
use crate::derives::DeriveError;
use crate::directive_names::{EXTERN_RUST_FUN, EXTERN_RUST_TYPE, SUBCLASS};
use crate::enum_style::{EnumStyle, EnumStyleError};
use crate::{AllowlistEntry, IncludeCppConfig};
use crate::{ParseResult, RustFun, RustPath};

pub struct DirectivesMap {
    pub(crate) need_hexathorpe: HashMap<String, Box<dyn Directive>>,
    pub(crate) need_exclamation: HashMap<String, Box<dyn Directive>>,
}

/// The name of the `block_functions!` directive. Written down in two places -
/// the parse table below and the confirmation table in [`crate::config`] - so
/// it is a constant rather than two literals which could drift apart.
pub const BLOCK_FUNCTIONS: &str = "block_functions";

/// The name of the `returns_borrow_from!` directive, written down in the same
/// two places as `BLOCK_FUNCTIONS` above and a constant for the same reason.
///
/// Also read by the engine, which reports a `returns_borrow_from!` nothing
/// answered to in its own words rather than the shared ones.
pub const RETURNS_BORROW_FROM: &str = "returns_borrow_from";

/// The name of the `movable!` directive, written down in the same two places
/// as `BLOCK_FUNCTIONS` above. Also read by the engine, which reports a
/// `movable!` naming no mapped class in its own words.
pub const MOVABLE: &str = "movable";

/// The name of the `exception!` directive. Also read by the engine, which
/// names the directive in what it reports about one.
pub const EXCEPTION: &str = "exception";

/// The name of the `iterable!` directive. Also read by the engine, which
/// names the directive in what it reports about one.
pub const ITERABLE: &str = "iterable";

/// The name of the `callback!` directive. Also read by the engine, which
/// names the directive in what it reports about one.
pub const CALLBACK: &str = "callback";

/// The name of the `override_inherited!` directive.
pub const OVERRIDE_INHERITED: &str = "override_inherited";

/// The name of the `enum_style!` directive. Also read by the engine, which
/// reports one naming no enum in its own words.
pub const ENUM_STYLE: &str = "enum_style";

/// The name of the `derive!` directive. Also read by the engine, which
/// reports one naming nothing in its own words.
pub const DERIVE: &str = "derive";

/// The name of the `smart_pointer!` directive. Also read by the engine, which
/// reports one naming no instantiation in its own words.
pub const SMART_POINTER: &str = "smart_pointer";

static DIRECTIVES: OnceLock<DirectivesMap> = OnceLock::new();

pub fn get_directives() -> &'static DirectivesMap {
    DIRECTIVES.get_or_init(|| {
        let mut need_hexathorpe: HashMap<String, Box<dyn Directive>> = HashMap::new();
        need_hexathorpe.insert("include".into(), Box::new(Inclusion));
        let mut need_exclamation: HashMap<String, Box<dyn Directive>> = HashMap::new();
        need_exclamation.insert("generate".into(), Box::new(Generate(false)));
        need_exclamation.insert("generate_pod".into(), Box::new(Generate(true)));
        need_exclamation.insert("generate_ns".into(), Box::new(GenerateNs));
        need_exclamation.insert("generate_all".into(), Box::new(GenerateAll));
        need_exclamation.insert("safety".into(), Box::new(Safety));
        need_exclamation.insert(
            "pod".into(),
            Box::new(StringList(
                |config| &mut config.pod_requests,
                |config| &config.pod_requests,
                SpellingKind::Pattern,
            )),
        );
        need_exclamation.insert(
            "block".into(),
            Box::new(StringList(
                |config| &mut config.blocklist,
                |config| &config.blocklist,
                SpellingKind::Name,
            )),
        );
        need_exclamation.insert(
            "opaque".into(),
            Box::new(StringList(
                |config| &mut config.opaquelist,
                |config| &config.opaquelist,
                SpellingKind::Pattern,
            )),
        );
        need_exclamation.insert(
            "block_constructors".into(),
            Box::new(StringList(
                |config| &mut config.constructor_blocklist,
                |config| &config.constructor_blocklist,
                SpellingKind::Name,
            )),
        );
        need_exclamation.insert(
            BLOCK_FUNCTIONS.into(),
            Box::new(StringList(
                |config| &mut config.function_blocklist,
                |config| &config.function_blocklist,
                SpellingKind::Name,
            )),
        );
        need_exclamation.insert(
            "instantiable".into(),
            Box::new(StringList(
                |config| &mut config.instantiable,
                |config| &config.instantiable,
                SpellingKind::Name,
            )),
        );
        need_exclamation.insert(
            SMART_POINTER.into(),
            Box::new(StringList(
                |config| &mut config.smart_pointers,
                |config| &config.smart_pointers,
                SpellingKind::Name,
            )),
        );
        need_exclamation.insert("throws".into(), Box::new(Throws));
        need_exclamation.insert(
            MOVABLE.into(),
            Box::new(StringList(
                |config| &mut config.movable.0,
                |config| &config.movable.0,
                SpellingKind::Name,
            )),
        );
        need_exclamation.insert(EXCEPTION.into(), Box::new(ExceptionDirective));
        need_exclamation.insert(ITERABLE.into(), Box::new(IterableDirective));
        need_exclamation.insert(
            "parse_only".into(),
            Box::new(BoolFlag(
                |config| &mut config.parse_only,
                |config| &config.parse_only,
            )),
        );
        need_exclamation.insert(
            "exclude_impls".into(),
            Box::new(BoolFlag(
                |config| &mut config.exclude_impls,
                |config| &config.exclude_impls,
            )),
        );
        need_exclamation.insert(
            "exclude_utilities".into(),
            Box::new(BoolFlag(
                |config| &mut config.exclude_utilities,
                |config| &config.exclude_utilities,
            )),
        );
        need_exclamation.insert(
            "pretty".into(),
            Box::new(BoolFlag(
                |config| &mut config.prettify,
                |config| &config.prettify,
            )),
        );
        need_exclamation.insert(
            RETURNS_BORROW_FROM.into(),
            Box::new(ReturnsBorrowFromDirective),
        );
        need_exclamation.insert(CALLBACK.into(), Box::new(CallbackDirective));
        need_exclamation.insert(
            OVERRIDE_INHERITED.into(),
            Box::new(OverrideInheritedDirective),
        );
        need_exclamation.insert("name".into(), Box::new(ModName));
        need_exclamation.insert("concrete".into(), Box::new(Concrete));
        need_exclamation.insert("rust_type".into(), Box::new(RustType { output: false }));
        need_exclamation.insert(EXTERN_RUST_TYPE.into(), Box::new(RustType { output: true }));
        need_exclamation.insert(SUBCLASS.into(), Box::new(Subclass));
        need_exclamation.insert(EXTERN_RUST_FUN.into(), Box::new(ExternRustFun));
        need_exclamation.insert(
            "extern_cpp_type".into(),
            Box::new(ExternCppType { opaque: false }),
        );
        need_exclamation.insert(
            "extern_cpp_opaque_type".into(),
            Box::new(ExternCppType { opaque: true }),
        );
        need_exclamation.insert(ENUM_STYLE.into(), Box::new(EnumStyleDirective));
        need_exclamation.insert(DERIVE.into(), Box::new(DeriveDirective));

        DirectivesMap {
            need_hexathorpe,
            need_exclamation,
        }
    })
}

/// Trait for handling an `include_cpp!` configuration directive.
pub trait Directive: Send + Sync {
    fn parse(
        &self,
        args: ParseStream,
        config: &mut IncludeCppConfig,
        span: &Span,
    ) -> ParseResult<()>;

    #[cfg(feature = "reproduction_case")]
    fn output<'a>(
        &self,
        config: &'a IncludeCppConfig,
    ) -> Box<dyn Iterator<Item = TokenStream> + 'a>;
}

struct Inclusion;

impl Directive for Inclusion {
    fn parse(
        &self,
        args: ParseStream,
        config: &mut IncludeCppConfig,
        _span: &Span,
    ) -> ParseResult<()> {
        let hdr: syn::LitStr = args.parse()?;
        config.inclusions.push(hdr.value());
        Ok(())
    }

    #[cfg(feature = "reproduction_case")]
    fn output<'a>(
        &self,
        config: &'a IncludeCppConfig,
    ) -> Box<dyn Iterator<Item = TokenStream> + 'a> {
        Box::new(config.inclusions.iter().map(|val| quote! { #val }))
    }
}

/// Directive for either `generate!` (false) or `generate_pod!` (true).
struct Generate(bool);

impl Directive for Generate {
    fn parse(
        &self,
        args: ParseStream,
        config: &mut IncludeCppConfig,
        span: &Span,
    ) -> ParseResult<()> {
        let generate = DirectiveSpelling::parse_as(&args.parse()?, SpellingKind::Pattern)?;
        if self.0 {
            config.pod_requests.push(generate.clone());
        }
        config
            .allowlist
            .push(AllowlistEntry::Item(generate))
            .map_err(|e| allowlist_err_to_syn_err(&e, span))?;
        Ok(())
    }

    #[cfg(feature = "reproduction_case")]
    fn output<'a>(
        &self,
        config: &'a IncludeCppConfig,
    ) -> Box<dyn Iterator<Item = TokenStream> + 'a> {
        match &config.allowlist {
            Allowlist::Specific(items) if !self.0 => Box::new(
                items
                    .iter()
                    .filter_map(|i| match i {
                        AllowlistEntry::Item(s) => Some(s.written()),
                        AllowlistEntry::Namespace(_) => None,
                    })
                    .map(|s| quote! { #s }),
            ),
            Allowlist::Unspecified(_) => panic!("Allowlist mode not yet determined"),
            _ => Box::new(std::iter::empty()),
        }
    }
}

struct GenerateNs;

impl Directive for GenerateNs {
    fn parse(
        &self,
        args: ParseStream,
        config: &mut IncludeCppConfig,
        span: &Span,
    ) -> ParseResult<()> {
        let generate = DirectiveSpelling::parse_as(&args.parse()?, SpellingKind::Pattern)?;
        config
            .allowlist
            .push(AllowlistEntry::Namespace(generate))
            .map_err(|e| allowlist_err_to_syn_err(&e, span))?;
        Ok(())
    }

    #[cfg(feature = "reproduction_case")]
    fn output<'a>(
        &self,
        config: &'a IncludeCppConfig,
    ) -> Box<dyn Iterator<Item = TokenStream> + 'a> {
        match &config.allowlist {
            Allowlist::Specific(items) => Box::new(
                items
                    .iter()
                    .filter_map(|i| match i {
                        AllowlistEntry::Namespace(s) => Some(s.written()),
                        AllowlistEntry::Item(_) => None,
                    })
                    .map(|s| quote! { #s }),
            ),
            Allowlist::Unspecified(_) => panic!("Allowlist mode not yet determined"),
            Allowlist::All => Box::new(std::iter::empty()),
        }
    }
}

struct GenerateAll;

impl Directive for GenerateAll {
    fn parse(
        &self,
        _args: ParseStream,
        config: &mut IncludeCppConfig,
        span: &Span,
    ) -> ParseResult<()> {
        config
            .allowlist
            .set_all()
            .map_err(|e| allowlist_err_to_syn_err(&e, span))?;
        Ok(())
    }

    #[cfg(feature = "reproduction_case")]
    fn output<'a>(
        &self,
        config: &'a IncludeCppConfig,
    ) -> Box<dyn Iterator<Item = TokenStream> + 'a> {
        match &config.allowlist {
            Allowlist::All => Box::new(std::iter::once(TokenStream::new())),
            Allowlist::Unspecified(_) => panic!("Allowlist mode not yet determined"),
            Allowlist::Specific(_) => Box::new(std::iter::empty()),
        }
    }
}

struct Safety;

impl Directive for Safety {
    fn parse(
        &self,
        args: ParseStream,
        config: &mut IncludeCppConfig,
        _ident_span: &Span,
    ) -> ParseResult<()> {
        config.unsafe_policy = args.parse()?;
        Ok(())
    }

    #[cfg(feature = "reproduction_case")]
    fn output<'a>(
        &self,
        config: &'a IncludeCppConfig,
    ) -> Box<dyn Iterator<Item = TokenStream> + 'a> {
        let policy = &config.unsafe_policy;
        match config.unsafe_policy {
            crate::UnsafePolicy::AllFunctionsUnsafe => Box::new(std::iter::empty()),
            _ => Box::new(std::iter::once(policy.to_token_stream())),
        }
    }
}

fn allowlist_err_to_syn_err(err: &AllowlistErr, span: &Span) -> syn::Error {
    syn::Error::new(*span, format!("{err}"))
}

/// A directive taking one string per invocation, accumulated into one of the
/// config's [`DirectiveList`]s.
struct StringList<SET, GET>(SET, GET, SpellingKind)
where
    SET: Fn(&mut IncludeCppConfig) -> &mut DirectiveList,
    GET: Fn(&IncludeCppConfig) -> &DirectiveList;

impl<SET, GET> Directive for StringList<SET, GET>
where
    SET: Fn(&mut IncludeCppConfig) -> &mut DirectiveList + Sync + Send,
    GET: Fn(&IncludeCppConfig) -> &DirectiveList + Sync + Send,
{
    fn parse(
        &self,
        args: ParseStream,
        config: &mut IncludeCppConfig,
        _ident_span: &Span,
    ) -> ParseResult<()> {
        self.0(config).push(DirectiveSpelling::parse_as(&args.parse()?, self.2)?);
        Ok(())
    }

    #[cfg(feature = "reproduction_case")]
    fn output<'a>(
        &self,
        config: &'a IncludeCppConfig,
    ) -> Box<dyn Iterator<Item = TokenStream> + 'a> {
        Box::new(
            self.1(config)
                .as_written()
                .map(DirectiveSpelling::written)
                .map(|val| {
                    quote! {
                        #val
                    }
                }),
        )
    }
}

/// `exception!`, which is a [`StringList`] except that it refuses what
/// cannot name a type it registers.
struct ExceptionDirective;

impl Directive for ExceptionDirective {
    fn parse(
        &self,
        args: ParseStream,
        config: &mut IncludeCppConfig,
        _ident_span: &Span,
    ) -> ParseResult<()> {
        let val: syn::LitStr = args.parse()?;
        let request = DirectiveSpelling::parse(&val)?;
        ExceptionRequest::new(&request).map_err(|message| syn::Error::new(val.span(), message))?;
        config.exception_classes.0.push(request);
        Ok(())
    }

    #[cfg(feature = "reproduction_case")]
    fn output<'a>(
        &self,
        config: &'a IncludeCppConfig,
    ) -> Box<dyn Iterator<Item = TokenStream> + 'a> {
        Box::new(
            config
                .exception_classes
                .0
                .as_written()
                .map(DirectiveSpelling::written)
                .map(|val| {
                    quote! {
                        #val
                    }
                }),
        )
    }
}

/// `iterable!`, which is a [`StringList`] except that it refuses what cannot
/// be a C++ type written on one line of a header.
struct IterableDirective;

impl Directive for IterableDirective {
    fn parse(
        &self,
        args: ParseStream,
        config: &mut IncludeCppConfig,
        _ident_span: &Span,
    ) -> ParseResult<()> {
        let val: syn::LitStr = args.parse()?;
        let request = DirectiveSpelling::parse(&val)?;
        check_iterable_request(request.written())
            .map_err(|message| syn::Error::new(val.span(), message))?;
        config.iterables.0.push(request);
        Ok(())
    }

    #[cfg(feature = "reproduction_case")]
    fn output<'a>(
        &self,
        config: &'a IncludeCppConfig,
    ) -> Box<dyn Iterator<Item = TokenStream> + 'a> {
        Box::new(
            config
                .iterables
                .0
                .as_written()
                .map(DirectiveSpelling::written)
                .map(|val| {
                    quote! {
                        #val
                    }
                }),
        )
    }
}

/// A character which ends a declaration, opens a comment or a string, or
/// starts a preprocessor line: no type pasted into the header bindgen parses
/// may hold one. Whitespace is spacing, whichever.
fn char_outside_a_type(text: &str) -> Option<char> {
    text.chars().find(|c| {
        c.is_control() && !c.is_whitespace()
            || matches!(c, ';' | '{' | '}' | '#' | '"' | '\'' | '\\' | '/')
    })
}

/// The request is pasted into the header bindgen parses as a type.
fn check_iterable_request(request: &str) -> Result<(), String> {
    if request.trim().is_empty() {
        return Err("iterable! names a C++ type, such as iterable!(\"ns::Inventory\")".into());
    }
    if let Some(c) = char_outside_a_type(request) {
        return Err(format!(
            "iterable! names a C++ type, as C++ would write it at global scope, and {c:?} has no place in one"
        ));
    }
    Ok(())
}

/// The name becomes the identifier of the type in the bridge, so each segment
/// between `::`s has to be one. An instantiation of a class template as C++
/// spells it is taken too, which the engine resolves.
fn check_extern_cpp_type_name(directive: &str, spelling: &DirectiveSpelling) -> Result<(), String> {
    let is_identifier = |segment: &str| {
        syn::parse::Parser::parse_str(<syn::Ident as syn::ext::IdentExt>::parse_any, segment)
            .is_ok()
    };
    let (cpp, name) = (spelling.cpp(), spelling.written());
    if cpp.split("::").all(is_identifier) {
        return Ok(());
    }
    if cpp.contains('<') {
        match char_outside_a_type(cpp) {
            None => Ok(()),
            Some(c) => Err(format!(
                "{directive}!(\"{name}\") names an instantiation of a class template as C++ would write it at global scope, and {c:?} has no place in one"
            )),
        }
    } else {
        Err(format!(
            "{directive}!(\"{name}\") is not a name {directive}! can take. {directive}! takes a C++ type by its name, qualified with `::` where it is declared in a namespace or class, such as {directive}!(\"ns::Widget\", crate::base::ns::Widget)"
        ))
    }
}

/// `throws!`, which is a [`StringList`] except that it refuses a `*` anywhere
/// it would not be read as a wildcard.
struct Throws;

impl Directive for Throws {
    fn parse(
        &self,
        args: ParseStream,
        config: &mut IncludeCppConfig,
        _ident_span: &Span,
    ) -> ParseResult<()> {
        let val: syn::LitStr = args.parse()?;
        let request = DirectiveSpelling::parse(&val)?;
        check_throws_request(&request).map_err(|msg| syn::Error::new(val.span(), msg))?;
        config.throws_list.push(request);
        Ok(())
    }

    #[cfg(feature = "reproduction_case")]
    fn output<'a>(
        &self,
        config: &'a IncludeCppConfig,
    ) -> Box<dyn Iterator<Item = TokenStream> + 'a> {
        Box::new(
            config
                .throws_list
                .as_written()
                .map(DirectiveSpelling::written)
                .map(|val| {
                    quote! {
                        #val
                    }
                }),
        )
    }
}

struct BoolFlag<SET, GET>(SET, GET)
where
    SET: Fn(&mut IncludeCppConfig) -> &mut bool,
    GET: Fn(&IncludeCppConfig) -> &bool;

impl<SET, GET> Directive for BoolFlag<SET, GET>
where
    SET: Fn(&mut IncludeCppConfig) -> &mut bool + Sync + Send,
    GET: Fn(&IncludeCppConfig) -> &bool + Sync + Send,
{
    fn parse(
        &self,
        _args: ParseStream,
        config: &mut IncludeCppConfig,
        _ident_span: &Span,
    ) -> ParseResult<()> {
        *self.0(config) = true;
        Ok(())
    }

    #[cfg(feature = "reproduction_case")]
    fn output<'a>(
        &self,
        config: &'a IncludeCppConfig,
    ) -> Box<dyn Iterator<Item = TokenStream> + 'a> {
        if *self.1(config) {
            Box::new(std::iter::once(quote! {}))
        } else {
            Box::new(std::iter::empty())
        }
    }
}

struct ModName;

impl Directive for ModName {
    fn parse(
        &self,
        args: ParseStream,
        config: &mut IncludeCppConfig,
        _ident_span: &Span,
    ) -> ParseResult<()> {
        let id: Ident = args.parse()?;
        config.mod_name = Some(id);
        Ok(())
    }

    #[cfg(feature = "reproduction_case")]
    fn output<'a>(
        &self,
        config: &'a IncludeCppConfig,
    ) -> Box<dyn Iterator<Item = TokenStream> + 'a> {
        match &config.mod_name {
            None => Box::new(std::iter::empty()),
            Some(id) => Box::new(std::iter::once(quote! { #id })),
        }
    }
}

struct Concrete;

impl Directive for Concrete {
    fn parse(
        &self,
        args: ParseStream,
        config: &mut IncludeCppConfig,
        _ident_span: &Span,
    ) -> ParseResult<()> {
        let definition: syn::LitStr = args.parse()?;
        let spelling = DirectiveSpelling::parse(&definition)?;
        args.parse::<syn::token::Comma>()?;
        let rust_id: syn::Ident = args.parse()?;
        let text = spelling.written();
        if let Some((earlier_text, earlier)) = config.concretes.get_spelled(spelling.cpp()) {
            return Err(syn::Error::new(
                definition.span(),
                format!(
                    "concrete!(\"{text}\", {rust_id}) names the same C++ type as concrete!(\"{earlier_text}\", {earlier}): one type takes one name"
                ),
            ));
        }
        if let Some((earlier, _)) = config.concretes.iter().find(|(_, id)| **id == rust_id) {
            return Err(syn::Error::new(
                rust_id.span(),
                format!(
                    "concrete!(\"{text}\", {rust_id}) gives {rust_id} to a second type: concrete!(\"{earlier}\", {rust_id}) has it already"
                ),
            ));
        }
        config.concretes.insert(spelling, rust_id);
        Ok(())
    }

    #[cfg(feature = "reproduction_case")]
    fn output<'a>(
        &self,
        config: &'a IncludeCppConfig,
    ) -> Box<dyn Iterator<Item = TokenStream> + 'a> {
        Box::new(config.concretes.iter().map(|(k, v)| {
            let k = k.written();
            quote! {
                #k,#v
            }
        }))
    }
}

struct RustType {
    #[allow(dead_code)]
    output: bool,
}

impl Directive for RustType {
    fn parse(
        &self,
        args: ParseStream,
        config: &mut IncludeCppConfig,
        _ident_span: &Span,
    ) -> ParseResult<()> {
        // A path, not a bare identifier: a discovered type is recorded by the
        // path from which the block's own mod can reach it.
        config.rust_types.push(args.parse::<RustPath>()?);
        Ok(())
    }

    #[cfg(feature = "reproduction_case")]
    fn output<'a>(
        &self,
        config: &'a IncludeCppConfig,
    ) -> Box<dyn Iterator<Item = TokenStream> + 'a> {
        if self.output {
            Box::new(config.rust_types.iter().map(ToTokens::to_token_stream))
        } else {
            Box::new(std::iter::empty())
        }
    }
}

struct Subclass;

impl Directive for Subclass {
    fn parse(
        &self,
        args: ParseStream,
        config: &mut IncludeCppConfig,
        _ident_span: &Span,
    ) -> ParseResult<()> {
        let superclass = DirectiveSpelling::parse(&args.parse()?)?;
        args.parse::<syn::token::Comma>()?;
        let subclass: syn::Ident = args.parse()?;
        let sync = if args.parse::<Option<syn::token::Comma>>()?.is_some() {
            let mode: syn::Ident = args.parse()?;
            if mode != "sync" {
                return Err(syn::Error::new(
                    mode.span(),
                    "the third argument of subclass! can only be sync",
                ));
            }
            true
        } else {
            false
        };
        config.subclasses.push(crate::config::Subclass {
            superclass,
            subclass,
            sync,
        });
        Ok(())
    }

    #[cfg(feature = "reproduction_case")]
    fn output<'a>(
        &self,
        config: &'a IncludeCppConfig,
    ) -> Box<dyn Iterator<Item = TokenStream> + 'a> {
        Box::new(config.subclasses.iter().map(|sc| {
            let superclass = sc.superclass.written();
            let subclass = &sc.subclass;
            let sync = sc.sync.then(|| quote! { , sync });
            quote! {
                #superclass,#subclass #sync
            }
        }))
    }
}

struct ExternRustFun;

impl Directive for ExternRustFun {
    fn parse(
        &self,
        args: ParseStream,
        config: &mut IncludeCppConfig,
        _ident_span: &Span,
    ) -> ParseResult<()> {
        let path: RustPath = args.parse()?;
        args.parse::<syn::token::Comma>()?;
        let sig: syn::Signature = args.parse()?;
        config.extern_rust_funs.push(RustFun {
            path,
            sig,
            has_receiver: false,
        });
        Ok(())
    }

    #[cfg(feature = "reproduction_case")]
    fn output<'a>(
        &self,
        config: &'a IncludeCppConfig,
    ) -> Box<dyn Iterator<Item = TokenStream> + 'a> {
        Box::new(config.extern_rust_funs.iter().map(|erf| {
            let p = &erf.path;
            let s = &erf.sig;
            quote! { #p,#s }
        }))
    }
}

struct ExternCppType {
    opaque: bool,
}

impl Directive for ExternCppType {
    fn parse(
        &self,
        args: ParseStream,
        config: &mut IncludeCppConfig,
        _ident_span: &Span,
    ) -> ParseResult<()> {
        let definition: syn::LitStr = args.parse()?;
        let spelling = DirectiveSpelling::parse(&definition)?;
        let directive = if self.opaque {
            "extern_cpp_opaque_type"
        } else {
            "extern_cpp_type"
        };
        check_extern_cpp_type_name(directive, &spelling)
            .map_err(|message| syn::Error::new(definition.span(), message))?;
        args.parse::<syn::token::Comma>()?;
        let rust_path: syn::TypePath = args.parse()?;
        config.externs.insert(
            spelling,
            crate::config::ExternCppType {
                rust_path,
                opaque: self.opaque,
            },
        );
        Ok(())
    }

    #[cfg(feature = "reproduction_case")]
    fn output<'a>(
        &self,
        config: &'a IncludeCppConfig,
    ) -> Box<dyn Iterator<Item = TokenStream> + 'a> {
        let opaque_needed = self.opaque;
        Box::new(
            config
                .externs
                .iter()
                .filter_map(move |(definition, details)| {
                    if details.opaque == opaque_needed {
                        let definition = definition.written();
                        let rust_path = &details.rust_path;
                        Some(quote! {
                            #definition, #rust_path
                        })
                    } else {
                        None
                    }
                }),
        )
    }
}

/// `enum_style!(BitfieldEnum, "Flags", "MoreFlags")` - ask `bindgen` to render
/// the named C++ enums in something other than `autocxx`'s default style.
struct EnumStyleDirective;

impl Directive for EnumStyleDirective {
    fn parse(
        &self,
        args: ParseStream,
        config: &mut IncludeCppConfig,
        _ident_span: &Span,
    ) -> ParseResult<()> {
        let style: EnumStyle = args.parse()?;
        args.parse::<syn::token::Comma>()?;
        let names: syn::punctuated::Punctuated<syn::LitStr, syn::token::Comma> =
            syn::punctuated::Punctuated::parse_separated_nonempty(args)?;
        for name in names {
            // Asking for two different styles for one enum can only ever have
            // been a mistake: `bindgen` would silently honour whichever call
            // we happened to make last.
            match config
                .enum_styles
                .insert(DirectiveSpelling::parse(&name)?, style)
            {
                Ok(()) => {}
                Err(EnumStyleError::Conflict(previous)) => {
                    return Err(syn::Error::new(
                        name.span(),
                        format!(
                            "enum {} was already given the style {}, so it can't also be {}",
                            name.value(),
                            previous.as_str(),
                            style.as_str()
                        ),
                    ))
                }
                Err(EnumStyleError::NotAPlainName) => {
                    return Err(syn::Error::new(
                        name.span(),
                        format!(
                            "{:?} is not a plain enum name; name the enum here \
                             exactly as you would in generate!",
                            name.value()
                        ),
                    ))
                }
            }
        }
        Ok(())
    }

    #[cfg(feature = "reproduction_case")]
    fn output<'a>(
        &self,
        config: &'a IncludeCppConfig,
    ) -> Box<dyn Iterator<Item = TokenStream> + 'a> {
        // One directive per enum, which re-parses to the same map as whatever
        // grouping the user originally wrote.
        Box::new(config.enum_styles.spellings().map(|(name, style)| {
            let name = name.written();
            quote! {
                #style, #name
            }
        }))
    }
}

/// `derive!("Type", "Debug", "PartialEq")` - put extra `#[derive(..)]` traits
/// on the Rust type `autocxx` generates for a C++ one.
struct DeriveDirective;

impl Directive for DeriveDirective {
    fn parse(
        &self,
        args: ParseStream,
        config: &mut IncludeCppConfig,
        _ident_span: &Span,
    ) -> ParseResult<()> {
        let cpp_name: syn::LitStr = args.parse()?;
        let spelling = DirectiveSpelling::parse(&cpp_name)?;
        args.parse::<syn::token::Comma>()?;
        let traits: syn::punctuated::Punctuated<syn::LitStr, syn::token::Comma> =
            syn::punctuated::Punctuated::parse_separated_nonempty(args)?;
        for trait_name in traits {
            // The trait ends up written into the generated code, so it has to
            // be something Rust could name there. Settle that now, where we
            // can point at the string the user wrote.
            let trait_path = syn::parse_str::<syn::Path>(&trait_name.value()).map_err(|_| {
                syn::Error::new(
                    trait_name.span(),
                    format!(
                        "{:?} is not the name of a trait; write it as you would \
                         inside #[derive(..)]",
                        trait_name.value()
                    ),
                )
            })?;
            match config.derives.insert(spelling.clone(), trait_path) {
                Ok(()) => {}
                Err(DeriveError::NotAPlainName) => {
                    return Err(syn::Error::new(
                        cpp_name.span(),
                        format!(
                            "{:?} is not a plain type name; name the type here \
                             exactly as you would in generate!",
                            cpp_name.value()
                        ),
                    ))
                }
                Err(DeriveError::Duplicate) => {
                    return Err(syn::Error::new(
                        trait_name.span(),
                        format!(
                            "{} was already asked to derive {}",
                            cpp_name.value(),
                            trait_name.value()
                        ),
                    ))
                }
            }
        }
        Ok(())
    }

    #[cfg(feature = "reproduction_case")]
    fn output<'a>(
        &self,
        config: &'a IncludeCppConfig,
    ) -> Box<dyn Iterator<Item = TokenStream> + 'a> {
        // One directive per type, which re-parses to the same map as whatever
        // grouping the user originally wrote.
        Box::new(config.derives.iter().map(|(cpp_name, traits)| {
            let cpp_name = cpp_name.written();
            // Back into the string literals the directive reads, so that the
            // reproduction case re-parses to the same map.
            let traits = traits
                .iter()
                .map(|path| path.to_token_stream().to_string())
                .collect::<Vec<_>>();
            quote! {
                #cpp_name, #(#traits),*
            }
        }))
    }
}

/// `returns_borrow_from!("ns::C::set", "self")` - promise that the reference
/// this C++ function returns points into the named parameter, so that autocxx
/// can give the returned Rust reference that parameter's lifetime.
struct ReturnsBorrowFromDirective;

impl Directive for ReturnsBorrowFromDirective {
    fn parse(
        &self,
        args: ParseStream,
        config: &mut IncludeCppConfig,
        _ident_span: &Span,
    ) -> ParseResult<()> {
        let function: syn::LitStr = args.parse()?;
        let spelling = DirectiveSpelling::parse(&function)?;
        args.parse::<syn::token::Comma>()?;
        let source: syn::LitStr = args.parse()?;
        // The parameter is read here, where the string the user wrote still
        // has a span to point at.
        let parsed = BorrowSource::parse(&source.value()).map_err(|err| {
            syn::Error::new(
                source.span(),
                match err {
                    BorrowSourceError::NotAParameter => format!(
                        "{:?} is not a parameter; name the parameter as C++ declares it, \
                         \"self\" for the object a method is called on, or \"#0\" for the \
                         first declared parameter by position",
                        source.value()
                    ),
                    BorrowSourceError::NotAPosition => format!(
                        "{:?} is not a parameter position; a position counts from zero \
                         across the declared parameters, so the first one is \"#0\"",
                        source.value()
                    ),
                },
            )
        })?;
        config
            .returns_borrow_from
            .push(spelling, parsed)
            .map_err(|previous| {
                syn::Error::new(
                    source.span(),
                    format!(
                        "{} was already promised to return a borrow from {}, so it \
                         can't also borrow from {}",
                        function.value(),
                        previous,
                        source.value()
                    ),
                )
            })?;
        Ok(())
    }

    #[cfg(feature = "reproduction_case")]
    fn output<'a>(
        &self,
        config: &'a IncludeCppConfig,
    ) -> Box<dyn Iterator<Item = TokenStream> + 'a> {
        Box::new(config.returns_borrow_from.iter().map(|(function, source)| {
            let source = source.to_string();
            quote! {
                #function, #source
            }
        }))
    }
}

/// `override_inherited!("ns::Derived", "method")` - let Rust subclasses of
/// `ns::Derived` override the virtual method of that name it inherits.
struct OverrideInheritedDirective;

impl Directive for OverrideInheritedDirective {
    fn parse(
        &self,
        args: ParseStream,
        config: &mut IncludeCppConfig,
        _ident_span: &Span,
    ) -> ParseResult<()> {
        let superclass: syn::LitStr = args.parse()?;
        args.parse::<syn::token::Comma>()?;
        let method: syn::LitStr = args.parse()?;
        if superclass.value().trim().is_empty() {
            return Err(syn::Error::new(
                superclass.span(),
                "override_inherited! names first the class a subclass! directive names, \
                 such as override_inherited!(\"ns::Derived\", \"method\")",
            ));
        }
        let method_name = method.value();
        if method_name.trim().is_empty() || method_name.contains("::") {
            return Err(syn::Error::new(
                method.span(),
                "override_inherited! names second the method as C++ declares it, without \
                 its class, such as override_inherited!(\"ns::Derived\", \"method\")",
            ));
        }
        let superclass = DirectiveSpelling::parse(&superclass)?;
        let method = DirectiveSpelling::parse(&method)?;
        if !config
            .override_inherited
            .0
            .iter()
            .any(|(held, held_method)| {
                held.cpp() == superclass.cpp() && held_method.cpp() == method.cpp()
            })
        {
            config.override_inherited.0.push((superclass, method));
        }
        Ok(())
    }

    #[cfg(feature = "reproduction_case")]
    fn output<'a>(
        &self,
        config: &'a IncludeCppConfig,
    ) -> Box<dyn Iterator<Item = TokenStream> + 'a> {
        Box::new(
            config
                .override_inherited_requests()
                .map(|(superclass, method)| {
                    let (superclass, method) = (superclass.written(), method.written());
                    quote! { #superclass, #method }
                }),
        )
    }
}

/// `callback!("ns::subscribe", scope = call)` - pair a function pointer
/// parameter with the `void*` C++ hands back to it, so that Rust passes one
/// closure for the two. See the `callback!` documentation in the `autocxx`
/// crate.
struct CallbackDirective;

impl Directive for CallbackDirective {
    fn parse(
        &self,
        args: ParseStream,
        config: &mut IncludeCppConfig,
        ident_span: &Span,
    ) -> ParseResult<()> {
        let function: syn::LitStr = args.parse()?;
        let spelling = DirectiveSpelling::parse(&function)?;
        let request = CallbackRequest::parse(args, *ident_span)?;
        config.callbacks.push(spelling, request).map_err(|_| {
            syn::Error::new(
                function.span(),
                format!(
                    "callback!({:?}) is written twice, saying different things",
                    function.value()
                ),
            )
        })
    }

    #[cfg(feature = "reproduction_case")]
    fn output<'a>(
        &self,
        config: &'a IncludeCppConfig,
    ) -> Box<dyn Iterator<Item = TokenStream> + 'a> {
        Box::new(config.callbacks.iter().map(|(function, request)| {
            let function = function.written();
            let rest = request.to_tokens();
            quote! {
                #function #rest
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::{check_extern_cpp_type_name, get_directives, DirectiveSpelling, EnumStyle};

    /// `name` as a directive gives it, checked as `directive!` checks it.
    fn check_name(directive: &str, name: &str) -> Result<(), String> {
        let spelling = DirectiveSpelling::new(name.to_string()).expect("a spelling the rule takes");
        check_extern_cpp_type_name(directive, &spelling)
    }

    /// The dictionary the weekly fuzz job runs with. Its header promises it
    /// lists every directive, and a directive missing from it costs the
    /// mutator the bytes of the keyword before it can reach the parse code
    /// behind it.
    const DICT: &str = include_str!("../fuzz/parse_include_cpp.dict");

    /// The dictionary's live entries only: comment lines dropped, so a
    /// commented-out entry cannot satisfy either test below.
    fn dict_entries() -> String {
        DICT.lines()
            .filter(|line| !line.trim_start().starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn fuzz_dictionary_lists_every_directive() {
        let entries = dict_entries();
        let directives = get_directives();
        for name in directives.need_exclamation.keys() {
            // The opening quote pins the match to the start of a dictionary
            // value, so `rust_type` is not satisfied by `extern_rust_type`.
            assert!(
                entries.contains(&format!("\"{name}!(")),
                "parse_include_cpp.dict is missing {name}!"
            );
        }
        for name in directives.need_hexathorpe.keys() {
            assert!(
                entries.contains(&format!("\"#{name} ")),
                "parse_include_cpp.dict is missing #{name}"
            );
        }
    }

    #[test]
    fn fuzz_dictionary_lists_every_enum_style() {
        let entries = dict_entries();
        for style in EnumStyle::all() {
            assert!(
                entries.contains(style.as_str()),
                "parse_include_cpp.dict is missing the {} enum style",
                style.as_str()
            );
        }
    }

    #[test]
    fn fuzz_dictionary_lists_every_callback_scope() {
        let entries = dict_entries();
        for scope in crate::CallbackScope::all() {
            assert!(
                entries.contains(&format!("scope = {scope}")),
                "parse_include_cpp.dict is missing the {scope} callback scope"
            );
        }
    }

    #[test]
    fn extern_cpp_type_takes_qualified_names() {
        for name in [
            "A",
            "b::B",
            "::A",
            "ns::Outer::Inner",
            "_x9",
            "a\u{b7}b",
            "type",
        ] {
            assert_eq!(check_name("extern_cpp_type", name), Ok(()));
        }
    }

    #[test]
    fn extern_cpp_type_takes_template_arguments() {
        for name in [
            "Interval<int>",
            "std::set<Item, std::less<Item>>",
            "ns::Pair<A*, const B>",
        ] {
            assert_eq!(check_name("extern_cpp_type", name), Ok(()));
        }
        let err = check_name("extern_cpp_type", "Interval<int>;").expect_err("a `;`");
        assert!(err.ends_with("';' has no place in one"), "{err}");
        assert_eq!(
            check_name("extern_cpp_opaque_type", "Interval<int>"),
            Ok(())
        );
    }

    #[test]
    fn concrete_refuses_a_second_name_or_a_reused_one() {
        use crate::IncludeCppConfig;
        let same_text = syn::parse_str::<IncludeCppConfig>(
            r#"concrete!("Interval<int>", A) concrete!("Interval<int>", B)"#,
        )
        .err()
        .unwrap()
        .to_string();
        assert_eq!(
            same_text,
            "concrete!(\"Interval<int>\", B) names the same C++ type as concrete!(\"Interval<int>\", A): one type takes one name"
        );
        let same_name = syn::parse_str::<IncludeCppConfig>(
            r#"concrete!("Interval<int>", A) concrete!("Interval<long>", A)"#,
        )
        .err()
        .unwrap()
        .to_string();
        assert_eq!(
            same_name,
            "concrete!(\"Interval<long>\", A) gives A to a second type: concrete!(\"Interval<int>\", A) has it already"
        );
    }

    #[test]
    fn extern_cpp_type_refuses_other_spellings() {
        for name in ["", "ns::", "unsigned int", "A*", "9a", "a\u{b2}"] {
            let err = check_name("extern_cpp_opaque_type", name).expect_err(name);
            assert!(
                err.starts_with(&format!(
                    "extern_cpp_opaque_type!(\"{name}\") is not a name extern_cpp_opaque_type! can take"
                )),
                "{err}"
            );
        }
    }
}
