// Copyright 2020 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use crate::conversion::analysis::cv_policy::{
    self, CvPosition, CvRefusal, CvShape, Decision, Object, RustForm,
};
use crate::conversion::api::{
    ApiName, DeclaredAssignmentOperator, NullPhase, Provenance, VariableReach,
};
use crate::conversion::apivec::ApiVec;
use crate::conversion::calling_convention::CallingConvention;
use crate::conversion::doc_attr::get_doc_attrs;
use crate::conversion::error_reporter::report_any_error;
use crate::conversion::refusal::foreign_item_ident;
use crate::conversion::refusal::Note;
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
use crate::vendored_bindgen::callbacks::CppLinkage;
use crate::ParseCallbackResults;
use crate::{
    conversion::ConvertErrorFromCpp,
    types::{AnonymousNamespaces, Namespace, QualifiedName},
};
use indexmap::set::IndexSet as HashSet;
use std::collections::HashMap;
use std::fmt::Write as _;
use syn::{
    Attribute, Block, Expr, ExprCall, ExprLit, ForeignItem, Ident, ImplItem, ItemImpl, Lit, Meta,
    MetaNameValue, PathArguments, Stmt, Type, TypePath,
};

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
    /// The identifier of every item bindgen declares in the mod.
    declared: HashSet<String>,
    ignored_apis: ApiVec<NullPhase>,
    parse_callback_results: &'a ParseCallbackResults,
    /// The calling convention of the functions of the block being read.
    calling_convention: CallingConvention,
    /// The C++ name of each variable of the mod, by its Rust one.
    variable_cpp_names: HashMap<String, String>,
}

impl<'a> ParseForeignMod<'a> {
    pub(crate) fn new(
        ns: Namespace,
        parse_callback_results: &'a ParseCallbackResults,
        variable_cpp_names: HashMap<String, String>,
        declared: HashSet<String>,
    ) -> Self {
        Self {
            variable_cpp_names,
            declared,
            ns,
            funcs_to_convert: Vec::new(),
            assignment_operators: Vec::new(),
            method_receivers: HashMap::new(),
            statics: ApiVec::new(),
            ignored_apis: ApiVec::new(),
            parse_callback_results,
            calling_convention: CallingConvention::Default,
        }
    }

