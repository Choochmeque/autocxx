// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The `callback!` directive: which parameters of a C++ function are a
//! callback and the context pointer C++ hands back to it, and how long C++
//! may go on calling it.

use std::fmt::Display;

use crate::BorrowSource;

/// How long C++ may call a callback after the function it was passed to
/// returns, which says who frees the closure standing behind it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CallbackScope {
    /// Every call happens before the function returns, on the thread which
    /// called it.
    Call,
    /// C++ keeps the callback until it calls the destroy function the
    /// directive names, once, after which it never enters the callback.
    Notified,
    /// C++ keeps the callback for the rest of the program.
    Forever,
    /// C++ keeps the callback until Rust, which is told when C++ is done
    /// with it in some way the declaration does not show, frees it.
    Manual,
    /// C++ calls the callback at most once, at any time and on any thread,
    /// perhaps before the function returns.
    Once,
}

impl CallbackScope {
    /// Every scope, in the order the directive's documentation lists them.
    pub fn all() -> &'static [CallbackScope] {
        &[
            CallbackScope::Call,
            CallbackScope::Notified,
            CallbackScope::Forever,
            CallbackScope::Manual,
            CallbackScope::Once,
        ]
    }

    /// The spelling `scope = ..` takes.
    pub fn as_str(&self) -> &'static str {
        match self {
            CallbackScope::Call => "call",
            CallbackScope::Notified => "notified",
            CallbackScope::Forever => "forever",
            CallbackScope::Manual => "manual",
            CallbackScope::Once => "once",
        }
    }

    fn parse(spelling: &str) -> Option<Self> {
        Self::all()
            .iter()
            .copied()
            .find(|scope| scope.as_str() == spelling)
    }
}

impl Display for CallbackScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One `callback!` directive, past its function name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CallbackRequest {
    pub scope: CallbackScope,
    /// The function pointer parameter. `None`, with `context`, for the short
    /// form, which asserts the one pairing a declaration allows.
    pub callback: Option<BorrowSource>,
    /// The `void*` parameter handed back to the callback.
    pub context: Option<BorrowSource>,
    /// Which of the callback's own parameters the context arrives in,
    /// counting from zero; needed only where it has more than one `void*`.
    pub context_arg: Option<usize>,
    /// The function pointer parameter C++ calls, once, to free the context:
    /// written for `scope = notified`, and only for it.
    pub destroy: Option<BorrowSource>,
}

impl CallbackRequest {
    /// Read everything after the function name: `scope = call`, then any of
    /// `callback = "..."`, `context = "..."`, `context_arg = n` and
    /// `destroy = "..."`, each at most once and in any order.
    pub(crate) fn parse(
        args: syn::parse::ParseStream,
        directive_span: proc_macro2::Span,
    ) -> Result<Self, syn::Error> {
        let mut scope = None;
        let mut callback = None;
        let mut context = None;
        let mut context_arg = None;
        let mut destroy = None;
        while !args.is_empty() {
            args.parse::<syn::token::Comma>()?;
            if args.is_empty() {
                break;
            }
            let key: syn::Ident = args.parse()?;
            args.parse::<syn::token::Eq>()?;
            let repeated = || syn::Error::new(key.span(), format!("callback! takes {key} once"));
            match key.to_string().as_str() {
                "scope" => {
                    let value: syn::Ident = args.parse()?;
                    let parsed = CallbackScope::parse(&value.to_string()).ok_or_else(|| {
                        syn::Error::new(
                            value.span(),
                            format!(
                                "{value} is not a callback scope; the scopes are {}",
                                CallbackScope::all()
                                    .iter()
                                    .map(CallbackScope::as_str)
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            ),
                        )
                    })?;
                    if scope.replace(parsed).is_some() {
                        return Err(repeated());
                    }
                }
                "callback" | "context" | "destroy" => {
                    let value: syn::LitStr = args.parse()?;
                    let parameter = parse_parameter(&value)?;
                    let slot = if key == "callback" {
                        &mut callback
                    } else if key == "context" {
                        &mut context
                    } else {
                        &mut destroy
                    };
                    if slot.replace(parameter).is_some() {
                        return Err(repeated());
                    }
                }
                "context_arg" => {
                    let value: syn::LitInt = args.parse()?;
                    if context_arg.replace(value.base10_parse()?).is_some() {
                        return Err(repeated());
                    }
                }
                _ => {
                    return Err(syn::Error::new(
                        key.span(),
                        format!(
                            "callback! takes scope, callback, context, context_arg and destroy, \
                             not {key}"
                        ),
                    ))
                }
            }
        }
        let scope = scope.ok_or_else(|| {
            syn::Error::new(
                directive_span,
                "callback! needs a scope, written scope = call: it is the promise the \
                 directive makes, and nothing in the declaration says it",
            )
        })?;
        match (scope, &destroy) {
            (CallbackScope::Notified, None) => {
                return Err(syn::Error::new(
                    directive_span,
                    "callback! with scope = notified names the destroy function C++ calls to \
                     free the context, as destroy = \"...\": nothing says which it is",
                ))
            }
            (CallbackScope::Notified, Some(_)) | (_, None) => {}
            (_, Some(_)) => {
                return Err(syn::Error::new(
                    directive_span,
                    format!(
                        "callback! names a destroy function only with scope = notified, not \
                         scope = {scope}"
                    ),
                ))
            }
        }
        if callback.is_some() != context.is_some() {
            return Err(syn::Error::new(
                directive_span,
                "callback! names both the callback and the context, or neither, where the \
                 function has one function pointer and one void* to pair",
            ));
        }
        Ok(CallbackRequest {
            scope,
            callback,
            context,
            context_arg,
            destroy,
        })
    }

    /// The arguments after the function name, as [`Self::parse`] reads them
    /// back, for a reproduction case.
    #[cfg(feature = "reproduction_case")]
    pub(crate) fn to_tokens(&self) -> proc_macro2::TokenStream {
        use quote::quote;
        let scope = proc_macro2::Ident::new(self.scope.as_str(), proc_macro2::Span::call_site());
        let mut tokens = quote! { , scope = #scope };
        if let Some(callback) = &self.callback {
            let callback = callback.to_string();
            tokens.extend(quote! { , callback = #callback });
        }
        if let Some(context) = &self.context {
            let context = context.to_string();
            tokens.extend(quote! { , context = #context });
        }
        if let Some(destroy) = &self.destroy {
            let destroy = destroy.to_string();
            tokens.extend(quote! { , destroy = #destroy });
        }
        if let Some(context_arg) = self.context_arg {
            let context_arg = proc_macro2::Literal::usize_unsuffixed(context_arg);
            tokens.extend(quote! { , context_arg = #context_arg });
        }
        tokens
    }
}

/// A parameter as `callback!` names it: as `returns_borrow_from!` does, but
/// never the receiver, which is no function pointer and no `void*`.
fn parse_parameter(value: &syn::LitStr) -> Result<BorrowSource, syn::Error> {
    match BorrowSource::parse(&value.value()) {
        Ok(BorrowSource::Receiver) => Err(syn::Error::new(
            value.span(),
            format!(
                "{:?} is the object a method is called on, which is neither a callback nor its \
                 context; name a parameter as C++ declares it, or \"#0\" for the first by position",
                value.value()
            ),
        )),
        Ok(parameter) => Ok(parameter),
        Err(_) => Err(syn::Error::new(
            value.span(),
            format!(
                "{:?} is not a parameter; name the parameter as C++ declares it, or \"#0\" for \
                 the first declared parameter by position",
                value.value()
            ),
        )),
    }
}
