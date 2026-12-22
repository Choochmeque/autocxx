// Copyright 2020 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use indexmap::set::IndexSet as HashSet;
use std::borrow::Cow;

use crate::attributes::MustUse;
use autocxx_parser::CallbackScope;
use proc_macro2::TokenStream;
use quote::{quote, ToTokens};
use syn::{
    parse::Parser,
    parse_quote,
    punctuated::Punctuated,
    token::{Comma, Unsafe},
    Attribute, ForeignItem, Ident, ImplItem, Item, ReturnType,
};

use super::{
    function_wrapper_rs::{RustParamConversion, WrapperLocals},
    maybe_unsafes_to_tokens,
    unqualify::{unqualify_params_minisyn, unqualify_ret_type},
    utils::generate_cxx_use_stmt,
    ImplBlockDetails, MaybeUnsafeStmt, RsCodegenResult, TraitImplBlockDetails,
};
use crate::conversion::codegen_cpp::type_to_cpp::CppNameMap;
use crate::conversion::generated_names;
use crate::conversion::name_index::LocalNames;
use crate::{
    conversion::{
        analysis::bridge_type_names::BridgeTypeNames,
        analysis::fun::{
            function_wrapper::TypeConversionPolicy, returns_never, ArgumentAnalysis, FnAnalysis,
            FnKind, MethodKind, RustRenameStrategy, TraitMethodDetails, UnboundedReferenceReturn,
        },
        api::UnsafetyNeeded,
    },
    minisyn::{minisynize_vec, FnArg},
    types::QualifiedName,
};
use crate::{
    conversion::{api::FuncToConvert, codegen_rs::lifetime::add_explicit_lifetime_if_necessary},
    types::make_ident,
};

impl UnsafetyNeeded {
    pub(crate) fn bridge_token(&self) -> Option<Unsafe> {
        match self {
            Self::None => None,
            _ => Some(parse_quote! { unsafe }),
        }
    }

    pub(crate) fn wrapper_token(&self) -> Option<Unsafe> {
        match self {
            Self::Always => Some(parse_quote! { unsafe }),
            _ => None,
        }
    }

    pub(crate) fn from_param_details(params: &[ArgumentAnalysis], ignore_placements: bool) -> Self {
        params.iter().fold(Self::None, |accumulator, pd| {
            if matches!(accumulator, Self::Always) {
                Self::Always
            } else if (pd.self_type.is_some() || pd.is_placement_return_destination)
                && ignore_placements
            {
                if matches!(pd.requires_unsafe, Self::Always | Self::JustBridge) {
                    Self::JustBridge
                } else {
                    accumulator
                }
            } else if matches!(pd.requires_unsafe, Self::Always) {
                Self::Always
            } else if matches!(accumulator, Self::JustBridge)
                || matches!(pd.requires_unsafe, Self::JustBridge)
            {
                Self::JustBridge
            } else {
                Self::None
            }
        })
    }
}

/// The names a function's bridge declaration is written with: the bridge's
/// own for types, and C++'s for the namespace cxx calls the function in.
pub(super) struct FunctionNaming<'a> {
    pub(super) bridge_type_names: &'a BridgeTypeNames,
    pub(super) cpp_names: &'a CppNameMap,
}