    /// Record information from foreign mod items encountered
    /// in bindgen output.
    pub(crate) fn convert_foreign_mod_items(
        &mut self,
        foreign_mod_items: &Vec<ForeignItem>,
        abi: &syn::Abi,
    ) {
        self.calling_convention = CallingConvention::from_abi(abi);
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
                                facts: facts.function_facts(self.calling_convention.clone()),
                            },
                        ));
                    }
                    return Ok(());
                }
                let doc_attrs = get_doc_attrs(&item.attrs);
                let qn = QualifiedName::new(&self.ns, unsuffixed_name.clone().into());
                // Turned down before anything moves it: an operator becomes a
                // method of the class it takes, in the class's namespace.
                if self
                    .parse_callback_results
                    .anonymous_namespaces()
                    .contain(&self.ns)
                {
                    return Err(ConvertErrorWithContext(
                        ConvertErrorFromCpp::FunctionInAnonymousNamespace(qn),
                        Some(ErrorContext::new_for_item(unsuffixed_name.into())),
                    ));
                }
                self.funcs_to_convert.push(FuncToConvert {
                    provenance: Provenance::Bindgen,
                    self_ty: None,
                    ident: unsuffixed_name.into(),
                    doc_attrs: minisynize_vec(doc_attrs),
                    inputs: minisynize_punctuated(item.sig.inputs.clone()),
                    output: cpp_return_type(&item.sig.output).into(),
                    vis: item.vis.clone().into(),
                    original_name: self.parse_callback_results.get_fn_original_name(&qn),
                    synthesized_this_type: None,
                    add_to_trait: None,
                    synthetic_cpp: None,
                    variadic: item.sig.variadic.is_some(),
                    omitted_argument_form_of: None,
                    facts: self
                        .parse_callback_results
                        .function_facts(&qn, self.calling_convention.clone()),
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
                let declared = &self.declared;
                if let Some(member) = static_member_api(
                    &generated,
                    &item.ty,
                    None,
                    None,
                    self.parse_callback_results,
                    |candidate| declared.contains(candidate),
                ) {
                    self.statics.push(member);
                }
                let attributes = self.parse_callback_results.value_attributes(
                    &generated,
                    self.variable_cpp_names
                        .get(&item.ident.to_string())
                        .map(String::as_str),
                );
                let thread_local = facts.map_or_else(
                    || {
                        self.parse_callback_results
                            .is_thread_local_variable(&generated)
                    },
                    |facts| facts.is_thread_local,
                );
                let static_facts = StaticFacts {
                    thread_local,
                    // bindgen writes a `static mut` for any but a `const` one.
                    mutable: variable_is_mutable(!matches!(
                        item.mutability,
                        syn::StaticMutability::Mut(_)
                    )),
                    in_anonymous_namespace: self
                        .parse_callback_results
                        .anonymous_namespaces()
                        .contain(&self.ns),
                    hidden_elsewhere: facts.map_or_else(
                        || {
                            self.parse_callback_results
                                .variable_hidden_elsewhere(&generated)
                        },
                        |facts| facts.hidden_elsewhere,
                    ),
                };
                let analyzed = match attributes.refusal() {
                    Some(refusal) => Err(ConvertErrorFromCpp::RefusedByAttribute(refusal)),
                    None => analyze_static(
                        linkage,
                        static_facts,
                        &item.ty,
                        &item.ident.to_string(),
                        self.parse_callback_results.anonymous_namespaces(),
                    ),
                };
                let (cpp_ty, reach) = match analyzed {
                    Ok(analyzed) => analyzed,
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
                            note: Note::Stub(ctx),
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
                    reach,
                });
                Ok(())
            }
            _ => Err(ConvertErrorWithContext(
                ConvertErrorFromCpp::UnexpectedForeignItem,
                foreign_item_ident(i).map(|id| ErrorContext::new_for_item(id.clone().into())),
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

/// The return type C++ declared, where bindgen wrote `-> !` for a `void`
/// function GNU's spelling of `noreturn` marks: the attribute report carries
/// `noreturn` in every spelling, and it is decided on there.
fn cpp_return_type(output: &syn::ReturnType) -> syn::ReturnType {
    match output {
        syn::ReturnType::Type(_, ty) if matches!(**ty, syn::Type::Never(_)) => {
            syn::ReturnType::Default
        }
        _ => output.clone(),
    }
}

/// Decide how Rust reaches a variable with static storage duration, and if it
/// can, what its C++ type is.
///
/// A variable with external linkage is re-exported as the `extern "C"` static
/// which `bindgen` declared for it, which the linker resolves to its symbol. A
/// variable with internal linkage - `static` at namespace scope, `const` at
/// namespace scope (which is implicitly `static` in C++), or anything in an
/// anonymous namespace - has no such symbol: every translation unit including
/// the header has an object of its own. A constant is read through a getter
/// in the generated C++ file, which includes the header and so reads that
/// file's copy; see google/autocxx#93. A mutable one is turned down, as
/// writes through that copy would be seen by no other file. A `thread_local`
/// variable has an object for each thread, which no `extern` static can name;
/// an accessor in the generated file hands back a pointer to the calling
/// thread's.
/// `linkage` is what bindgen reported; `None` if it reported nothing.
///
/// Beyond that, the variable's type must be one which our own output mod
/// exposes unchanged. The type is a path either rooted at `root` (a C++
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
pub(super) fn analyze_static(
    linkage: Option<CppLinkage>,
    facts: StaticFacts,
    ty: &Type,
    display: &str,
    anonymous: &AnonymousNamespaces,
) -> Result<(Option<QualifiedName>, VariableReach), ConvertErrorFromCpp> {
    refuse_unrepresentable_variable(ty, display, anonymous)?;
    if facts.hidden_elsewhere {
        return Err(ConvertErrorFromCpp::HiddenElsewhere);
    }
    if facts.in_anonymous_namespace {
        return Err(ConvertErrorFromCpp::VariableInAnonymousNamespace(
            display.to_string(),
        ));
    }
    let internal = matches!(
        linkage,
        Some(CppLinkage::Internal | CppLinkage::UniqueExternal)
    );
    if internal && facts.mutable {
        return Err(ConvertErrorFromCpp::StaticDataWithInternalLinkage(
            display.to_string(),
        ));
    }
    let reach = if facts.thread_local {
        VariableReach::PerThread {
            ty: Box::new(ty.clone().into()),
            mutable: facts.mutable,
            internal,
        }
    } else if internal {
        VariableReach::FileCopy {
            ty: Box::new(ty.clone().into()),
        }
    } else {
        VariableReach::Symbol
    };
    reachable_type(ty, display).map(|cpp_ty| (cpp_ty, reach))
}

/// What C++ declares of a variable, beyond its linkage and type, that
/// decides how Rust reaches it.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct StaticFacts {
    /// Whether C++ declared it `thread_local`.
    pub(super) thread_local: bool,
    /// Whether C++ may write it: it is not `const`.
    pub(super) mutable: bool,
    /// Whether it is declared in an anonymous namespace, which Rust has no
    /// path to name.
    pub(super) in_anonymous_namespace: bool,
    /// Whether its symbol has hidden visibility and the translation unit does
    /// not define it, so that only the binary which defines it can link to it.
    pub(super) hidden_elsewhere: bool,
}

/// The type of a variable, as [`analyze_static`] answers it.
fn reachable_type(ty: &Type, display: &str) -> Result<Option<QualifiedName>, ConvertErrorFromCpp> {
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

/// Whether Rust may write a variable, from whether C++ declared it `const`.
pub(super) const fn variable_is_mutable(is_const: bool) -> bool {
    !matches!(
        cv_policy::decide(
            CvPosition::Variable,
            CvShape::new(is_const, false, Object::Any)
        ),
        Decision::Bind(RustForm::ReadOnly)
    )
}

/// The refusals of a variable whose type nothing could bind, however the
/// variable is reached.
pub(super) fn refuse_unrepresentable_variable(
    ty: &Type,
    display: &str,
    anonymous: &AnonymousNamespaces,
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
    if cv_policy::decide(
        CvPosition::Variable,
        CvShape::new(false, is_volatile_qualified(ty), Object::Any),
    ) == Decision::Refuse(CvRefusal::VolatileVariable)
    {
        return Err(ConvertErrorFromCpp::VolatileVariable(display.to_string()));
    }
    // A function pointer variable whose signature names a type in an
    // anonymous namespace has internal linkage for that reason, which is the
    // one worth saying.
    if matches!(strip_const_markers(ty), Type::Path(typ) if unwrap_function_pointer(typ).is_some())
    {
        if let Some(anonymous) = find_in_paths(ty, &mut |path| {
            Some(QualifiedName::from_type_path(path)).filter(|name| anonymous.declare(name))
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
    let link_name = without_anonymous_namespaces(link_name.trim_start_matches('\u{1}'), ns);
    let link_name = link_name.as_str();
    let name = ident.to_string();
    let nested: String = ns.iter().fold(String::new(), |mut out, segment| {
        let _ = write!(out, "{}{segment}", segment.len());
        out
    });
    let own = format!("{}{name}", name.len());
    // Itanium leaves an unqualified variable's name alone. Internal linkage
    // puts an `L` before the variable's own component: `_ZL1x`, `_ZN2nsL1xE`.
    // An ABI tag, which libstdc++ puts on a variable whose type is its
    // `std::string`, follows the name: `_Z8global_sB5cxx11`. Each form is the
    // whole symbol and the prefix a tagged one starts with; only the nested
    // name's terminator follows the tags, as the name may end in `E` too.
    let forms = if ns.is_empty() {
        [
            (name.clone(), format!("_Z{own}"), ""),
            (format!("_ZL{own}"), format!("_ZL{own}"), ""),
        ]
    } else {
        [
            (
                format!("_ZN{nested}{own}E"),
                format!("_ZN{nested}{own}"),
                "E",
            ),
            (
                format!("_ZN{nested}L{own}E"),
                format!("_ZN{nested}L{own}"),
                "E",
            ),
        ]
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
    let is_form = |symbol: &str| {
        forms.iter().any(|(whole, tagged_prefix, tagged_suffix)| {
            symbol == whole
                || symbol
                    .strip_prefix(tagged_prefix.as_str())
                    .and_then(|rest| rest.strip_suffix(tagged_suffix))
                    .is_some_and(|tags| !tags.is_empty() && is_abi_tags(tags))
        })
    };
    is_form(link_name)
        || link_name.strip_prefix('_').is_some_and(is_form)
        || link_name.starts_with(&msvc)
}

/// `symbol` with the anonymous namespaces it mangles left out, as they are
/// from the scope the conversion names the variable in: Itanium's
/// `12_GLOBAL__N_1` component, and MSVC's `?A0x<hash>@`. A variable left at
/// global scope is mangled as one which was never nested.
fn without_anonymous_namespaces(symbol: &str, ns: &Namespace) -> String {
    const ITANIUM: &str = "12_GLOBAL__N_1";
    let (underscore, itanium) = symbol
        .strip_prefix('_')
        .filter(|rest| rest.starts_with("_ZN"))
        .map_or(("", symbol), |rest| ("_", rest));
    if let Some(nested) = itanium.strip_prefix("_ZN") {
        if !nested.contains(ITANIUM) {
            return symbol.to_string();
        }
        let nested = nested.replace(ITANIUM, "");
        return match nested.strip_suffix('E') {
            Some(only) if ns.is_empty() => {
                unnested(only).map_or_else(|| format!("{underscore}_Z{only}"), ToString::to_string)
            }
            _ => format!("{underscore}_ZN{nested}"),
        };
    }
    let mut out = String::with_capacity(symbol.len());
    let mut rest = symbol;
    while let Some((before, after)) = rest.split_once("?A0x") {
        out.push_str(before);
        let unhashed = after.trim_start_matches(|c: char| c.is_ascii_hexdigit());
        match unhashed.strip_prefix('@') {
            Some(tail) if unhashed.len() < after.len() => rest = tail,
            _ => {
                out.push_str("?A0x");
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The name `component` encodes where it is one Itanium source name and
/// nothing else, which is how a variable at global scope is written.
fn unnested(component: &str) -> Option<&str> {
    let name = component.trim_start_matches(|c: char| c.is_ascii_digit());
    let digits = component.strip_suffix(name)?;
    (digits.parse::<usize>().ok()? == name.len()).then_some(name)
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

#[cfg(test)]
mod test {
    use super::{cpp_name_is_the_rust_ident, get_called_function, ParseForeignMod};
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

    /// A variable in an anonymous namespace is named by the enclosing scope,
    /// at global and at namespace scope, on Linux, Darwin and Windows.
    #[test]
    fn test_anonymous_namespace_variable_symbols_name_the_variable() {
        assert!(names_the_variable("\u{1}_ZN12_GLOBAL__N_18global_sE", &[]));
        assert!(names_the_variable("\u{1}__ZN12_GLOBAL__N_18global_sE", &[]));
        assert!(names_the_variable(
            "\u{1}_ZN12_GLOBAL__N_18global_sB5cxx11E",
            &[]
        ));
        assert!(names_the_variable(
            "\u{1}_ZN2ns12_GLOBAL__N_18global_sE",
            &["ns"]
        ));
        assert!(names_the_variable("\u{1}?global_s@?A0x1b2c3d4e@@3HB", &[]));
        assert!(names_the_variable(
            "\u{1}?global_s@?A0x1b2c3d4e@ns@@3HB",
            &["ns"]
        ));
        assert!(!names_the_variable("\u{1}_ZN12_GLOBAL__N_18global_tE", &[]));
        assert!(!names_the_variable(
            "\u{1}_ZN2ns12_GLOBAL__N_18global_sE",
            &[]
        ));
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

    /// Internal linkage puts an `L` before the variable's own component.
    #[test]
    fn test_internal_variable_symbols_name_the_variable() {
        assert!(names_the_variable("\u{1}_ZL8global_s", &[]));
        assert!(names_the_variable("\u{1}__ZL8global_s", &[]));
        assert!(names_the_variable("\u{1}_ZN2nsL8global_sE", &["ns"]));
        assert!(names_the_variable("\u{1}_ZN2nsL8global_sB5cxx11E", &["ns"]));
        assert!(names_the_variable("\u{1}_ZL8global_sB5cxx11", &[]));
        assert!(!names_the_variable("\u{1}_ZL8global_t", &[]));
        assert!(!names_the_variable("\u{1}_ZN2nsL8global_sE", &["other"]));
        assert!(!names_the_variable("\u{1}_ZN2nsL8global_s", &["ns"]));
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
        let mut converter = ParseForeignMod::new(
            Namespace::new(),
            &results,
            std::collections::HashMap::new(),
            indexmap::IndexSet::new(),
        );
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
