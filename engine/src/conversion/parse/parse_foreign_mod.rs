// Copyright 2020 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use crate::conversion::api::{ApiName, DeclaredAssignmentOperator, NullPhase, Provenance};
use crate::conversion::apivec::ApiVec;
use crate::conversion::doc_attr::get_doc_attrs;
use crate::conversion::error_reporter::report_any_error;
use crate::conversion::{
    api::{FuncToConvert, UnanalyzedApi},
    convert_error::ConvertErrorWithContext,
    convert_error::ErrorContext,
    type_helpers::{
        find_in_paths, is_volatile_qualified, mentions_data_member_pointer, mentions_float128,
        mentions_long_double, mentions_nullptr, ptr_is_mut, strip_const_markers,
        unwrap_function_pointer, unwrap_reference,
    },
};
use crate::known_types::known_types;
use crate::minisyn::{minisynize_punctuated, minisynize_vec};
use crate::parse_callbacks::CppOriginalName;
use crate::types::strip_bindgen_original_suffix_from_ident;
use crate::vendored_bindgen::callbacks::VariableLinkage;
use crate::ParseCallbackResults;
use crate::{
    conversion::ConvertErrorFromCpp,
    types::{Namespace, QualifiedName},
};
use std::collections::HashMap;
use std::fmt::Write as _;
use syn::{
    Attribute, Block, Expr, ExprCall, ExprLit, ForeignItem, Ident, ImplItem, ItemImpl, Lit, Meta,
    MetaNameValue, PathArguments, Stmt, Type, TypePath,
};

use super::ref_qualifier::CppRefQualifier;
use super::static_members::static_member_api;

/// Parses a given bindgen-generated 'mod' into suitable
/// [Api]s. In bindgen output, a given mod concerns
/// a specific C++ namespace.
pub struct ParseForeignMod<'a> {
    ns: Namespace,
    // We mostly act upon the functions we see within the 'extern "C"'
    // block of bindgen output, but we can't actually do this until
    // we've seen the (possibly subsequent) 'impl' blocks so we can
    // deduce which functions are actually static methods. Hence
    // store them.
    funcs_to_convert: Vec<FuncToConvert>,
    // Each `operator=`, by bindgen's identifier for it, which becomes no
    // function: see `DeclaredAssignmentOperator`.
    /// With the class a virtual one's `this` points to, as bindgen writes no
    /// `impl` for a virtual member.
    assignment_operators: Vec<(Ident, Option<QualifiedName>, DeclaredAssignmentOperator)>,
    // Evidence from 'impl' blocks about which of these items
    // may actually be methods (static or otherwise). Mapping from
    // function name to type name.
    method_receivers: HashMap<Ident, QualifiedName>,
    // Variables with static storage duration which we'll re-export.
    statics: ApiVec<NullPhase>,
    ignored_apis: ApiVec<NullPhase>,
    parse_callback_results: &'a ParseCallbackResults,
    /// Whether the functions of the block being read have the default
    /// calling convention.
    default_calling_convention: bool,
    /// The C++ name of each variable of the mod, by its Rust one.
    variable_cpp_names: HashMap<String, String>,
}

impl<'a> ParseForeignMod<'a> {
    pub(crate) fn new(
        ns: Namespace,
        parse_callback_results: &'a ParseCallbackResults,
        variable_cpp_names: HashMap<String, String>,
    ) -> Self {
        Self {
            variable_cpp_names,
            ns,
            funcs_to_convert: Vec::new(),
            assignment_operators: Vec::new(),
            method_receivers: HashMap::new(),
            statics: ApiVec::new(),
            ignored_apis: ApiVec::new(),
            parse_callback_results,
            default_calling_convention: true,
        }
    }

    /// Record information from foreign mod items encountered
    /// in bindgen output.
    pub(crate) fn convert_foreign_mod_items(
        &mut self,
        foreign_mod_items: &Vec<ForeignItem>,
        abi: &syn::Abi,
    ) {
        self.default_calling_convention = is_default_calling_convention(abi);
        let mut extra_apis = ApiVec::new();
        for i in foreign_mod_items {
            report_any_error(&self.ns.clone(), &mut extra_apis, || {
                self.parse_foreign_item(i)
            });
        }
        self.ignored_apis.append(&mut extra_apis);
    }

