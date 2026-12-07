// Copyright 2020 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

#![forbid(unsafe_code)]

mod borrow_source;
mod callback_request;
mod config;
mod cpp_names;
mod derives;
mod directives;
mod enum_style;
mod exception_request;
pub mod file_locations;
mod multi_bindings;
mod path;
mod stable_hash;
mod subclass_attrs;

pub use borrow_source::BorrowSource;
pub use callback_request::{CallbackRequest, CallbackScope};
pub use config::{
    name_matches_directive, AllowlistEntry, BorrowSourceMatch, CallbackList, CallbackMatch,
    ConfigHash, DirectiveList, ExternCppType, IncludeCppConfig, RustFun, Subclass,
    ThrowsDesignation, UnmatchedDirective, UnsafePolicy,
};
pub use derives::DeriveMap;
pub use directives::{CALLBACK, EXCEPTION, ITERABLE, MOVABLE, RETURNS_BORROW_FROM};
pub use enum_style::EnumStyle;
pub use exception_request::{ExceptionRequest, ThrownText};
use file_locations::FileLocationStrategy;
pub use multi_bindings::{ConflictingBindingsErr, MultiBindings, MultiBindingsErr};
pub use path::RustPath;
use proc_macro2::TokenStream as TokenStream2;
pub use stable_hash::stable_hash;
pub use subclass_attrs::SubclassAttrs;
use syn::Result as ParseResult;
use syn::{
    parse::{Parse, ParseStream},
    Macro,
};

#[doc(hidden)]
/// Ensure consistency between the `include_cpp!` parser
/// and the standalone macro discoverer
pub mod directive_names {
    pub static EXTERN_RUST_TYPE: &str = "extern_rust_type";
    pub static EXTERN_RUST_FUN: &str = "extern_rust_function";
    pub static SUBCLASS: &str = "subclass";
}

/// Core of the autocxx engine. See `generate` for most details
/// on how this works.
pub struct IncludeCpp {
    config: IncludeCppConfig,
    /// Taken here, at the parse, so that it is the hash of the block as the
    /// user wrote it - the same point the codegen takes its own. See
    /// [`ConfigHash`].
    config_hash: ConfigHash,
}

impl Parse for IncludeCpp {
    fn parse(input: ParseStream) -> ParseResult<Self> {
        let config = input.parse::<IncludeCppConfig>()?;
        let config_hash = config.get_hash();
        Ok(Self {
            config,
            config_hash,
        })
    }
}

impl IncludeCpp {
    /// Parses the body of an `include_cpp!` macro.
    ///
    /// # Errors
    ///
    /// Returns the parse error for a body which is not a valid `include_cpp!`
    /// configuration.
    pub fn new_from_syn(mac: Macro) -> ParseResult<Self> {
        mac.parse_body::<Self>()
    }

    /// Generate the Rust bindings.
    ///
    /// Where the generated bindings cannot be found, what is returned is a
    /// `compile_error!` saying why, located at the macro invocation.
    #[must_use]
    pub fn generate_rs(&self) -> TokenStream2 {
        self.generate_rs_from(&FileLocationStrategy::new())
    }

    fn generate_rs_from(&self, strategy: &FileLocationStrategy) -> TokenStream2 {
        if self.config.parse_only {
            return TokenStream2::new();
        }
        strategy.make_include(self).unwrap_or_else(|err| {
            syn::Error::new(proc_macro2::Span::call_site(), err).into_compile_error()
        })
    }

    #[must_use]
    pub const fn get_config(&self) -> &IncludeCppConfig {
        &self.config
    }

    /// The key this block's bindings are filed under in a JSON archive.
    #[must_use]
    pub const fn config_hash(&self) -> ConfigHash {
        self.config_hash
    }
}

#[cfg(test)]
mod parse_tests {
    use crate::{FileLocationStrategy, IncludeCpp};
    use syn::parse_quote;

    #[test]
    fn test_basic() {
        let _i: IncludeCpp = parse_quote! {
            generate_all!()
        };
    }

    #[test]
    fn bindings_which_cannot_be_found_become_a_compile_error() {
        let block: IncludeCpp = parse_quote! {
            generate!("A")
        };
        let dir = tempfile::tempdir().expect("a temporary directory can be created");
        let output = block
            .generate_rs_from(&FileLocationStrategy::FromAutocxxRsJsonArchive(
                dir.path().join("gen.rs.json"),
            ))
            .to_string();
        assert!(output.contains("compile_error"), "{output}");
        assert!(
            output.contains("none of the paths listed in AUTOCXX_RS_JSON_ARCHIVE"),
            "{output}"
        );
        // The path itself is escaped inside the string literal on Windows.
        assert!(output.contains("gen.rs.json"), "{output}");
    }
}
