// Copyright 2021 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use crate::cpp_names::DirectiveSpelling;
use proc_macro2::Ident;
use quote::ToTokens;
use syn::Result as ParseResult;
use syn::{
    parse::{Parse, ParseStream},
    token::Comma,
};

#[derive(Default)]
pub struct SubclassAttrs {
    pub self_owned: bool,
    pub superclass: Option<DirectiveSpelling>,
    /// Whether the subclass may be shared between threads: see
    /// `autocxx::subclass::CppSubclassSync`.
    pub sync: bool,
}

impl Parse for SubclassAttrs {
    fn parse(input: ParseStream) -> ParseResult<Self> {
        let mut me = Self::default();
        let mut id = input.parse::<Option<Ident>>()?;
        while id.is_some() {
            match id {
                Some(id) if id == "self_owned" => me.self_owned = true,
                Some(id) if id == "sync" => me.sync = true,
                Some(id) if id == "superclass" => {
                    let args;
                    syn::parenthesized!(args in input);
                    let superclass = DirectiveSpelling::parse(&args.parse()?)?;
                    if me.superclass.is_some() {
                        return Err(syn::Error::new_spanned(
                            id.into_token_stream(),
                            "Expected single superclass specification",
                        ));
                    }
                    me.superclass = Some(superclass);
                }
                Some(id) => {
                    return Err(syn::Error::new_spanned(
                        id.into_token_stream(),
                        "Expected self_owned, superclass or sync",
                    ))
                }
                None => {}
            }
            let comma = input.parse::<Option<Comma>>()?;
            if comma.is_none() {
                break;
            }
            id = input.parse::<Option<Ident>>()?;
        }
        Ok(me)
    }
}

#[cfg(test)]
mod tests {
    use super::SubclassAttrs;

    fn parse(attrs: proc_macro2::TokenStream) -> syn::Result<SubclassAttrs> {
        syn::parse2(attrs)
    }

    #[test]
    fn sync_is_read_alongside_the_others() {
        let attrs = parse(quote::quote! { superclass("Listener"), sync, self_owned })
            .expect("attributes refused");
        assert!(attrs.sync);
        assert!(attrs.self_owned);
        assert_eq!(
            attrs.superclass.as_ref().map(|s| (s.written(), s.cpp())),
            Some(("Listener", "Listener"))
        );
    }

    #[test]
    fn superclass_may_start_with_colons() {
        let attrs =
            parse(quote::quote! { superclass("::ns::Listener") }).expect("attributes refused");
        assert_eq!(
            attrs.superclass.as_ref().map(|s| (s.written(), s.cpp())),
            Some(("::ns::Listener", "ns::Listener"))
        );
    }

    #[test]
    fn superclass_may_be_spaced() {
        let attrs =
            parse(quote::quote! { superclass(" ns :: Listener ") }).expect("attributes refused");
        assert_eq!(
            attrs.superclass.as_ref().map(|s| (s.written(), s.cpp())),
            Some((" ns :: Listener ", "ns::Listener"))
        );
    }

    #[test]
    fn sync_is_off_unless_named() {
        let attrs = parse(quote::quote! { superclass("Listener") }).expect("attributes refused");
        assert!(!attrs.sync);
    }

    #[test]
    fn an_unknown_argument_names_the_known_ones() {
        let err = parse(quote::quote! { send }).err().map(|e| e.to_string());
        assert_eq!(
            err.as_deref(),
            Some("Expected self_owned, superclass or sync")
        );
    }
}