    fn parse_foreign_item(&mut self, i: &ForeignItem) -> Result<(), ConvertErrorWithContext> {
        match i {
            ForeignItem::Fn(item) => {
                let unsuffixed_name = strip_bindgen_original_suffix_from_ident(&item.sig.ident);
                // Every function but an `operator=` bears the suffix. One
                // bindgen did not report as an assignment operator is left
                // out as bindgen used to leave every one: unseen.
                if unsuffixed_name == item.sig.ident {
                    if let Some(facts) = self
                        .parse_callback_results
                        .assignment_operator(&self.ns, &item.sig.ident.to_string())
                    {
                        let this_class = if facts.is_virtual {
                            this_class(&self.ns, &item.sig.inputs)
                        } else {
                            None
                        };
                        self.assignment_operators.push((
                            item.sig.ident.clone(),
                            this_class,
                            DeclaredAssignmentOperator {
                                inputs: minisynize_punctuated(item.sig.inputs.clone()),
                                output: item.sig.output.clone().into(),
                                explicitness: facts.explicitness,
                                visibility: facts.visibility,
                                is_virtual: facts.is_virtual,
                                ref_qualifier: facts
                                    .ref_qualifier
                                    .map(CppRefQualifier::from)
                                    .unwrap_or_default(),
                                is_consteval: facts.is_consteval,
                                is_volatile: facts.is_volatile,
                                exception_specification: facts.exception_specification,
                                explicit_object: facts.explicit_object,
                                default_calling_convention: self.default_calling_convention,
                            },
                        ));
                    }
                    return Ok(());
                }
                let doc_attrs = get_doc_attrs(&item.attrs);
                let qn = QualifiedName::new(&self.ns, unsuffixed_name.clone().into());
                self.funcs_to_convert.push(FuncToConvert {
                    provenance: Provenance::Bindgen,
                    self_ty: None,
                    ident: unsuffixed_name.into(),
                    doc_attrs: minisynize_vec(doc_attrs),
                    inputs: minisynize_punctuated(item.sig.inputs.clone()),
                    output: item.sig.output.clone().into(),
                    vis: item.vis.clone().into(),
                    virtualness: self.parse_callback_results.get_virtualness(&qn),
                    cpp_vis: self.parse_callback_results.get_fn_cpp_visibility(&qn),
                    special_member: self.parse_callback_results.special_member_kind(&qn),
                    method_kind: self.parse_callback_results.get_method_kind(&qn),
                    original_name: self.parse_callback_results.get_fn_original_name(&qn),
                    synthesized_this_type: None,
                    add_to_trait: None,
                    is_deleted: self.parse_callback_results.get_deleted_or_defaulted(&qn),
                    deprecation: self.parse_callback_results.get_deprecation(&qn),
                    synthetic_cpp: None,
                    variadic: item.sig.variadic.is_some(),
                    ref_qualifier: self
                        .parse_callback_results
                        .get_ref_qualifier(&qn)
                        .map(CppRefQualifier::from)
                        .unwrap_or_default(),
                    exception_specification: self
                        .parse_callback_results
                        .get_exception_specification(&qn),
                    explicit_object: self.parse_callback_results.is_explicit_object_member(&qn),
                    is_consteval: self.parse_callback_results.is_consteval_function(&qn),
                    is_volatile: self.parse_callback_results.is_volatile_member(&qn),
                    is_final: self.parse_callback_results.is_final_member(&qn),
                    conversion_target: self.parse_callback_results.conversion_target(&qn),
                    is_call_operator: self.parse_callback_results.is_call_operator(&qn),
                    operator: self.parse_callback_results.operator(&qn),
                    default_calling_convention: self.default_calling_convention,
                    defaulted_parameters: self.parse_callback_results.defaulted_parameters(&qn),
                    omitted_argument_form_of: None,
                    cpp_param_names: self.parse_callback_results.parameter_names(&qn),
                    function_type_params: Vec::new(),
                    function_type_return: None,
                });
                Ok(())
            }
            ForeignItem::Static(item) => {
                // A C++ variable with static storage duration. `bindgen` has
                // already declared it for us within the mod which we emit
                // verbatim, so all we need to do is note it as an API so that
                // we re-export it - see google/autocxx#93.
                let generated = QualifiedName::new(&self.ns, item.ident.clone().into());
                // A variable at namespace scope is known by its C++ name, which
                // tells the escape of `type` from a variable C++ spells `type_`.
                let facts = self
                    .variable_cpp_names
                    .get(&item.ident.to_string())
                    .and_then(|cpp_name| {
                        self.parse_callback_results
                            .namespace_variable(&self.ns, cpp_name)
                    });
                let linkage = facts.map_or_else(
                    || self.parse_callback_results.get_variable_linkage(&generated),
                    |facts| facts.linkage,
                );
                if let Some(member) = static_member_api(
                    &generated,
                    &item.ty,
                    None,
                    None,
                    self.parse_callback_results,
                ) {
                    self.statics.push(member);
                }
                let thread_local = facts.map_or_else(
                    || {
                        self.parse_callback_results
                            .is_thread_local_variable(&generated)
                    },
                    |facts| facts.is_thread_local,
                );
                let cpp_ty = match analyze_static(
                    linkage,
                    thread_local,
                    &item.ty,
                    &item.ident.to_string(),
                ) {
                    Ok(cpp_ty) => cpp_ty,
                    Err(err) => {
                        let ctx = ErrorContext::new_for_item(item.ident.clone().into());
                        // Under the name C++ gives it, where Rust's is
                        // another, so that a directive naming it so
                        // finds why it is refused.
                        let Some(cpp_name) = self
                            .variable_cpp_names
                            .get(&item.ident.to_string())
                            .filter(|cpp_name| item.ident != cpp_name.as_str())
                        else {
                            return Err(ConvertErrorWithContext(err, Some(ctx)));
                        };
                        self.ignored_apis.push(UnanalyzedApi::IgnoredItem {
                            name: ApiName::new_from_qualified_name_and_cpp_name(
                                generated,
                                Some(CppOriginalName::of_variable(cpp_name)),
                            ),
                            err,
                            ctx: Some(ctx),
                        });
                        return Ok(());
                    }
                };
                self.statics.push(UnanalyzedApi::Static {
                    // Not `api_name`: what bindgen reported of a type or function
                    // the variable's name is shared with is no fact of it.
                    name: ApiName::new(&self.ns, item.ident.clone().into()),
                    cpp_ty,
                    name_is_cpp_name: cpp_name_is_the_rust_ident(
                        &item.attrs,
                        &self.ns,
                        &item.ident,
                    ),
                    member: None,
                });
                Ok(())
            }
            _ => Err(ConvertErrorWithContext(
                ConvertErrorFromCpp::UnexpectedForeignItem,
                None,
            )),
        }
    }