pub(super) fn gen_function(
    name: &QualifiedName,
    fun: FuncToConvert,
    analysis: FnAnalysis,
    non_pod_types: &HashSet<QualifiedName>,
    types_with_no_rust_storage: &HashSet<QualifiedName>,
    naming: &FunctionNaming<'_>,
    exception_copies: Option<&Ident>,
) -> RsCodegenResult {
    if analysis.ignore_reason.is_err() || !analysis.externally_callable {
        return RsCodegenResult::default();
    }
    let FunctionNaming {
        bridge_type_names,
        cpp_names,
    } = naming;
    let cxxbridge_name = analysis.cxxbridge_name;
    let rust_name = &analysis.rust_name;
    let cpp_call_name = &analysis.cpp_call_name;
    let ret_type = analysis.ret_type;
    let ret_conversion = analysis.ret_conversion;
    let param_details = analysis.param_details;
    let wrapper_function_needed = analysis.cpp_wrapper.is_some();
    let params = analysis.params;
    let vis = analysis.vis;
    let kind = analysis.kind;
    let may_throw = analysis.may_throw;
    // Where the block registers `exception!` classes, every `throws!`
    // function's C++ wrapper takes one more parameter, through which it hands
    // back the copies it made: see `CppCodeGenerator::generate_exception_capture`.
    let exception_copies = exception_copies.filter(|_| may_throw);
    let exception_slot = exception_copies.map(|_| {
        let mut params = LocalNames::past(
            param_details
                .iter()
                .map(|pd| pd.name.to_token_stream().to_string()),
        );
        make_ident(params.allocate_by(0, generated_names::exception_slot_param))
    });
    let never_returns = returns_never(&fun, &kind);
    let must_use = fun.facts.attributes.rust_must_use();
    // What C++ documented, then autocxx's own note about the name it had to
    // give this - which only exists where the two names differ.
    let mut doc_attrs = minisynize_vec(fun.doc_attrs);
    doc_attrs.extend(minisynize_vec(analysis.rename_doc));
    let unbounded_return = analysis.unbounded_reference_return;
    let safety: Vec<String> = unbounded_return
        .map(unbounded_reference_return_doc)
        .into_iter()
        .chain(fun.facts.attributes.captures_argument().then(|| {
            " C++ keeps a reference to an argument past the call \
             (`[[clang::lifetime_capture_by]]`), which the signature cannot say: \
             each argument it keeps must outlive what C++ keeps it in."
                .to_owned()
        }))
        .collect();
    if !safety.is_empty() {
        if !doc_attrs.is_empty() {
            doc_attrs.push(parse_quote! { #[doc = ""] });
        }
        doc_attrs.push(parse_quote! { #[doc = " # Safety"] });
        for text in safety {
            doc_attrs.push(parse_quote! { #[doc = ""] });
            doc_attrs.push(parse_quote! { #[doc = #text] });
        }
    }
    let deprecation = fun.facts.attributes.rust_deprecation();

    let mut cpp_name_attr = Vec::new();
    let mut impl_entry = None;
    let mut trait_impl_entry = None;
    let fn_generator = FnGenerator {
        param_details: &param_details,
        cxxbridge_name: &cxxbridge_name,
        rust_name,
        unsafety: &analysis.requires_unsafe,
        doc_attrs: &doc_attrs,
        deprecation: &deprecation,
        non_pod_types,
        ret_type: &ret_type,
        ret_conversion: &ret_conversion,
        may_throw,
        exception_slot: exception_slot.as_ref(),
        unbounded_return: unbounded_return.is_some(),
        never_returns,
        cpp_must_use: fun.facts.attributes.must_use(),
    };
    // In rare occasions, we might need to give an explicit lifetime.
    let (lifetime_tokens, params, ret_type) = add_explicit_lifetime_if_necessary(
        &param_details,
        params,
        Cow::Borrowed(&ret_type),
        non_pod_types,
        ret_conversion.as_ref(),
        unbounded_return.is_some(),
    );

    let mut output_mod_items = Vec::new();

    if analysis.rust_wrapper_needed {
        match kind {
            FnKind::Method {
                ref impl_for,
                method_kind: MethodKind::Constructor { .. },
                ..
            } => {
                // Constructor.
                impl_entry = Some(fn_generator.generate_constructor_impl(
                    impl_for,
                    types_with_no_rust_storage.contains(impl_for),
                ));
            }
            FnKind::Method {
                ref impl_for,
                ref method_kind,
                ..
            } => {
                // Method, or static method.
                impl_entry = Some(fn_generator.generate_method_impl(
                    matches!(method_kind, MethodKind::Constructor { .. }),
                    impl_for,
                ));
            }
            FnKind::TraitMethod { ref details, .. } => {
                trait_impl_entry = Some(fn_generator.generate_trait_impl(details));
            }
            FnKind::Function => {
                // Generate plain old function
                output_mod_items.push(fn_generator.generate_function_impl());
            }
        }
    } else if matches!(kind, FnKind::Function) {
        let alias = match analysis.rust_rename_strategy {
            RustRenameStrategy::RenameInOutputMod(ref alias) => Some(&alias.0),
            _ => None,
        };
        output_mod_items.push(generate_cxx_use_stmt(name, alias));
    }

    if let Some(cpp_call_name) = cpp_call_name {
        if cpp_call_name.does_not_match_cxxbridge_name(&cxxbridge_name) && !wrapper_function_needed
        {
            cpp_name_attr = Attribute::parse_outer
                .parse2(cpp_call_name.generate_cxxbridge_name_attribute())
                .unwrap();
        }
    }

    // Finally - namespace support. All the Types in everything
    // above this point are fully qualified. We need to unqualify them.
    // We need to do that _after_ the above wrapper_function_needed
    // work, because it relies upon spotting fully qualified names like
    // std::unique_ptr. However, after it's done its job, all such
    // well-known types should be unqualified already (e.g. just UniquePtr)
    // and the following code will act to unqualify only those types
    // which the user has declared.
    let mut params = unqualify_params_minisyn(params, bridge_type_names);
    let ret_type = unqualify_ret_type(ret_type.into_owned(), bridge_type_names);
    if let (Some(copies), Some(slot)) = (exception_copies, &exception_slot) {
        params.push(parse_quote! { #slot: *mut *mut #copies });
    }

    // For functions marked as throwing, wrap the return type in Result for the cxx bridge.
    // cxx will catch C++ exceptions and convert them to cxx::Exception, which
    // the Rust wrapper converts to autocxx::Exception.
    let bridge_ret_type = if may_throw {
        match &ret_type {
            ReturnType::Default => parse_quote! { -> Result<()> },
            ReturnType::Type(arrow, ty) => parse_quote! { #arrow Result<#ty> },
        }
    } else {
        ret_type
    };

    // And we need to make an attribute for the namespace that the function
    // itself is in.
    let namespace_attr = if name.get_namespace().is_empty() || wrapper_function_needed {
        Vec::new()
    } else {
        let namespace_string = cpp_names.namespace(name.get_namespace());
        Attribute::parse_outer
            .parse2(quote!(
                #[namespace = #namespace_string]
            ))
            .unwrap()
    };
    // At last, actually generate the cxx::bridge entry.
    // cxx insists on `unsafe` for the slot's raw pointer. The Rust wrapper is
    // the only caller. Its own safety is unchanged.
    let bridge_unsafety = match exception_copies {
        Some(_) => Some(parse_quote! { unsafe }),
        None => analysis.requires_unsafe.bridge_token(),
    };
    // On the bridge declaration only where the caller calls it rather than a
    // wrapper, which uses the result.
    let bridge_must_use = (!analysis.rust_wrapper_needed)
        .then_some(must_use)
        .flatten();
    let extern_c_mod_item = ForeignItem::Fn(parse_quote!(
        #(#namespace_attr)*
        #(#cpp_name_attr)*
        #(#doc_attrs)*
        #bridge_must_use
        #vis #bridge_unsafety fn #cxxbridge_name #lifetime_tokens ( #params ) #bridge_ret_type;
    ));
    RsCodegenResult {
        extern_c_mod_items: vec![extern_c_mod_item],
        impl_entry,
        trait_impl_entry,
        output_mod_items,
        ..Default::default()
    }
}

/// What the caller of a function whose returned reference borrows from no
/// input promises, as its lifetime is the caller's choice.
fn unbounded_reference_return_doc(unbounded: UnboundedReferenceReturn) -> String {
    let promise = match unbounded {
        UnboundedReferenceReturn::Mutable => {
            "no other reference to that object may be used while this one is alive"
        }
        UnboundedReferenceReturn::Shared => {
            "nothing may modify that object while this reference is alive"
        }
    };
    format!(
        " The returned reference borrows from no argument, so its lifetime is \
         the caller's choice: the object it refers to must outlive it, and \
         {promise}."
    )
}

/// `#[must_use]` for a function which hands back an `impl New` or an
/// `impl TryNew`, or `None` if it hands back anything else.
///
/// Either is a recipe for constructing a C++ object, not the object:
/// dropping one runs no constructor, allocates nothing and reports nothing, so
/// a caller who writes `Goat::new();` and moves on gets no goat and no
/// complaint. That silence is what the attribute buys back, and the message
/// names the ways to cash the recipe in - which differ between the two, because
/// a fallible recipe is finished by the `try_` spelling of each.
fn must_use_attr_if_impl_new(ret_type: &ReturnType) -> Option<Attribute> {
    recipe_message(ret_type).map(|note| parse_quote! { #[must_use = #note] })
}

/// What [`must_use_attr_if_impl_new`] says.
fn recipe_message(ret_type: &ReturnType) -> Option<&'static str> {
    match returns_impl_new(ret_type)? {
        Fallibility::Infallible => Some("this is a recipe for constructing a C++ object, and constructs nothing until it is stored somewhere: finish it with .within_unique_ptr(), .within_box(), or the moveit! macro"),
        Fallibility::Fallible => Some("this is a recipe for constructing a C++ object, and constructs nothing until it is stored somewhere: finish it with .try_within_unique_ptr(), .try_within_box(), or autocxx::moveit::slot! and .try_emplace()"),
    }
}

/// Whether the constructor behind an `impl New`/`impl TryNew` can fail.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Fallibility {
    Infallible,
    Fallible,
}

/// Whether this is one of the `-> impl autocxx::moveit::new::New<Output = T>`
/// return types we synthesize - either for a constructor or for a function
/// which returns a non-POD type by value - or the
/// `-> impl ...TryNew<Output = T, Error = autocxx::Exception>` a `throws!` one gets
/// instead; and which of the two.
///
/// This inspects the return type we ended up with rather than tracking how we
/// got there, because several later steps rewrite it: an explicit lifetime may
/// be added to the bound, and a return type conversion may replace it outright.
fn returns_impl_new(ret_type: &ReturnType) -> Option<Fallibility> {
    let ty = match ret_type {
        ReturnType::Default => return None,
        ReturnType::Type(_, ty) => &**ty,
    };
    impl_new_fallibility(ty)
}

/// Whether this type is `impl ...New<..>` or `impl ...TryNew<..>`, whatever
/// else it is bounded by.
fn impl_new_fallibility(ty: &syn::Type) -> Option<Fallibility> {
    let bounds = match ty {
        syn::Type::ImplTrait(imp) => &imp.bounds,
        _ => return None,
    };
    bounds.iter().find_map(|bound| match bound {
        syn::TypeParamBound::Trait(t) => match t.path.segments.last() {
            Some(seg) if seg.ident == "New" => Some(Fallibility::Infallible),
            Some(seg) if seg.ident == "TryNew" => Some(Fallibility::Fallible),
            _ => None,
        },
        _ => None,
    })
}

/// The return type for a function which builds its result into a place the
/// caller supplies - a constructor, or a function returning a non-POD type by
/// value.
///
/// A constructor which cannot fail hands back a [`moveit::new::New`], whose
/// `new` returns nothing and must leave the place initialized. One which can -
/// a `throws!` one - hands back a [`moveit::new::TryNew`] instead, whose
/// `try_new` returns a `Result` and leaves the place untouched when it is
/// `Err`. There is no way to express the same thing as `Result<impl New, _>`:
/// that would decide whether construction fails before it has been attempted,
/// whereas a C++ constructor only throws once it is running.
fn placement_return_type(output: &syn::Type, may_throw: bool) -> ReturnType {
    if may_throw {
        parse_quote! {
            -> impl autocxx::moveit::new::TryNew<Output = #output, Error = autocxx::Exception>
        }
    } else {
        parse_quote! {
            -> impl autocxx::moveit::new::New<Output = #output>
        }
    }
}

/// Knows how to generate a given function.
#[derive(Clone)]
struct FnGenerator<'a> {
    param_details: &'a [ArgumentAnalysis],
    ret_conversion: &'a Option<TypeConversionPolicy>,
    ret_type: &'a ReturnType,
    cxxbridge_name: &'a Ident,
    rust_name: &'a str,
    unsafety: &'a UnsafetyNeeded,
    doc_attrs: &'a Vec<Attribute>,
    /// `#[deprecated]` carrying the message C++ wrote, where C++ marked the
    /// function deprecated. It goes on the Rust item a caller names, and
    /// deliberately not on the `cxx::bridge` declaration: the wrapper here
    /// calls that declaration, so the attribute there would warn inside
    /// autocxx's own generated code rather than at the call the user wrote.
    deprecation: &'a Option<Attribute>,
    non_pod_types: &'a HashSet<QualifiedName>,
    may_throw: bool,
    /// The hidden parameter through which the C++ wrapper hands back copies
    /// of the thrown object, where the bridge function takes one.
    exception_slot: Option<&'a crate::minisyn::Ident>,
    /// Whether the returned reference has no input to borrow from. See
    /// `add_explicit_lifetime_if_necessary`.
    unbounded_return: bool,
    /// Whether the function returns `!`: see `returns_never`.
    never_returns: bool,
    /// Where C++ says the result must not be dropped.
    cpp_must_use: Option<MustUse>,
}

impl<'a> FnGenerator<'a> {
    fn common_parts<'b>(
        &'b self,
        avoid_self: bool,
        parameter_reordering: Option<&[usize]>,
        ret_type: Option<ReturnType>,
    ) -> (
        Option<TokenStream>,
        Punctuated<FnArg, Comma>,
        std::borrow::Cow<'b, ReturnType>,
        TokenStream,
    ) {
        let mut wrapper_params: Punctuated<FnArg, Comma> = Punctuated::new();
        let mut local_variables = Vec::new();
        let mut arg_list = Vec::new();
        let mut ptr_arg_name = None;
        let mut ret_type: Cow<'a, _> =
            ret_type.map_or_else(|| Cow::Borrowed(self.ret_type), Cow::Owned);
        let mut any_conversion_requires_unsafe = false;
        let parameter_names: Vec<String> = self
            .param_details
            .iter()
            .map(|pd| pd.name.to_token_stream().to_string())
            .collect();
        let mut locals = WrapperLocals::new(&parameter_names);
        for pd in self.param_details {
            let wrapper_arg_name: syn::Pat = if pd.self_type.is_some() && !avoid_self {
                parse_quote!(self)
            } else {
                pd.name.clone().into()
            };
            let rust_for_param = pd
                .conversion
                .rust_conversion(&parse_quote! { #wrapper_arg_name }, &mut locals);
            match rust_for_param {
                RustParamConversion::Param {
                    ty,
                    conversion,
                    local_variables: mut these_local_variables,
                    conversion_requires_unsafe,
                } => {
                    arg_list.push(conversion.clone());
                    local_variables.append(&mut these_local_variables);
                    if pd.is_placement_return_destination {
                        ptr_arg_name = Some(conversion);
                    } else {
                        let param_mutability = pd.conversion.requires_mutability();
                        wrapper_params.push(parse_quote!(
                            #param_mutability #wrapper_arg_name: #ty
                        ));
                    }
                    any_conversion_requires_unsafe =
                        conversion_requires_unsafe || any_conversion_requires_unsafe;
                }
                RustParamConversion::Hidden { conversion } => arg_list.push(conversion),
                RustParamConversion::ReturnValue { ty } => {
                    ptr_arg_name = Some(pd.name.to_token_stream());
                    ret_type = Cow::Owned(placement_return_type(&ty, self.may_throw));
                    arg_list.push(pd.name.to_token_stream());
                }
            }
        }
        // Made where the call is made, inside the closure for a placement
        // return. Owned from before the call until the error takes it. Dropped
        // on every other path, it destroys what it holds.
        let slot = self.exception_slot;
        if let Some(slot) = slot {
            let classes = make_ident(generated_names::EXCEPTION_CLASSES_STATIC);
            local_variables.push(MaybeUnsafeStmt::Normal(quote! {
                let mut #slot = autocxx::ExceptionSlot::new(&output::#classes);
            }));
            arg_list.push(quote! { #slot.as_mut_ptr() });
        }
        if let Some(parameter_reordering) = &parameter_reordering {
            wrapper_params = Self::reorder_parameters(wrapper_params, parameter_reordering);
        }
        let (lifetime_tokens, wrapper_params, ret_type) = add_explicit_lifetime_if_necessary(
            self.param_details,
            wrapper_params,
            ret_type,
            self.non_pod_types,
            self.ret_conversion.as_ref(),
            self.unbounded_return,
        );

        let cxxbridge_name = self.cxxbridge_name;
        // Whether this function builds its result into a place the caller
        // supplies, rather than returning it: a constructor, or a function
        // returning a non-POD type by value. Such a function's wrapper hands
        // back a recipe (a `New` or a `TryNew`) rather than a value, which
        // changes where a throwing call's `Result` has to end up.
        let is_placement_return = ptr_arg_name.is_some();
        // If the function may throw, the bridge returns cxx's `Result<T>`, whose
        // error `?` converts to `autocxx::Exception` - except for a placement
        // return, where the closure below is itself required to return
        // `Result<(), autocxx::Exception>`, so the error is converted in place.
        let to_exception = slot.map_or_else(
            || quote! { autocxx::Exception::from },
            |slot| quote! { |e| #slot.into_exception(e) },
        );
        let bridge_call = if self.may_throw && !is_placement_return && slot.is_none() {
            quote! {
                cxxbridge::#cxxbridge_name ( #(#arg_list),* )?
            }
        } else if self.may_throw && !is_placement_return {
            quote! {
                cxxbridge::#cxxbridge_name ( #(#arg_list),* ).map_err(#to_exception)?
            }
        } else if self.may_throw {
            quote! {
                cxxbridge::#cxxbridge_name ( #(#arg_list),* ).map_err(#to_exception)
            }
        } else {
            quote! {
                cxxbridge::#cxxbridge_name ( #(#arg_list),* )
            }
        };
        let call_body = MaybeUnsafeStmt::maybe_unsafe(
            bridge_call,
            any_conversion_requires_unsafe
                || slot.is_some()
                || matches!(
                    self.unsafety,
                    UnsafetyNeeded::JustBridge | UnsafetyNeeded::Always
                ),
        );
        // RFC 2585: an unsafe operation needs its own `unsafe` block even
        // inside an `unsafe fn`, so the enclosing function's unsafety never
        // counts as permission here and the surrounding context is always
        // treated as safe.
        let context_is_unsafe = false;
        let (call_body, ret_type) = match self.ret_conversion {
            Some(ret_conversion) if ret_conversion.rust_work_needed() => {
                // There's a potential lurking bug below. If the return type conversion requires
                // unsafe, then we'll end up doing something like
                //   unsafe { do_return_conversion( unsafe { call_body() })}
                // and the generated code will get warnings about nested unsafe blocks.
                // That's because we convert the call body to tokens in the following
                // line without considering the fact it's embedded in another expression.
                // At the moment this is OK because no return type conversions require
                // unsafe, but if this happens in future, we should do:
                //   let temp_ret_val = unsafe { call_body() };
                //   do_return_conversion(temp_ret_val)
                // by returning a vector of MaybeUnsafes within call_body.
                let expr = maybe_unsafes_to_tokens(vec![call_body], context_is_unsafe);
                let conv = ret_conversion.rust_conversion(&parse_quote! { #expr }, &mut locals);
                let (conversion, requires_unsafe, ty) = match conv {
                    RustParamConversion::Param {
                        local_variables, ..
                    } if !local_variables.is_empty() => panic!("return type required variables"),
                    RustParamConversion::Param {
                        conversion,
                        conversion_requires_unsafe,
                        ty,
                        ..
                    } => (conversion, conversion_requires_unsafe, ty),
                    _ => panic!(
                        "Unexpected - return type is supposed to be converted to a return type"
                    ),
                };
                (
                    if requires_unsafe {
                        MaybeUnsafeStmt::NeedsUnsafe(conversion)
                    } else {
                        MaybeUnsafeStmt::Normal(conversion)
                    },
                    Cow::Owned(parse_quote! { -> #ty }),
                )
            }
            _ => (call_body, ret_type),
        };

        // A placement return goes inside a closure which `by_raw` (or, when the
        // constructor may throw, `try_by_raw`) turns into the `New`/`TryNew`
        // this function hands back. `by_raw`'s closure returns `()`;
        // `try_by_raw`'s returns `Result<(), autocxx::Exception>`, which is
        // exactly what the bridge call above produces, so the two differ only in
        // the factory named here.
        // A `scope = manual` callback's handle goes back beside what the
        // function returns, out of the parts its conversion made. The analysis
        // refuses such a callback where the result is built in place.
        let manual_callback = self.param_details.iter().any(|pd| {
            pd.conversion
                .context_closure_glue()
                .is_some_and(|glue| glue.scope == CallbackScope::Manual)
        });
        let (call_body, ret_type) = if manual_callback && ptr_arg_name.is_none() {
            let parts = &locals.callback_parts;
            let result = &locals.callback_result;
            let call = maybe_unsafes_to_tokens(vec![call_body], context_is_unsafe);
            match ret_type.as_ref() {
                ReturnType::Default => (
                    MaybeUnsafeStmt::Normal(quote! {
                        #call;
                        #parts.2
                    }),
                    Cow::Owned(parse_quote! { -> autocxx::CallbackHandle }),
                ),
                ReturnType::Type(arrow, ty) => (
                    MaybeUnsafeStmt::Normal(quote! {
                        let #result = #call;
                        (#result, #parts.2)
                    }),
                    Cow::Owned(parse_quote! { #arrow (#ty, autocxx::CallbackHandle) }),
                ),
            }
        } else {
            (call_body, ret_type)
        };
        let call_stmts = if let Some(ptr_arg_name) = ptr_arg_name {
            // The argument handlers in `local_variables` are dropped after the
            // C++ call has constructed into `ptr_arg_name`. One whose cleanup
            // unwinds - a by-value argument with a panicking Rust destructor -
            // leaves that object constructed, which `New` forbids.
            let mut closure_stmts = local_variables;
            closure_stmts.push(MaybeUnsafeStmt::binary(
                quote! { let #ptr_arg_name = unsafe { #ptr_arg_name.get_unchecked_mut().as_mut_ptr() };},
                quote! { let #ptr_arg_name = #ptr_arg_name.get_unchecked_mut().as_mut_ptr();},
            ));
            closure_stmts.push(call_body);
            let closure_stmts = maybe_unsafes_to_tokens(closure_stmts, true);
            let factory = if self.may_throw {
                quote! { autocxx::moveit::new::try_by_raw }
            } else {
                quote! { autocxx::moveit::new::by_raw }
            };
            vec![MaybeUnsafeStmt::needs_unsafe(parse_quote! {
                #factory(move |#ptr_arg_name| {
                    #closure_stmts
                })
            })]
        } else {
            let mut call_stmts = local_variables;
            call_stmts.push(call_body);
            call_stmts
        };
        let has_statements = call_stmts.len() > 1;
        let call_body = maybe_unsafes_to_tokens(call_stmts, context_is_unsafe);

        // If the function may throw, wrap the call body in Ok() and the return
        // type in Result. A placement return is exempt: its fallibility is
        // already carried by the `TryNew` the branch above produced, and
        // wrapping that in a `Result` would claim construction had failed
        // before it was attempted.
        let (call_body, ret_type) = if self.never_returns && !is_placement_return {
            // C++ promises the call never returns, and makes returning anyway
            // undefined; should it return, the process ends rather than Rust
            // going on past a call it was told cannot finish. Where it may
            // throw, only the error comes back.
            let ret_type: ReturnType = if self.may_throw {
                parse_quote! {
                    -> ::core::result::Result<::core::convert::Infallible, autocxx::Exception>
                }
            } else {
                parse_quote! { -> ! }
            };
            (
                quote! {
                    #call_body;
                    ::std::process::abort()
                },
                Cow::Owned(ret_type),
            )
        } else if self.may_throw && !is_placement_return {
            // Qualified: the wrapper's module may hold a C++ function named `Ok`.
            // A block where statements come before the call. A call returning
            // `()` is a statement, since `Ok(..)` around it passes a unit
            // value (`clippy::unit_arg`).
            let wrapped_body = if matches!(ret_type.as_ref(), ReturnType::Default) {
                quote! {
                    #call_body;
                    ::core::result::Result::Ok(())
                }
            } else if has_statements {
                quote! { ::core::result::Result::Ok({ #call_body }) }
            } else {
                quote! { ::core::result::Result::Ok(#call_body) }
            };
            let wrapped_ret_type = match ret_type.as_ref() {
                ReturnType::Default => {
                    Cow::Owned(parse_quote! { -> ::core::result::Result<(), autocxx::Exception> })
                }
                ReturnType::Type(arrow, ty) => Cow::Owned(
                    parse_quote! { #arrow ::core::result::Result<#ty, autocxx::Exception> },
                ),
            };
            (wrapped_body, wrapped_ret_type)
        } else {
            (call_body, ret_type)
        };

        (lifetime_tokens, wrapper_params, ret_type, call_body)
    }

    /// Generate an 'impl Type { methods-go-here }' item
    fn generate_method_impl(
        &self,
        avoid_self: bool,
        impl_block_type_name: &QualifiedName,
    ) -> Box<ImplBlockDetails> {
        let (lifetime_tokens, wrapper_params, ret_type, call_body) =
            self.common_parts(avoid_self, None, None);
        let rust_name = make_ident(self.rust_name);
        let unsafety = self.unsafety.wrapper_token();
        let doc_attrs = self.doc_attrs;
        let deprecation = self.deprecation;
        let must_use = self.must_use(&ret_type);
        let ty = impl_block_type_name.get_final_ident();
        Box::new(ImplBlockDetails {
            item: ImplItem::Fn(parse_quote! {
                #(#doc_attrs)*
                #deprecation
                #must_use
                pub #unsafety fn #rust_name #lifetime_tokens ( #wrapper_params ) #ret_type {
                    #call_body
                }
            }),
            ty: parse_quote! { # ty },
        })
    }

    /// Generate an 'impl Trait for Type { methods-go-here }' in its entrety.
    ///
    /// Unlike the other generators here this one adds no `#[must_use]`, even
    /// when the method hands back an `impl New`: rustc rejects the attribute on
    /// a trait method in an impl block (`unused_attributes`, on its way to
    /// becoming a hard error). Today no such method returns one - the moveit
    /// traits construct into a placement parameter and return `()` - so nothing
    /// is lost, but if one ever does, its callers will not be warned.
    ///
    /// It adds no `#[deprecated]` either, for the same reason: rustc ignores
    /// the attribute on a trait impl item and says so through
    /// `useless_deprecated`, also on its way to becoming a hard error. A
    /// deprecated special member - a copy or move constructor, a destructor -
    /// therefore reaches Rust unmarked. The generated C++ still gets the
    /// pragma which keeps its own build clean.
    fn generate_trait_impl(&self, details: &TraitMethodDetails) -> Box<TraitImplBlockDetails> {
        let (lifetime_tokens, wrapper_params, ret_type, call_body) = self.common_parts(
            details.avoid_self,
            details.parameter_reordering.as_deref(),
            None,
        );
        let doc_attrs = self.doc_attrs;
        let unsafety = self.unsafety.wrapper_token();
        let key = details.trt.clone();
        let method_name = &details.method_name;
        let item = parse_quote! {
            #(#doc_attrs)*
            #unsafety fn #method_name #lifetime_tokens ( #wrapper_params ) #ret_type {
                #call_body
            }
        };
        Box::new(TraitImplBlockDetails { item, key })
    }

    /// Generate a 'impl Type { methods-go-here }' item which is a constructor
    /// for use with moveit traits.
    ///
    /// `size_unknown_in_rust` types are the exception, and hand back a
    /// [`cxx::UniquePtr`] instead of a recipe. A `New` recipe lets its holder
    /// choose the storage - `within_box`, `within_cpp_pin`, `moveit!`,
    /// `slot!` and `Box`/`Rc`/`Arc`'s own `emplace` all place the C++
    /// object in Rust storage - and that is only sound where the Rust type is
    /// the size of the C++ one. A concrete template instantiation and a
    /// subclass's C++ peer are both declared to cxx as a plain opaque type,
    /// whose Rust side is zero-sized, so their constructors must not offer the
    /// choice: they allocate in C++ and hand back the pointer. See
    /// `find_types_with_no_rust_storage`, and the rule `convert_return_type`
    /// applies to a *function* returning such a type - its `moveit_safe_types`
    /// branch.
    ///
    /// Bounding autocxx's own helpers would not have done: `moveit` implements
    /// `Emplace` for `Box`, `Rc` and `Arc` itself, and `moveit!` and
    /// `slot!` are macros over `MaybeUninit`, so anything handing out a
    /// `New` over a zero-sized type reaches all of those without passing
    /// through autocxx at all.
    fn generate_constructor_impl(
        &self,
        impl_block_type_name: &QualifiedName,
        size_unknown_in_rust: bool,
    ) -> Box<ImplBlockDetails> {
        let ret_type = placement_return_type(&parse_quote! { Self }, self.may_throw);
        let (lifetime_tokens, wrapper_params, ret_type, call_body) =
            self.common_parts(true, None, Some(ret_type));
        let (ret_type, call_body) = if size_unknown_in_rust {
            if self.may_throw {
                (
                    std::borrow::Cow::Owned(parse_quote! {
                        -> ::core::result::Result<::cxx::UniquePtr<Self>, autocxx::Exception>
                    }),
                    quote! { autocxx::TryWithinUniquePtr::try_within_unique_ptr(#call_body) },
                )
            } else {
                (
                    std::borrow::Cow::Owned(parse_quote! { -> ::cxx::UniquePtr<Self> }),
                    quote! { autocxx::WithinUniquePtr::within_unique_ptr(#call_body) },
                )
            }
        } else {
            (ret_type, call_body)
        };
        let rust_name = make_ident(self.rust_name);
        let doc_attrs = self.doc_attrs;
        let deprecation = self.deprecation;
        let unsafety = self.unsafety.wrapper_token();
        let must_use = self.must_use(&ret_type);
        let ty = impl_block_type_name.get_final_ident();
        let ty = parse_quote! { #ty };
        let stuff = quote! {
                #(#doc_attrs)*
                #deprecation
                #must_use
                pub #unsafety fn #rust_name #lifetime_tokens ( #wrapper_params ) #ret_type {
                    #call_body
                }
        };
        Box::new(ImplBlockDetails {
            item: ImplItem::Fn(parse_quote! { #stuff }),
            ty,
        })
    }

    /// Generate a function call wrapper
    fn generate_function_impl(&self) -> Item {
        let (lifetime_tokens, wrapper_params, ret_type, call_body) =
            self.common_parts(false, None, None);
        let rust_name = make_ident(self.rust_name);
        let doc_attrs = self.doc_attrs;
        let deprecation = self.deprecation;
        let unsafety = self.unsafety.wrapper_token();
        let must_use = self.must_use(&ret_type);
        Item::Fn(parse_quote! {
            #(#doc_attrs)*
            #deprecation
            #must_use
            pub #unsafety fn #rust_name #lifetime_tokens ( #wrapper_params ) #ret_type {
                #call_body
            }
        })
    }

    /// The `#[must_use]` of the item a caller names: what C++ says, and what
    /// a recipe says where the function hands one back.
    fn must_use(&self, ret_type: &ReturnType) -> Option<Attribute> {
        let cpp = self.cpp_must_use.as_ref();
        let note = match (
            cpp.and_then(|cpp| cpp.message.as_ref()),
            recipe_message(ret_type),
        ) {
            (Some(cpp), Some(recipe)) => format!("{cpp}; {recipe}"),
            (Some(cpp), None) => cpp.clone(),
            (None, Some(_)) => return must_use_attr_if_impl_new(ret_type),
            (None, None) if cpp.is_some() => return Some(parse_quote! { #[must_use] }),
            (None, None) => return None,
        };
        Some(parse_quote! { #[must_use = #note] })
    }

    fn reorder_parameters(
        params: Punctuated<FnArg, Comma>,
        parameter_ordering: &[usize],
    ) -> Punctuated<FnArg, Comma> {
        let old_params = params.into_iter().collect::<Vec<_>>();
        parameter_ordering
            .iter()
            .map(|n| old_params.get(*n).unwrap().clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{must_use_attr_if_impl_new, placement_return_type};
    use quote::ToTokens;
    use syn::{parse_quote, ReturnType};

    fn must_use_message(ret_type: &ReturnType) -> Option<String> {
        must_use_attr_if_impl_new(ret_type).map(|attr| attr.to_token_stream().to_string())
    }

    fn is_must_use(ret_type: &ReturnType) -> bool {
        must_use_message(ret_type).is_some()
    }

    #[test]
    fn impl_new_returns_are_marked() {
        // What a constructor gets.
        assert!(is_must_use(
            &parse_quote! { -> impl autocxx::moveit::new::New<Output=Self> }
        ));
        // What a function returning a non-POD type by value gets, after
        // `add_explicit_lifetime_if_necessary` has been at it.
        assert!(is_must_use(
            &parse_quote! { -> impl autocxx::moveit::new::New<Output = Bob> + 'a }
        ));
    }

    /// A throwing constructor's `TryNew` is finished with different methods
    /// from a `New`, so it gets a message naming those instead.
    #[test]
    fn impl_try_new_returns_are_marked_with_the_fallible_finishers() {
        let message = must_use_message(
            &parse_quote! { -> impl autocxx::moveit::new::TryNew<Output=Self, Error = autocxx::Exception> },
        )
        .expect("a TryNew return should be must_use");
        assert!(
            message.contains("try_within_unique_ptr"),
            "expected the fallible finishers to be named, got: {message}"
        );
        // And the lifetime-annotated form a non-POD by-value return gets.
        assert!(is_must_use(
            &parse_quote! { -> impl autocxx::moveit::new::TryNew<Output = Bob, Error = autocxx::Exception> + 'a }
        ));
    }

    #[test]
    fn ordinary_returns_are_left_alone() {
        assert!(!is_must_use(&ReturnType::Default));
        assert!(!is_must_use(&parse_quote! { -> u32 }));
        assert!(!is_must_use(&parse_quote! { -> cxx::UniquePtr<Bob> }));
        // A `Result` of something else is already `#[must_use]` by virtue of
        // being a `Result`, and has no object to emplace.
        assert!(!is_must_use(
            &parse_quote! { -> Result<u32, autocxx::Exception> }
        ));
        // Not every `impl Trait` we could ever return is a `New`.
        assert!(!is_must_use(
            &parse_quote! { -> impl std::iter::Iterator<Item = u32> }
        ));
    }

    #[test]
    fn placement_returns_track_fallibility() {
        let infallible = placement_return_type(&parse_quote! { Self }, false);
        assert_eq!(
            infallible.to_token_stream().to_string(),
            quote::quote! { -> impl autocxx::moveit::new::New<Output = Self> }.to_string()
        );
        let fallible = placement_return_type(&parse_quote! { Self }, true);
        assert_eq!(
            fallible.to_token_stream().to_string(),
            quote::quote! {
                -> impl autocxx::moveit::new::TryNew<Output = Self, Error = autocxx::Exception>
            }
            .to_string()
        );
    }
}