    /// Record information from impl blocks encountered in bindgen
    /// output.
    ///
    /// A method is evidence only through the `extern` function its body
    /// calls. Its own name is in the type's namespace, not the module's: the
    /// helper types bindgen writes for bitfields, unions and flexible array
    /// members have methods such as `get`, `set` and `as_ptr` which call
    /// nothing, and reading those names would make a free function of the
    /// same name their method.
    pub(crate) fn convert_impl_items(&mut self, imp: ItemImpl) {
        let Type::Path(typ) = *imp.self_ty else {
            return;
        };
        let Some(ty_id) = typ.path.segments.last().map(|segment| &segment.ident) else {
            return;
        };
        for i in imp.items {
            if let ImplItem::Fn(itm) = i {
                if let Some(called) = get_called_function(&itm.block) {
                    self.method_receivers.insert(
                        strip_bindgen_original_suffix_from_ident(called),
                        QualifiedName::new(&self.ns, ty_id.clone().into()),
                    );
                }
            }
        }
    }

    /// Indicate that all foreign mods and all impl blocks have been
    /// fed into us, and we should process that information to generate
    /// the resulting APIs.
    ///
    /// Returns each `operator=` by the class declaring it.
    pub(crate) fn finished(
        mut self,
        apis: &mut ApiVec<NullPhase>,
    ) -> Vec<(QualifiedName, DeclaredAssignmentOperator)> {
        apis.append(&mut self.ignored_apis);
        apis.append(&mut self.statics);
        while !self.funcs_to_convert.is_empty() {
            let mut fun = self.funcs_to_convert.remove(0);
            fun.self_ty = self.method_receivers.get(&fun.ident).cloned();
            apis.push(UnanalyzedApi::Function {
                name: ApiName::new_with_cpp_name(
                    &self.ns,
                    fun.ident.clone(),
                    fun.original_name.clone(),
                ),
                fun: Box::new(fun),
                analysis: (),
            });
        }
        // An `operator=` whose class bindgen wrote no `impl` for has no class
        // to count for, as no method of it would.
        self.assignment_operators
            .into_iter()
            .filter_map(|(ident, this_class, operator)| {
                Some((
                    self.method_receivers.get(&ident).cloned().or(this_class)?,
                    operator,
                ))
            })
            .collect()
    }
}

/// The class `inputs`' first parameter, a `this` pointer, points to.
fn this_class(
    ns: &Namespace,
    inputs: &syn::punctuated::Punctuated<syn::FnArg, syn::token::Comma>,
) -> Option<QualifiedName> {
    let Some(syn::FnArg::Typed(this)) = inputs.first() else {
        return None;
    };
    let Type::Ptr(pointer) = &*this.ty else {
        return None;
    };
    let Type::Path(class) = &*pointer.elem else {
        return None;
    };
    let class = &class.path.segments.last()?.ident;
    Some(QualifiedName::new(ns, class.clone().into()))
}

/// Decide whether we can re-export a variable with static storage duration,
/// and if so what its C++ type is.
///
/// We expose a C++ variable to Rust by re-exporting the `extern "C"` static
/// which `bindgen` declared for it, which works only if there is a symbol for
/// the linker to resolve. A variable with internal linkage - `static` at
/// namespace scope, `const` at namespace scope (which is implicitly `static`
/// in C++), or anything in an anonymous namespace - has no such symbol. It is
/// a separate object in every translation unit which includes the header, and
/// in a translation unit which doesn't use it the compiler emits nothing at
/// all. Re-exporting it produces an undefined symbol error at link time, which
/// is a poor way to learn that autocxx can't do this. See google/autocxx#93.
/// `linkage` is what bindgen reported; `None` if it reported nothing.
///
/// We can only do it if there will be a symbol to link against, and if
/// `bindgen`'s declaration of the variable names a type which our own output
/// mod exposes unchanged. The type is a path either rooted at `root` (a C++
/// type, for which `autocxx` generates its own representation) or a plain Rust
/// type such as `::std::os::raw::c_int`. In the former case we return its
/// [`QualifiedName`], so that we can later check it is POD and record a
/// dependency upon it; in the latter we return `None`, because `bindgen`'s
/// declaration is directly usable.
///
/// Any other sort of type - a pointer, a reference, an array, a function
/// pointer - is rejected, because re-exporting it would expose `bindgen`'s raw
/// view of the world rather than the types `autocxx` generates.
///
/// A `long double` or a `__float128` is rejected here rather than left to the
/// conversion which rejects one in a signature, because nothing converts a
/// variable's type: the re-export hands over what bindgen wrote, and what
/// bindgen writes for either is a marker aliasing a type of the right width
/// and the wrong kind. See [`ConvertErrorFromCpp::LongDouble`] and
/// [`ConvertErrorFromCpp::Float128`].
///
/// `thread_local` says whether C++ declared the variable so: each thread has
/// an object of its own, which no `extern` static can name.
pub(super) fn analyze_static(
    linkage: Option<VariableLinkage>,
    thread_local: bool,
    ty: &Type,
    display: &str,
) -> Result<Option<QualifiedName>, ConvertErrorFromCpp> {
    refuse_unrepresentable_variable(ty, display)?;
    if thread_local {
        return Err(ConvertErrorFromCpp::ThreadLocalVariable(
            display.to_string(),
        ));
    }
    if matches!(
        linkage,
        Some(VariableLinkage::Internal | VariableLinkage::UniqueExternal)
    ) {
        return Err(ConvertErrorFromCpp::StaticDataWithInternalLinkage(
            display.to_string(),
        ));
    }
    // A `const` variable arrives wrapped in bindgen's const marker, which says
    // nothing about whether we can re-export the declaration - `const Fred` is
    // the same type to us as `Fred` - and would hide the `root::` prefix the
    // check below looks for.
    match strip_const_markers(ty) {
        // Read and written through accessors made for it: see
        // `analysis::statics::function_pointer_variables`.
        Type::Path(typ) if unwrap_function_pointer(typ).is_some() => Ok(None),
        Type::Path(typ)
            if unwrap_reference(typ, false)
                .or_else(|| unwrap_reference(typ, true))
                .is_some() =>
        {
            Err(ConvertErrorFromCpp::ReferenceVariable(
                display.to_string(),
                reference_spelling(typ).unwrap_or_else(|| "a reference".to_string()),
            ))
        }
        Type::Path(typ) => {
            // A variable's type is recorded as a bare name and nothing else,
            // and the name of a template instantiation says nothing without
            // its arguments. Everything downstream would work from `vector`
            // where C++ wrote `std::vector<int>`, so this is turned down where
            // the arguments are still here to be seen.
            if typ
                .path
                .segments
                .iter()
                .any(|seg| !matches!(seg.arguments, PathArguments::None))
            {
                return Err(ConvertErrorFromCpp::StaticDataOfUnholdableType(
                    QualifiedName::from_type_path(typ),
                ));
            }
            let is_cpp_type = typ
                .path
                .segments
                .first()
                .is_some_and(|seg| seg.ident == "root");
            Ok(if is_cpp_type {
                Some(QualifiedName::from_type_path(typ))
            } else {
                None
            })
        }
        // Re-exported as bindgen declares it, where nothing it points at is a
        // type of bindgen's own, which Rust would see in place of ours.
        Type::Ptr(ptr)
            if find_in_paths(&ptr.elem, &mut |path| {
                path.path
                    .segments
                    .first()
                    .is_some_and(|seg| seg.ident == "root")
                    .then_some(())
            })
            .is_none() =>
        {
            Ok(None)
        }
        _ => Err(ConvertErrorFromCpp::StaticDataOfUnsupportedType),
    }
}

/// The refusals of a variable whose type nothing could bind, however the
/// variable is reached.
pub(super) fn refuse_unrepresentable_variable(
    ty: &Type,
    display: &str,
) -> Result<(), ConvertErrorFromCpp> {
    if mentions_long_double(ty) {
        return Err(ConvertErrorFromCpp::LongDouble);
    }
    if mentions_float128(ty) {
        return Err(ConvertErrorFromCpp::Float128);
    }
    if mentions_data_member_pointer(ty) {
        return Err(ConvertErrorFromCpp::DataMemberPointer);
    }
    if mentions_nullptr(ty) {
        return Err(ConvertErrorFromCpp::NullPtr);
    }
    // The variable's own type, not anything it points at: a `volatile int *`
    // variable is an ordinary pointer, and reading it is an ordinary read.
    // `const volatile` is the case which matters most, and the check looks
    // through the `const` marker to find it. bindgen has already emitted the
    // declaration, so a refusal here is what stops autocxx re-exporting it.
    if is_volatile_qualified(ty) {
        return Err(ConvertErrorFromCpp::VolatileVariable(display.to_string()));
    }
    // A function pointer variable whose signature names a type in an
    // anonymous namespace has internal linkage for that reason, which is the
    // one worth saying.
    if matches!(strip_const_markers(ty), Type::Path(typ) if unwrap_function_pointer(typ).is_some())
    {
        if let Some(anonymous) = find_in_paths(ty, &mut |path| {
            Some(QualifiedName::from_type_path(path))
                .filter(QualifiedName::is_in_anonymous_namespace)
        }) {
            return Err(ConvertErrorFromCpp::TypeInAnonymousNamespace(anonymous));
        }
    }
    Ok(())
}

/// The C++ spelling of the reference type bindgen marked `typ`, where its
/// referent is a type named by a path: `const sr::Thing&`, `int&`.
fn reference_spelling(typ: &TypePath) -> Option<String> {
    let (pointer, marks) = match unwrap_reference(typ, false) {
        Some(pointer) => (pointer, "&"),
        None => (unwrap_reference(typ, true)?, "&&"),
    };
    let Type::Path(referent) = strip_const_markers(&pointer.elem) else {
        return None;
    };
    let name = QualifiedName::from_type_path(referent);
    let cpp = known_types()
        .special_cpp_name(&name)
        .unwrap_or_else(|| name.to_cpp_name());
    let constness = if ptr_is_mut(&pointer.mutability) {
        ""
    } else {
        "const "
    };
    Some(format!("{constness}{cpp}{marks}"))
}

/// Whether the identifier `bindgen` gave a variable is also the name C++ knows
/// it by.
///
/// bindgen reports the C++ spelling of a type and of a function and never of a
/// variable, and it flattens a static data member's name into the enclosing
/// namespace - `Anna::HELD` becomes `Anna_HELD`, which names nothing in C++.
/// The mangled symbol is the one place the real name survives, so this asks
/// what the symbol would be if the identifier and the namespaces were the
/// whole of the name, and answers `true` only if that is the symbol there is.
///
/// Building the expected symbol rather than reading the one there is what
/// keeps the answer exact: the components of a qualified name run together in
/// a mangled symbol, so a namespace called `Anna_HELD` around a member
/// `Anna::HELD` contains the flattened name without being it.
///
/// No symbol at all means bindgen found the identifier to be the symbol, which
/// is what an unqualified C++ name mangles to. Anything neither scheme
/// accounts for - a symbol given by hand with `asm`, a mangling autocxx does
/// not know - answers `false`, which costs a variable of non-POD type its
/// getter and nothing else.
pub fn cpp_name_is_the_rust_ident(attrs: &[Attribute], ns: &Namespace, ident: &Ident) -> bool {
    let Some(link_name) = link_name_from_attrs(attrs) else {
        return true;
    };
    // bindgen marks a name to be taken literally with a leading \u{1}, and
    // Darwin puts an underscore in front of every symbol, so the Itanium form
    // is compared against both spellings rather than searched for.
    let link_name = link_name.trim_start_matches('\u{1}');
    let name = ident.to_string();
    let itanium = if ns.is_empty() {
        // Itanium leaves an unqualified variable's name alone.
        name.clone()
    } else {
        let components = ns.iter().chain(std::iter::once(name.as_str())).fold(
            String::new(),
            |mut out, segment| {
                let _ = write!(out, "{}{segment}", segment.len());
                out
            },
        );
        format!("_ZN{components}E")
    };
    // MSVC writes the scopes after the name, innermost first, and then encodes
    // the type - so this is a prefix rather than the whole symbol.
    let msvc = format!(
        "?{name}@{}@",
        ns.iter()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .fold(String::new(), |mut out, s| {
                let _ = write!(out, "{s}@");
                out
            })
    );
    // An ABI tag, which libstdc++ puts on a variable whose type is its
    // `std::string`, follows the name: `_Z8global_sB5cxx11`.
    let (tagged_prefix, tagged_suffix) = if ns.is_empty() {
        (format!("_Z{}{name}", name.len()), "")
    } else {
        // Only the nested name's terminator: the name may end in `E` too.
        (
            itanium.strip_suffix('E').unwrap_or(&itanium).to_string(),
            "E",
        )
    };
    let tagged = |symbol: &str| {
        symbol
            .strip_prefix(tagged_prefix.as_str())
            .and_then(|rest| rest.strip_suffix(tagged_suffix))
            .is_some_and(|tags| !tags.is_empty() && is_abi_tags(tags))
    };
    link_name == itanium
        || link_name.strip_prefix('_') == Some(itanium.as_str())
        || tagged(link_name)
        || link_name.strip_prefix('_').is_some_and(tagged)
        || link_name.starts_with(&msvc)
}

/// Whether `tags` is a run of Itanium ABI tags, each `B<length><tag>`.
fn is_abi_tags(mut tags: &str) -> bool {
    while let Some(rest) = tags.strip_prefix('B') {
        let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        let Ok(length) = rest[..digits].parse::<usize>() else {
            return false;
        };
        let Some(after) = rest[digits..].get(length..) else {
            return false;
        };
        tags = after;
    }
    tags.is_empty()
}

/// The mangled symbol name which bindgen recorded for an item, if it differed
/// from the item's Rust name.
pub fn link_name_from_attrs(attrs: &[Attribute]) -> Option<String> {
    attrs.iter().find_map(|attr| match &attr.meta {
        Meta::NameValue(MetaNameValue {
            path,
            value:
                Expr::Lit(ExprLit {
                    lit: Lit::Str(link_name),
                    ..
                }),
            ..
        }) if path.is_ident("link_name") => Some(link_name.value()),
        _ => None,
    })
}

/// Find the function which the body of a method in one of bindgen's `impl`
/// blocks calls, so that we can attribute that function to the type the
/// `impl` block is for. The name of the `impl` fn won't do: bindgen sometimes
/// generates an `impl` fn called `a` which calls a function called `a1()`, if
/// it's dealing with conflicting names, and it's `a1` we care about.
///
/// Most of these bodies are a single call, but the ones bindgen writes for
/// constructors first have to make somewhere to construct into:
///
/// ```ignore
/// let mut __bindgen_tmp = ::std::mem::MaybeUninit::uninit();
/// Type_Type_bindgen_original(__bindgen_tmp.as_mut_ptr());
/// __bindgen_tmp.assume_init()
/// ```
///
/// so we consider every statement, not just the first. Only an unqualified
/// call can be one of these functions, since they live in the same mod, and
/// insisting on that is what stops us mistaking `MaybeUninit::uninit()` for
/// one of them.
fn get_called_function(block: &Block) -> Option<&Ident> {
    block.stmts.iter().find_map(|stmt| match stmt {
        Stmt::Expr(Expr::Call(ExprCall { func, .. }), _) => match **func {
            Expr::Path(ref exp)
                if exp.qself.is_none()
                    && exp.path.leading_colon.is_none()
                    && exp.path.segments.len() == 1 =>
            {
                exp.path.segments.first().map(|ps| &ps.ident)
            }
            _ => None,
        },
        _ => None,
    })
}

/// Whether bindgen put a function in an `extern` block for the convention a
/// C++ function declared with none has. bindgen names any other convention
/// it supports, `stdcall` or `win64` for example, on the block.
fn is_default_calling_convention(abi: &syn::Abi) -> bool {
    abi.name
        .as_ref()
        .is_none_or(|name| matches!(name.value().as_str(), "C" | "C-unwind"))
}

#[cfg(test)]
mod test {
    use super::{
        cpp_name_is_the_rust_ident, get_called_function, is_default_calling_convention,
        ParseForeignMod,
    };
    use crate::parse_callbacks::UnindexedParseCallbackResults;
    use crate::types::Namespace;
    use syn::parse_quote;
    use syn::{Attribute, Block, Ident};

    fn names_the_variable(link_name: &str, ns: &[&str]) -> bool {
        names_the_named_variable(link_name, ns, "global_s")
    }

    fn names_the_named_variable(link_name: &str, ns: &[&str], name: &str) -> bool {
        let attrs: Vec<Attribute> = vec![parse_quote! { #[link_name = #link_name] }];
        let mut namespace = Namespace::new();
        for segment in ns {
            namespace = namespace.push(segment.to_string());
        }
        let ident = Ident::new(name, proc_macro2::Span::call_site());
        cpp_name_is_the_rust_ident(&attrs, &namespace, &ident)
    }

    /// libstdc++'s `std::string` tags a variable of that type, at global and
    /// at namespace scope, on Linux and on Darwin.
    #[test]
    fn test_abi_tagged_variable_symbols_name_the_variable() {
        assert!(names_the_variable("\u{1}_Z8global_sB5cxx11", &[]));
        assert!(names_the_variable("\u{1}__Z8global_sB5cxx11", &[]));
        assert!(names_the_variable("\u{1}_ZN2ns8global_sB5cxx11E", &["ns"]));
        assert!(names_the_variable(
            "\u{1}_ZN2ns8global_sB5cxx11B2v2E",
            &["ns"]
        ));
        assert!(!names_the_variable("\u{1}_Z8global_sB9cxx11", &[]));
        assert!(!names_the_variable("\u{1}_ZN2ns8global_tB5cxx11E", &["ns"]));
        assert!(!names_the_variable("\u{1}_ZN5Outer8global_sE", &["ns"]));
        assert!(names_the_named_variable(
            "\u{1}_ZN2ns5VALUEB5cxx11E",
            &["ns"],
            "VALUE"
        ));
        assert!(names_the_named_variable(
            "\u{1}_ZN2ns4TREEB5cxx11E",
            &["ns"],
            "TREE"
        ));
        assert!(!names_the_named_variable(
            "\u{1}_ZN2ns4TREEB5cxx11",
            &["ns"],
            "TREE"
        ));
    }

    #[test]
    fn test_default_calling_convention() {
        let abi = |abi: syn::ItemForeignMod| abi.abi;
        assert!(is_default_calling_convention(&abi(
            parse_quote! { extern "C" {} }
        )));
        assert!(is_default_calling_convention(&abi(
            parse_quote! { extern "C-unwind" {} }
        )));
        assert!(is_default_calling_convention(&abi(
            parse_quote! { extern {} }
        )));
        for other in [
            parse_quote! { extern "stdcall" {} },
            parse_quote! { extern "fastcall" {} },
            parse_quote! { extern "thiscall" {} },
            parse_quote! { extern "vectorcall" {} },
            parse_quote! { extern "win64" {} },
            parse_quote! { extern "sysv64" {} },
        ] {
            assert!(!is_default_calling_convention(&abi(other)));
        }
    }

    #[test]
    fn test_get_called_function() {
        let b: Block = parse_quote! {
            {
                call_foo()
            }
        };
        assert_eq!(get_called_function(&b).unwrap().to_string(), "call_foo");
    }

    /// The shape `bindgen` gives the body of a constructor, where the call
    /// we're after is neither the first statement nor the last expression.
    #[test]
    fn test_get_called_function_in_constructor() {
        let b: Block = parse_quote! {
            {
                let mut __bindgen_tmp = ::std::mem::MaybeUninit::uninit();
                Type_Type_bindgen_original(__bindgen_tmp.as_mut_ptr());
                __bindgen_tmp.assume_init()
            }
        };
        assert_eq!(
            get_called_function(&b).unwrap().to_string(),
            "Type_Type_bindgen_original"
        );
    }

    /// Only a method's call to an `extern` function says which function is
    /// a method: the helper types bindgen writes have methods which call
    /// nothing, under names a free function may have.
    #[test]
    fn test_only_called_functions_are_methods() {
        let results = UnindexedParseCallbackResults::with_only_a_root_mod().index(true);
        let mut converter =
            ParseForeignMod::new(Namespace::new(), &results, std::collections::HashMap::new());
        converter.convert_impl_items(parse_quote! {
            impl<Storage> __BindgenBitfieldUnit<Storage> {
                pub fn get(&self, index: usize) -> bool {
                    let byte = self.storage.as_ref()[index / 8];
                    byte != 0
                }
                pub fn set(&mut self, index: usize, val: bool) {
                    self.storage.as_mut()[index / 8] = u8::from(val);
                }
            }
        });
        converter.convert_impl_items(parse_quote! {
            impl Bits {
                pub unsafe fn get(&self) -> c_int {
                    Bits_get_bindgen_original(self)
                }
            }
        });
        let receivers: Vec<(String, String)> = converter
            .method_receivers
            .iter()
            .map(|(function, class)| (function.to_string(), class.to_cpp_name()))
            .collect();
        assert_eq!(receivers, [("Bits_get".to_owned(), "Bits".to_owned())]);
    }

    /// A qualified call is never one of `bindgen`'s thunks, which all live in
    /// the mod the `impl` block is in.
    #[test]
    fn test_get_called_function_ignores_qualified_calls() {
        let b: Block = parse_quote! {
            {
                ::std::mem::drop(());
            }
        };
        assert!(get_called_function(&b).is_none());
    }
}
