// Copyright 2020 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

mod associated_consts;
mod bindgen_sanitizer;
mod captured_bindings;
mod fun_codegen;
mod function_wrapper_rs;
mod impl_item_creator;
mod lifetime;
mod namespace_organizer;
mod non_pod_struct;
mod tidy;
pub mod unqualify;
mod utils;

use crate::attributes::CarriedAttributes;
use crate::conversion::analysis::tdef::TypedefAnalysis;
use crate::conversion::class_graph::{BaseNaming, ClassGraph, HasPodAnalysis, Unseen};
use crate::conversion::exception_classes::{ExceptionClasses, ExceptionEntry};
use crate::conversion::generated_names;
use crate::conversion::iterables::{
    ContainerLookup, ContainerMutation, ContainerNew, ContainerSize, IterableEntry, IterableOrigin,
    Iterables, KeyedShim, MutatorShims, PairAccessors,
};
use crate::conversion::name_index::{Kind as NameKind, LocalNames};
use crate::conversion::refusal::{stub_cpp_name_doc, stub_doc, Note};
use crate::conversion::std_containers::{Mutator, Operand, Withheld};
use crate::conversion::{CppName, ScopeKind};
use crate::vendored_bindgen::callbacks::SpecialMemberKind;
use crate::vendored_bindgen::callbacks::Visibility as CppVisibility;
use indexmap::map::IndexMap as HashMap;
use indexmap::set::IndexSet as HashSet;
use std::fmt::Write as _;

use autocxx_parser::{CallbackScope, ExternCppType, IncludeCppConfig, RustFun, UnsafePolicy};

use itertools::Itertools;
use proc_macro2::{Span, TokenStream};
use syn::{
    parse_quote, punctuated::Punctuated, token::Comma, Attribute, Expr, FnArg, ForeignItem,
    ForeignItemFn, Generics, Ident, ImplItem, Item, ItemForeignMod, ItemMod, TraitItem, Type,
    TypePath,
};
use utils::{find_output_mod_root, generate_cxx_use_stmt, generate_cxx_use_stmt_for_id};

use crate::{
    conversion::array_witness::{array_element_witnesses, witness_name},
    conversion::codegen_rs::unqualify::{unqualify_params, unqualify_ret_type, unqualify_type},
    conversion::layout_assertions::LayoutAssertion,
    minisyn::minisynize_punctuated,
    types::{make_ident, Namespace, QualifiedName},
};
use impl_item_creator::create_impl_items;
pub use impl_item_creator::CXX_OWN_VECTOR_ELEMENTS;

use self::{
    fun_codegen::{gen_function, FunctionNaming},
    namespace_organizer::{HasNs, NamespaceEntries},
};

use super::{
    analysis::{
        abstract_types::{nested_abstract_classes, AbstractThroughInstantiation},
        bridge_type_names::BridgeTypeNames,
        doc_label::make_doc_attrs,
        fun::{
            closure_glue, context_closure_glue, function_pointer_glue, function_value_types,
            function_wrapper::{ClosureGlue, ContextGlue, TypeConversionPolicy},
            FnKind, FnPhase, PodAndDepAnalysis, ReceiverMutability, SubclassAnalysis,
        },
        pod::{describe_instantiation_bases, InstantiationBaseUses, PodAnalysis},
        tdef::{resolve_typedefs, typedef_targets},
        using_reexports::{reexported_items, UsingReExport},
    },
    api::{
        bridge_alias_name, holder_companion_base, is_named_by_directive, map_cursor_name,
        map_iterator_name, named_per_bridge, AnalysisPhase, Api, ConcreteProvenance, ConstRefShim,
        CopiedEnum, CustomPtrShim, EnumConstruction, EnumUnderlying, HolderSurface,
        ImportedDefinition, InsertedValue, MapConstruction, MapContainer, MapLookup, MapShim,
        MutableValue, NestedCppNames, SharedPtrShim, SubclassName, TypeKind, UniquePtrShim,
        VectorShim, WeakPtrShim,
    },
    convert_error::ErrorContextType,
    derives::DeriveRequests,
    doc_attr::get_doc_attrs,
    parse::unescaped_keyword,
};
use super::{
    api::{ApiName, Provenance, RustSubclassFnDetails, SuperclassMethod, TraitImplSignature},
    apivec::ApiVec,
    codegen_cpp::type_to_cpp::CppNameMap,
};
use super::{convert_error::ErrorContext, ConvertErrorFromCpp, RsCodegenInputs};
use quote::quote;

/// An entry which needs to go into an `impl` block for a given type.
struct ImplBlockDetails {
    item: ImplItem,
    ty: Type,
}

struct TraitImplBlockDetails {
    item: TraitItem,
    key: TraitImplSignature,
}

/// Names the `_supers` trait item by which a subclass calls each of these
/// methods' superclass implementations, in the same order as `methods`.
///
/// Ordinarily that's `foo_super` for `foo`, matching the peer class method it
/// forwards to. But a superclass may perfectly well have a method called
/// `foo_super` of its own, and then the `_methods` trait - which inherits from
/// `_supers` - would carry two items of that name and neither could be called.
/// So the name is marked with `autocxx` until it's free of the superclass's
/// own methods and of the names already handed out. Named once per
/// superclass, in [`SuperclassTraitContents::super_names`].
fn super_fn_names(methods: &[SuperclassMethod]) -> Vec<Ident> {
    let mut members = LocalNames::past(methods.iter().map(|m| m.name.to_string()));
    methods
        .iter()
        .map(|m| {
            let method = m.name.to_string();
            let name =
                members.allocate_by(0, |marks| generated_names::super_fn_marked(&method, marks));
            make_ident(name).0
        })
        .collect()
}

/// How the Rust type of a superclass holds the C++ object, which decides how
/// its `sync` trait impl turns `&self` into the mutable receiver a non-`const`
/// method's binding takes.
#[derive(Clone, Copy)]
enum SuperclassStorage {
    /// autocxx's wrapper from `non_pod_struct::generate_opaque_type`:
    /// `repr(transparent)` over `_hidden_contents`, an `UnsafeCell` spanning
    /// every byte of the object. A POD type lands here too, but it has no
    /// virtual methods, so there is no receiver to make for it.
    InUnsafeCell,
    /// cxx's opaque `type T;`, zero-sized in Rust.
    ZeroSized,
}

/// What one C++ superclass contributes to the `_methods` and `_supers` traits
/// named after it.
#[derive(Default)]
struct SuperclassTraitContents {
    /// The virtual methods a Rust subclass may override, in the order the
    /// traits list them.
    methods: Vec<SuperclassMethod>,
    /// Whether the superclass itself can implement those traits, which it can
    /// only do by forwarding each method to its own binding for that method.
    /// See <https://github.com/google/autocxx/issues/609>.
    superclass_implements_traits: bool,
    /// The C++ names of the virtual methods with an implementation the
    /// superclass inherits which are no items of the traits, because no
    /// `override_inherited!` directive names them.
    inherited_left_out: Vec<String>,
    /// Whether some Rust subclass of it is `sync`, which takes the
    /// `_sync_methods` and `_sync_supers` traits as well.
    has_sync_subclass: bool,
    /// The Rust names of the virtual methods no Rust subclass may override,
    /// each with why.
    not_overridable: Vec<(String, String)>,
    /// The name of each of `methods`' item in the `_supers` trait, in the
    /// same order: see [`super_fn_names`].
    super_names: Vec<Ident>,
}

impl SuperclassTraitContents {
    /// Each method, with the name of its item in the `_supers` trait.
    fn methods_with_super_names(&self) -> impl Iterator<Item = (&SuperclassMethod, &Ident)> {
        self.methods.iter().zip(&self.super_names)
    }
}

/// The Rust names of the methods which codegen will really emit, grouped by
/// the type they're implemented on and limited to the types `wanted` asks
/// about. Analysis records a good many methods it then declines to make
/// callable - a protected one, say - so this is the only trustworthy answer to
/// "can generated code call `Type::method`?".
pub fn emitted_method_names(
    apis: &ApiVec<FnPhase>,
    wanted: impl Fn(&QualifiedName) -> bool,
) -> HashMap<&QualifiedName, HashSet<&str>> {
    let mut results: HashMap<&QualifiedName, HashSet<&str>> = HashMap::new();
    for api in apis.iter() {
        if let Api::Function { analysis, .. } = api {
            // Keep in step with the same test at the top of `gen_function`.
            if analysis.ignore_reason.is_err() || !analysis.externally_callable {
                continue;
            }
            if let FnKind::Method { impl_for, .. } = &analysis.kind {
                if wanted(impl_for) {
                    results
                        .entry(impl_for)
                        .or_default()
                        .insert(analysis.rust_name.as_str());
                }
            }
        }
    }
    results
}

/// For each class whose own bases bindgen named but whose ancestry reaches a
/// class the graph does not see all the bases of, the first such class. Name
/// lookup through the class meets it on the way to any inherited name it does
/// not settle first, which then binds nothing.
///
/// Taken from the classes functions were analyzed among: garbage collection
/// drops a base which is not generated, whose inherited members are bound.
pub(crate) fn unseen_ancestry<P>(apis: &ApiVec<P>) -> HashMap<QualifiedName, Unseen>
where
    P: AnalysisPhase<TypedefAnalysis = TypedefAnalysis>,
    P::StructAnalysis: HasPodAnalysis,
{
    let graph = ClassGraph::of(apis);
    // Each base of such a class bindgen does not name is an instantiation
    // `instantiable!` binds, whose members the class reaches as its own.
    let instantiations_described: HashSet<&QualifiedName> = apis
        .iter()
        .filter_map(|api| match api {
            Api::Struct { name, analysis, .. } => {
                let uses = &analysis.pod().instantiation_base_uses;
                (!uses.uses.is_empty() && uses.claims_special_members()).then_some(&name.name)
            }
            _ => None,
        })
        .collect();
    apis.iter()
        .filter_map(|api| match api {
            Api::Struct { name, .. } if !graph.has_unnamed_base(&name.name) => {
                let unseen = graph
                    .self_and_ancestors_past(&name.name, BaseNaming::Reported, |class| {
                        instantiations_described.contains(class)
                    })
                    .unseen?;
                Some((name.name.clone(), unseen))
            }
            _ => None,
        })
        .collect()
}

/// The types a function's by-value return is constructed into Rust storage
/// for, by placement.
fn constructed_into_rust_storage(apis: &ApiVec<FnPhase>) -> HashSet<QualifiedName> {
    apis.iter()
        .filter_map(|api| match api {
            Api::Function { analysis, .. } if analysis.ignore_reason.is_ok() => Some(analysis),
            _ => None,
        })
        .flat_map(|analysis| analysis.param_details.iter())
        .filter(|param| param.is_placement_return_destination)
        .filter_map(|param| match &param.conversion {
            TypeConversionPolicy::Pointer { pointer, .. } => match pointer.pointee() {
                Type::Path(typ) => Some(QualifiedName::from_type_path(typ)),
                _ => None,
            },
            TypeConversionPolicy::Whole { .. } => None,
        })
        .collect()
}

fn get_string_items() -> Vec<Item> {
    [
        Item::Trait(parse_quote! {
            /// A trait to be implemented by any type that can be turned
            /// into a C++ string.
            /// This trait is generated once per autocxx FFI mod and each
            /// implementation is incompatible and separate, because each
            /// will use a function generated independently for each mod
            /// in order to do the actual conversion to a C++ string.
            pub trait ToCppString {
                /// Convert `self` into a C++ string in a [`cxx::UniquePtr`].
                fn into_cpp(self) -> cxx::UniquePtr<cxx::CxxString>;
            }
        }),
        // We can't just impl<T: AsRef<str>> ToCppString for T
        // because the compiler says that this trait could be implemented
        // in future for cxx::UniquePtr<cxx::CxxString>. Fair enough.
        Item::Impl(parse_quote! {
            impl ToCppString for &str {
                fn into_cpp(self) -> cxx::UniquePtr<cxx::CxxString> {
                    make_string(self)
                }
            }
        }),
        Item::Impl(parse_quote! {
            impl ToCppString for ::std::string::String {
                fn into_cpp(self) -> cxx::UniquePtr<cxx::CxxString> {
                    make_string(&self)
                }
            }
        }),
        Item::Impl(parse_quote! {
            impl ToCppString for &::std::string::String {
                fn into_cpp(self) -> cxx::UniquePtr<cxx::CxxString> {
                    make_string(self)
                }
            }
        }),
        Item::Impl(parse_quote! {
            impl ToCppString for cxx::UniquePtr<cxx::CxxString> {
                fn into_cpp(self) -> cxx::UniquePtr<cxx::CxxString> {
                    self
                }
            }
        }),
        Item::Trait(parse_quote! {
            /// A trait implemented by anything a C++ `std::string_view`
            /// parameter can be built over.
            ///
            /// A `string_view` is a borrowed (pointer, length) pair, so what
            /// crosses is the bytes, lent for the duration of the one call.
            /// Nothing here copies: the view is built in C++ over the caller's
            /// own bytes.
            ///
            /// Which is as long as the bytes are promised for. C++ which
            /// copies the view somewhere outliving the call - into a member,
            /// into a global - is left holding a dangling one, exactly as it
            /// would be if it kept the `const char*` out of a
            /// `const std::string&` parameter. autocxx cannot see that
            /// happen, so it is part of what the caller vouches for in
            /// `safety!`; a function which keeps what it is lent wants an
            /// owned `std::string` parameter instead.
            ///
            /// The bytes are bytes, not text. C++ puts no encoding
            /// requirement on a `string_view` and neither does this, which is
            /// why `&[u8]` is implemented alongside `&str`.
            pub trait AsCppStringView {
                /// The bytes the C++ `std::string_view` will be built over.
                fn as_string_view_bytes(&self) -> &[u8];
            }
        }),
        // As with `ToCppString` above, a blanket impl over `AsRef<[u8]>` would
        // forbid the inherent ones the compiler cannot yet rule out.
        Item::Impl(parse_quote! {
            impl AsCppStringView for &str {
                fn as_string_view_bytes(&self) -> &[u8] {
                    ::core::primitive::str::as_bytes(self)
                }
            }
        }),
        Item::Impl(parse_quote! {
            impl AsCppStringView for ::std::string::String {
                fn as_string_view_bytes(&self) -> &[u8] {
                    ::core::primitive::str::as_bytes(self)
                }
            }
        }),
        Item::Impl(parse_quote! {
            impl AsCppStringView for &::std::string::String {
                fn as_string_view_bytes(&self) -> &[u8] {
                    ::core::primitive::str::as_bytes(self)
                }
            }
        }),
        Item::Impl(parse_quote! {
            impl AsCppStringView for &[u8] {
                fn as_string_view_bytes(&self) -> &[u8] {
                    self
                }
            }
        }),
        Item::Impl(parse_quote! {
            impl AsCppStringView for ::std::vec::Vec<u8> {
                fn as_string_view_bytes(&self) -> &[u8] {
                    self
                }
            }
        }),
        // A C++ string lends its own bytes, so passing one to a `string_view`
        // parameter needs no copy and no round trip through Rust.
        Item::Impl(parse_quote! {
            impl AsCppStringView for &cxx::CxxString {
                fn as_string_view_bytes(&self) -> &[u8] {
                    cxx::CxxString::as_bytes(self)
                }
            }
        }),
    ]
    .to_vec()
}

/// Type which handles generation of Rust code.
/// In practice, much of the "generation" involves connecting together
/// existing lumps of code within the Api structures.
pub struct RsCodeGenerator<'a> {
    unsafe_policy: &'a UnsafePolicy,
    include_list: &'a [String],
    bindgen_mod: ItemMod,
    original_name_map: CppNameMap,
    config: &'a IncludeCppConfig,
    header_name: Option<String>,
    names_duplicated_by_bindgen: &'a HashSet<QualifiedName>,
    /// See [`crate::conversion::ParseObservations::newtype_enums`].
    newtype_enums: &'a HashMap<QualifiedName, EnumUnderlying>,
    /// See [`crate::conversion::RsCodegenInputs::carried`].
    carried: &'a CarriedAttributes,
    bridge_type_names: &'a BridgeTypeNames,
    derive_requests: &'a DeriveRequests,
    exception_classes: &'a ExceptionClasses,
    iterables: &'a Iterables,
    /// See [`crate::conversion::RsCodegenInputs::memberless_instantiations`].
    memberless_instantiations: &'a HashMap<QualifiedName, QualifiedName>,
    /// See [`crate::conversion::RsCodegenInputs::layout_assertions`].
    layout_assertions: &'a HashMap<QualifiedName, LayoutAssertion>,
    /// See [`named_per_bridge`].
    named_per_bridge: HashSet<QualifiedName>,
    /// See [`function_value_types`].
    function_value_types: HashSet<QualifiedName>,
    /// The namespaces which are modules of the output. Only a macro's constant
    /// can have the name of one: C++ gives it to nothing else.
    modules: HashSet<QualifiedName>,
    /// See [`constructed_into_rust_storage`].
    constructed_into_rust_storage: HashSet<QualifiedName>,
    /// See [`unseen_ancestry`].
    unseen_ancestry: &'a HashMap<QualifiedName, Unseen>,
    /// See [`crate::conversion::RsCodegenInputs::using_reexports`].
    using_reexports: &'a [UsingReExport],
}

impl<'a> RsCodeGenerator<'a> {
    /// Generate code for a set of APIs that was discovered during parsing.
    pub(crate) fn generate_rs_code(
        all_apis: ApiVec<FnPhase>,
        unsafe_policy: &'a UnsafePolicy,
        include_list: &'a [String],
        bindgen_mod: ItemMod,
        config: &'a IncludeCppConfig,
        header_name: Option<String>,
        inputs: &'a RsCodegenInputs<'a>,
    ) -> Vec<Item> {
        let named_per_bridge = named_per_bridge(&all_apis, config);
        let c = Self {
            unsafe_policy,
            include_list,
            bindgen_mod,
            original_name_map: CppNameMap::new_from_apis(
                &all_apis,
                &inputs.parse_observations.shadowed_types,
                &inputs.parse_observations.shadowed_classes,
                &inputs.parse_observations.exposed_types,
            )
            .with_namespace_spellings(inputs.parse_observations.namespace_spellings.clone())
            .with_nested_abstract_aliases(
                &nested_abstract_classes(&all_apis),
                inputs.nested_abstract_aliases,
            ),
            config,
            header_name,
            names_duplicated_by_bindgen: &inputs.parse_observations.names_duplicated_by_bindgen,
            newtype_enums: &inputs.parse_observations.newtype_enums,
            carried: inputs.carried,
            bridge_type_names: inputs.bridge_type_names,
            derive_requests: inputs.derive_requests,
            exception_classes: inputs.exception_classes,
            iterables: inputs.iterables,
            memberless_instantiations: inputs.memberless_instantiations,
            layout_assertions: inputs.layout_assertions,
            named_per_bridge,
            function_value_types: function_value_types(&all_apis).into_keys().collect(),
            modules: namespaces_of(&all_apis),
            constructed_into_rust_storage: constructed_into_rust_storage(&all_apis),
            unseen_ancestry: inputs.unseen_ancestry,
            using_reexports: inputs.using_reexports,
        };
        c.rs_codegen(all_apis)
    }

    fn rs_codegen(mut self, all_apis: ApiVec<FnPhase>) -> Vec<Item> {
        // ... and now let's start to generate the output code.
        // First off, when we generate structs we may need to add some methods
        // if they're superclasses.
        let methods_by_superclass = self.accumulate_superclass_methods(&all_apis);
        let peer_constructors = decide_peer_constructors(&all_apis, self.unsafe_policy);
        let non_pod_types = find_non_pod_types(&all_apis);
        let concrete_typedefs = find_concrete_typedefs(&all_apis);
        let types_with_no_rust_storage = find_types_with_no_rust_storage(&all_apis);
        let array_element_witnesses = array_element_witnesses(&all_apis);
        let layout_assertions = self.layout_assertions;
        let newtype_enum_fields = newtype_enum_fields(self.newtype_enums);
        let unbound_function_pointer_fields: HashMap<QualifiedName, Vec<(String, String)>> =
            all_apis
                .iter()
                .filter_map(|api| match api {
                    Api::Struct { name, analysis, .. }
                        if !analysis.pod.unbound_function_pointer_fields.is_empty() =>
                    {
                        Some((
                            name.name.clone(),
                            analysis.pod.unbound_function_pointer_fields.clone(),
                        ))
                    }
                    _ => None,
                })
                .collect();
        let closures = closure_glue(&all_apis);
        let (stateless_closures, uses_function_pointers) = function_pointer_glue(&all_apis);
        let context_closures = context_closure_glue(&all_apis);
        let reexported = reexported_items(&all_apis);
        // Now let's generate the Rust code.
        let (mut rs_codegen_results_and_namespaces, additional_cpp_needs): (Vec<_>, Vec<_>) =
            all_apis
                .into_iter()
                .map(|api| {
                    let more_cpp_needed = api.needs_cpp_codegen();
                    let name = api.name().clone();
                    let mut gen = self.generate_rs_for_api(
                        api,
                        &methods_by_superclass,
                        &peer_constructors,
                        &non_pod_types,
                        &concrete_typedefs,
                        &types_with_no_rust_storage,
                    );
                    if let Some(assertion) = layout_assertions.get(&name) {
                        if assertion.assert_rust {
                            let cpp_name = self.original_name_map.cpp_name(&name).written();
                            gen.output_mod_items
                                .push(Self::generate_layout_assertion(&name, &cpp_name, assertion));
                        }
                    }
                    if let Some(entry) = self.iterables.for_range(&name) {
                        self.generate_iterable(entry, &mut gen);
                    }
                    if let Some(new) = self.iterables.construction_of(&name) {
                        self.generate_container_new(&name, new, &mut gen);
                    }
                    if let Some(size) = self.iterables.size_of(&name) {
                        self.generate_container_size(&name, size, &mut gen);
                    }
                    if let Some(accessors) = self.iterables.accessors_of(&name) {
                        self.generate_pair_accessors(&name, accessors, &mut gen);
                    }
                    if let Some(lookup) = self.iterables.lookup_of(&name) {
                        self.generate_container_lookup(&name, lookup, &mut gen);
                    }
                    if let Some(mutation) = self.iterables.mutation_of(&name) {
                        self.generate_container_mutation(&name, mutation, &mut gen);
                    }
                    ((name, gen), more_cpp_needed)
                })
                .unzip();
        let reexports =
            self.generate_using_reexports(&reexported, &rs_codegen_results_and_namespaces);
        rs_codegen_results_and_namespaces.extend(reexports);
        // First, the hierarchy of mods containing lots of 'use' statements
        // and other items which are the final API exposed as 'ffi'.
        let mut output_mod_items = Self::generate_final_output_namespace(
            &rs_codegen_results_and_namespaces,
            !self.config.exclude_utilities(),
        );
        // Both of the above ('use' hierarchy and bindgen mod) are organized into
        // sub-mods by namespace. From here on, things are flat.
        let (_, rs_codegen_results): (Vec<_>, Vec<_>) =
            rs_codegen_results_and_namespaces.into_iter().unzip();
        let (extern_c_mod_items, extern_rust_mod_items, all_items, bridge_items): (
            Vec<_>,
            Vec<_>,
            Vec<_>,
            Vec<_>,
        ) = rs_codegen_results
            .into_iter()
            .map(|api| {
                (
                    api.extern_c_mod_items,
                    api.extern_rust_mod_items,
                    api.global_items,
                    api.bridge_items,
                )
            })
            .multiunzip();
        // Items for the [cxx::bridge] mod...
        let mut bridge_items: Vec<Item> = bridge_items.into_iter().flatten().collect();
        // Things to include in the "extern "C"" mod passed within the cxx::bridge
        let mut extern_c_mod_items: Vec<ForeignItem> =
            extern_c_mod_items.into_iter().flatten().collect();
        // The same for extern "Rust"
        let mut extern_rust_mod_items: Vec<ForeignItem> =
            extern_rust_mod_items.into_iter().flatten().collect();
        // And a list of global items to include at the top level.
        let mut all_items: Vec<Item> = all_items.into_iter().flatten().collect();
        // And finally any C++ we need to generate. And by "we" I mean autocxx not cxx.
        // A witness is C++ autocxx writes, so the bridge has to include the
        // header it is written into even where nothing else needed one.
        let has_additional_cpp_needs = additional_cpp_needs.into_iter().any(std::convert::identity)
            || !array_element_witnesses.is_empty()
            // As are the `exception!` classes' holder and its functions.
            || !self.exception_classes.is_empty()
            // And the `iterable!` shims.
            || !self.iterables.is_empty()
            // Each type's C++ half is written into that header too.
            || !layout_assertions.is_empty()
            // And the typedefs naming types through an alias, which the
            // bridge names.
            || self.original_name_map.unshadowing_aliases().next().is_some();
        extern_c_mod_items.extend(self.build_include_foreign_items(has_additional_cpp_needs));
        // The by-value use which tells cxx an array element is trivially
        // movable. No Rust caller can reach one: the bridge mod is private and
        // no `use` re-exports them, so they appear in neither the API nor the
        // documentation. The C++ definition is an ordinary function at global
        // scope, and callable as one; it does nothing. See
        // `array_element_witnesses`.
        extern_c_mod_items.extend(array_element_witnesses.iter().map(|name| {
            let witness = make_ident(witness_name(self.config, name));
            let id = self.bridge_type_names.get(name);
            parse_quote! {
                #[doc(hidden)]
                fn #witness(_: #id);
            }
        }));
        let (exception_bridge_items, exception_items) = self.generate_exception_classes();
        extern_c_mod_items.extend(exception_bridge_items);
        all_items.extend(exception_items);
        for glue in &closures {
            let (bridge_items, items) = self.generate_closure(glue);
            extern_rust_mod_items.extend(bridge_items);
            all_items.extend(items);
        }
        for glue in &stateless_closures {
            all_items.extend(Self::generate_stateless_closure(glue));
        }
        let mut context_items = HashSet::new();
        for glue in &context_closures {
            all_items.extend(
                Self::generate_context_closure(glue)
                    .into_iter()
                    .filter(|(name, _)| context_items.insert(name.clone()))
                    .map(|(_, item)| item),
            );
        }
        if uses_function_pointers {
            // The bridge carries a function pointer as a `*mut c_void`.
            all_items.push(parse_quote! {
                const _: () = assert!(
                    ::core::mem::size_of::<*const ()>()
                        == ::core::mem::size_of::<unsafe extern "C" fn()>(),
                    "autocxx passes a function pointer as a pointer, which is a different size on this target"
                );
            });
        }
        // We will always create an extern "C" mod even if bindgen
        // didn't generate one, e.g. because it only generated types.
        // We still want cxx to know about those types.
        let mut extern_c_mod: ItemForeignMod = parse_quote!(
            extern "C++" {}
        );
        extern_c_mod.items.append(&mut extern_c_mod_items);
        bridge_items.push(Self::make_foreign_mod_unsafe(&extern_c_mod));
        let mut extern_rust_mod: ItemForeignMod = parse_quote!(
            extern "Rust" {}
        );
        extern_rust_mod.items.append(&mut extern_rust_mod_items);
        bridge_items.push(Item::ForeignMod(extern_rust_mod));
        // The extensive use of parse_quote here could end up
        // being a performance bottleneck. If so, we might want
        // to set the 'contents' field of the ItemMod
        // structures directly.
        bindgen_sanitizer::collapse_colliding_type_names(
            &mut self.bindgen_mod,
            self.names_duplicated_by_bindgen,
        );
        bindgen_sanitizer::remove_unbound_type_aliases(&mut self.bindgen_mod);
        bindgen_sanitizer::allow_improper_ctypes_on_variables(&mut self.bindgen_mod);
        let named_outside = bindgen_sanitizer::NamedOutside::of(
            all_items
                .iter()
                .chain(&bridge_items)
                .chain(&output_mod_items),
        );
        bindgen_sanitizer::remove_unused_functions(&mut self.bindgen_mod, &named_outside);
        bindgen_sanitizer::remove_unused_variables(&mut self.bindgen_mod, &named_outside);
        bindgen_sanitizer::remove_va_list_records(&mut self.bindgen_mod, &named_outside);
        bindgen_sanitizer::remove_zero_filling_defaults(&mut self.bindgen_mod);
        bindgen_sanitizer::normalise_newtype_enums(&mut self.bindgen_mod, &newtype_enum_fields);
        bindgen_sanitizer::unbind_function_pointer_fields(
            &mut self.bindgen_mod,
            &unbound_function_pointer_fields,
        );
        bindgen_sanitizer::simplify_bitfield_transmutes(&mut self.bindgen_mod);
        bindgen_sanitizer::add_requested_derives(&mut self.bindgen_mod, self.derive_requests);
        Self::add_field_offset_assertions(
            &mut self.bindgen_mod,
            &self.original_name_map,
            layout_assertions,
        );
        bindgen_sanitizer::add_carried_attributes(&mut self.bindgen_mod, self.carried);
        self.bindgen_mod.vis = parse_quote! {};
        tidy::wrap_unsafe_calls_in_bindgen_fns(&mut self.bindgen_mod);
        tidy::tidy_bitfield_unit(&mut self.bindgen_mod);
        self.bindgen_mod.attrs.push(parse_quote! {
            #[doc = "A private mod containing the bindings generated by `bindgen`. Do not use the contents directly - the useful parts will be re-exported into the main FFI mod."]
        });
        all_items.push(Item::Mod(self.bindgen_mod));
        all_items.push(Item::Mod(parse_quote! {
            /// A private mod containing the bindings generated by [`cxx`]. Do not use the contents directly - the useful parts will be re-exported into the main FFI mod.
            #[cxx::bridge]
            mod cxxbridge {
                #(#bridge_items)*
            }
        }));

        all_items.push(Item::Use(parse_quote! {
            #[allow(unused_imports)]
            use bindgen::root;
        }));
        let ffi_mod_name = self.config.get_mod_name();
        all_items.push(Item::Use(parse_quote! {
            #[allow(unused_imports)]
            use super::#ffi_mod_name as output;
        }));
        all_items.append(&mut output_mod_items);
        captured_bindings::rename_captured_bindings(&mut all_items, &ffi_mod_name.to_string());
        tidy::end_unit_tails(&mut all_items);
        tidy::elide_single_lifetimes(&mut all_items);
        tidy::document_unsafe_fns(
            &mut all_items,
            matches!(self.unsafe_policy, UnsafePolicy::AllFunctionsUnsafe),
        );
        tidy::self_in_impls(&mut all_items);
        tidy::prune_unused_imports(&mut all_items);
        all_items
    }

    /// The bridge's name for the C++ holder of the copies a `throws!`
    /// function's wrapper makes, where the block registers `exception!`
    /// classes. See `CppCodeGenerator::generate_exception_capture`.
    fn exception_copies(&self) -> Option<Ident> {
        (!self.exception_classes.is_empty())
            .then(|| make_ident(generated_names::exception_copies(self.config)).0)
    }

    /// The bridge declarations and the items an `autocxx::Exception` needs to
    /// hand over what this block's `exception!` registers: the holder's type
    /// and its destroy function, the static which describes the holder and
    /// identifies the block, an `ExceptionClass` impl per class naming its
    /// entry and an `ExceptionType` impl per enum. Strings and scalars use
    /// autocxx's own impls, finding their entries in the static. Nothing
    /// where nothing is registered.
    fn generate_exception_classes(&self) -> (Vec<ForeignItem>, Vec<Item>) {
        let Some(copies) = self.exception_copies() else {
            return (Vec::new(), Vec::new());
        };
        let destroy = make_ident(generated_names::exception_destroy(self.config));
        let classes_static = make_ident(generated_names::EXCEPTION_CLASSES_STATIC);
        let count = self.exception_classes.iter().count();
        let bridge_items = vec![
            parse_quote! {
                #[doc(hidden)]
                pub type #copies;
            },
            parse_quote! {
                #[doc(hidden)]
                pub unsafe fn #destroy(copies: *mut #copies);
            },
        ];
        let values: Vec<TokenStream> = self
            .exception_classes
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| match entry {
                ExceptionEntry::Scalar { rust, .. } => Some(quote! {
                    autocxx::ExceptionValue::new::<#rust>(#index)
                }),
                ExceptionEntry::Text(_) => Some(quote! {
                    autocxx::ExceptionValue::new::<cxx::CxxString>(#index)
                }),
                ExceptionEntry::Class(_) | ExceptionEntry::Enum(..) => None,
            })
            .collect();
        let classes = if values.is_empty() {
            quote! {
                // SAFETY: the C++ destroy function deletes each of the
                // `#count` entries as the class it was copied as, then the
                // holder.
                unsafe { autocxx::ExceptionClasses::new(#count, destroy) }
            }
        } else {
            quote! {
                // SAFETY: the C++ destroy function deletes each class and
                // string entry of the `#count` as what it was copied as, then
                // the holder. Each listed entry is null or holds what the
                // Rust type reads: a `std::string` allocated with `new` for
                // `CxxString`, else a value of the C++ type autocxx maps to
                // that Rust type, kept in the holder.
                unsafe {
                    autocxx::ExceptionClasses::with_values(#count, destroy, &[#(#values),*])
                }
            }
        };
        let mut items: Vec<Item> = vec![parse_quote! {
            #[doc(hidden)]
            static #classes_static: autocxx::ExceptionClasses = {
                unsafe fn destroy(copies: *mut ::core::ffi::c_void) {
                    // SAFETY: `ExceptionClasses::new` is told this destroys a
                    // holder of this block's copies, which is what it is
                    // handed and what the C++ function destroys.
                    unsafe { cxxbridge::#destroy(copies.cast()) }
                }
                #classes
            };
        }];
        items
            .extend(self.exception_classes.iter().enumerate().filter_map(
            |(index, entry)| match entry {
                ExceptionEntry::Class(name) => {
                    let id = self.bridge_type_names.get(name);
                    Some(parse_quote! {
                        // SAFETY: entry `#index` of this block's holder is filled by
                        // the capture function with a `new` copy of this class.
                        // `exception!` promises the copy may move between threads.
                        unsafe impl autocxx::ExceptionClass for cxxbridge::#id {
                            fn __autocxx_exception_classes() -> &'static autocxx::ExceptionClasses {
                                &#classes_static
                            }
                            fn __autocxx_exception_index() -> usize {
                                #index
                            }
                        }
                    })
                }
                ExceptionEntry::Enum(name, copied) => {
                    let id = self.bridge_type_names.get(name);
                    Some(exception_enum_impl(&id, copied, index, &classes_static))
                }
                ExceptionEntry::Scalar { .. } | ExceptionEntry::Text(_) => None,
            },
        ));
        (bridge_items, items)
    }

    /// The Rust half of an `iterable!` range, beside the range in its
    /// namespace's mod.
    fn generate_iterable(&self, entry: &IterableEntry, result: &mut RsCodegenResult) {
        let range = entry.range.get_final_ident();
        let bridge_range = self.bridge_type_names.get(&entry.range);
        let item = &entry.item;
        let bridge_item = unqualify_type(item.clone(), self.bridge_type_names);
        let cursor = make_ident(&entry.cursor);
        let iter = make_ident(&entry.iter);
        let next = make_ident(&entry.next);
        let iterator = make_ident(&entry.iterator);
        result.extern_c_mod_items.push(parse_quote! {
            #[doc(hidden)]
            type #cursor;
        });
        result.extern_c_mod_items.push(parse_quote! {
            #[doc(hidden)]
            fn #iter(range: &#bridge_range) -> UniquePtr<#cursor>;
        });
        result.extern_c_mod_items.push(parse_quote! {
            #[doc(hidden)]
            fn #next(cursor: Pin<&mut #cursor>) -> *const #bridge_item;
        });
        let (iterator_doc, iter_doc) = match &entry.origin {
            IterableOrigin::Requested(request) => (
                format!(
                    " The iterator `iter` returns for the range `iterable!(\"{request}\")` names. \
                     Yields a shared reference to each element in the order C++ iterates them. \
                     Neither Send nor Sync."
                ),
                format!(
                    " Every element of the range, in the order C++ iterates them, as references \
                     to the objects the range holds; `for item in &range` does the same.\n\n \
                     Generated by `iterable!(\"{request}\")`, whose promise covers every reference \
                     it yields. One C++ allocation per call, for the cursor. The iterator borrows \
                     the range until it is dropped; items borrow the range, not the iterator, so \
                     they may outlive it."
                ),
            ),
            IterableOrigin::Automatic(container) => {
                let container_name = container.cpp_name();
                let storage = container.storage_note();
                (
                    format!(
                        " The iterator `iter` returns for this `{container_name}`. Yields a shared \
                         reference to each element in the order C++ iterates them. Neither Send \
                         nor Sync.{}",
                        if entry.sized {
                            " An `ExactSizeIterator`: its `len` starts at the container's and \
                             counts down with each item."
                        } else {
                            ""
                        }
                    ),
                    format!(
                        " Every element of this `{container_name}`, in the order C++ iterates them, \
                         as references to the elements it holds; `for item in &container` does \
                         the same.\n\n Each reference borrows the container. Rust can mutate or \
                         destroy the container only through `Pin<&mut Self>` or by dropping its \
                         owner, and the borrow excludes both while it lives; C++ changing it behind \
                         a live borrow is excluded by autocxx's references policy. {storage} One C++ \
                         allocation per call, for the cursor. The iterator borrows the container \
                         until it is dropped; items borrow the container, not the iterator, so \
                         they may outlive it."
                    ),
                )
            }
        };
        // A container with `len` counts down what it has left to yield, as a
        // map's iterator does.
        let (remaining_field, remaining_init, yielded, exhausted, size_hint) = if entry.sized {
            (
                quote! { remaining: ::core::primitive::usize, },
                quote! { remaining: self.len(), },
                quote! { self.remaining = self.remaining.saturating_sub(1); },
                quote! { self.remaining = 0; },
                quote! {
                    fn size_hint(&self) -> (::core::primitive::usize, ::core::option::Option<::core::primitive::usize>) {
                        (self.remaining, ::core::option::Option::Some(self.remaining))
                    }
                },
            )
        } else {
            Default::default()
        };
        result.output_mod_items.push(parse_quote! {
            #[doc = #iterator_doc]
            pub struct #iterator<'a> {
                cursor: ::cxx::UniquePtr<cxxbridge::#cursor>,
                done: ::core::primitive::bool,
                #remaining_field
                range: ::core::marker::PhantomData<&'a #range>,
            }
        });
        result.output_mod_items.push(parse_quote! {
            impl<'a> ::core::iter::Iterator for #iterator<'a> {
                type Item = &'a #item;

                fn next(&mut self) -> ::core::option::Option<Self::Item> {
                    if self.done {
                        return ::core::option::Option::None;
                    }
                    let item = cxxbridge::#next(self.cursor.pin_mut());
                    if item.is_null() {
                        self.done = true;
                        #exhausted
                        return ::core::option::Option::None;
                    }
                    #yielded
                    // SAFETY: non-null, so the address of the lvalue the
                    // iterator yielded before advancing. For a range
                    // `iterable!` names, its promise makes that a valid,
                    // unmutated object of this type at that address for as
                    // long as the range is borrowed, which `'a` covers. For a
                    // standard container it is an element the container
                    // holds, which `'a` borrows shared: Rust reaches its
                    // mutation or destruction only through `Pin<&mut>` or by
                    // dropping its owner, both excluded for 'a; C++ doing
                    // either behind the borrow is excluded by the references
                    // policy; nothing else moves or frees an element of these
                    // containers (`StdContainer::storage_note`).
                    ::core::option::Option::Some(unsafe { &*item })
                }

                #size_hint
            }
        });
        // Exact where `size()` counts the elements `begin` to `end` walks.
        // Fused: once `next` answers null the iterator never calls it again.
        result
            .output_mod_items
            .extend(iterator_trait_impls(&iterator, entry.sized));
        // Keeps the range borrowed until the cursor, whose iterators a
        // checked standard library registers with the range, is destroyed.
        // Empty: the cursor is a field, destroyed as part of this drop.
        result.output_mod_items.push(parse_quote! {
            impl ::core::ops::Drop for #iterator<'_> {
                fn drop(&mut self) {}
            }
        });
        result.output_mod_items.push(into_iterator_impl(
            &range,
            &parse_quote! { &'a #item },
            &iterator,
        ));
        result.output_mod_items.push(parse_quote! {
            impl #range {
                #[doc = #iter_doc]
                pub fn iter(&self) -> #iterator<'_> {
                    #iterator {
                        cursor: cxxbridge::#iter(self),
                        done: false,
                        #remaining_init
                        range: ::core::marker::PhantomData,
                    }
                }
            }
        });
    }

    /// `new` of a standard container, beside it in its namespace's mod, as a
    /// map's.
    fn generate_container_new(
        &self,
        range: &QualifiedName,
        new: &ContainerNew,
        result: &mut RsCodegenResult,
    ) {
        let id = range.get_final_ident();
        let bridge_range = self.bridge_type_names.get(range);
        let shim = make_ident(&new.shim);
        result.extern_c_mod_items.push(parse_quote! {
            #[doc(hidden)]
            fn #shim() -> UniquePtr<#bridge_range>;
        });
        let doc = format!(
            " An empty `{}`, made on the C++ heap; if that allocation fails the process aborts.",
            new.container.cpp_name()
        );
        result.output_mod_items.push(parse_quote! {
            impl #id {
                #[doc = #doc]
                pub fn new() -> ::cxx::UniquePtr<Self> {
                    cxxbridge::#shim()
                }
            }
        });
    }

    /// `len` and `is_empty` of a standard container, beside it in its
    /// namespace's mod.
    fn generate_container_size(
        &self,
        range: &QualifiedName,
        size: &ContainerSize,
        result: &mut RsCodegenResult,
    ) {
        let id = range.get_final_ident();
        let bridge_range = self.bridge_type_names.get(range);
        let mut methods: Vec<ImplItem> = Vec::new();
        if let Some(len) = &size.len {
            let len = make_ident(len);
            result.extern_c_mod_items.push(parse_quote! {
                #[doc(hidden)]
                fn #len(container: &#bridge_range) -> usize;
            });
            methods.push(parse_quote! {
                #[doc = " The number of elements, as the container's `size()` counts them."]
                pub fn len(&self) -> ::core::primitive::usize {
                    cxxbridge::#len(self)
                }
            });
        }
        if let Some(is_empty) = &size.is_empty {
            let is_empty = make_ident(is_empty);
            result.extern_c_mod_items.push(parse_quote! {
                #[doc(hidden)]
                fn #is_empty(container: &#bridge_range) -> bool;
            });
            methods.push(parse_quote! {
                #[doc = " Whether the container has no elements, as its `empty()` says."]
                pub fn is_empty(&self) -> ::core::primitive::bool {
                    cxxbridge::#is_empty(self)
                }
            });
        }
        result.output_mod_items.push(parse_quote! {
            impl #id {
                #(#methods)*
            }
        });
    }

    /// The methods of a keyed container taking a key, beside it in its
    /// namespace's mod. A `std::string` key is any `autocxx::StringParam`,
    /// as a map's is.
    fn generate_container_lookup(
        &self,
        range: &QualifiedName,
        lookup: &ContainerLookup,
        result: &mut RsCodegenResult,
    ) {
        let id = range.get_final_ident();
        let bridge_range = self.bridge_type_names.get(range);
        let key = &lookup.key;
        let bridge_key = unqualify_type(key.clone(), self.bridge_type_names);
        let key_param: Type = if lookup.string {
            parse_quote! { impl autocxx::StringParam }
        } else {
            parse_quote! { &#key }
        };
        let container = lookup.container.cpp_name();
        let container_find = container_member(container, "find");
        let container_count = container_member(container, "count");
        let container_equal_range = container_member(container, "equal_range");
        let doc = |doc: String| {
            if lookup.string {
                format!("{doc}\n\n{}", map_string_key_doc())
            } else {
                doc
            }
        };
        let mut methods: Vec<ImplItem> = Vec::new();
        let mut method = |shim: &KeyedShim,
                          name: &str,
                          bridge_returns: Type,
                          returns: Type,
                          wrap: &dyn Fn(TokenStream) -> TokenStream,
                          doc: String| {
            let id = make_ident(&shim.shim);
            result.extern_c_mod_items.push(parse_quote! {
                #[doc(hidden)]
                fn #id(container: &#bridge_range, key: &#bridge_key) -> #bridge_returns;
            });
            let call = if let Some(str_shim) = &shim.str_shim {
                let str_id = make_ident(str_shim);
                result.extern_c_mod_items.push(parse_quote! {
                    #[doc(hidden)]
                    fn #str_id(container: &#bridge_range, key: &str) -> #bridge_returns;
                });
                string_param_call(&quote! { key }, &id, &str_id, &quote! {})
            } else {
                quote! { cxxbridge::#id(self, key) }
            };
            let name = make_ident(name);
            let body = wrap(call);
            methods.push(parse_quote! {
                #[doc = #doc]
                pub fn #name(&self, key: #key_param) -> #returns {
                    #body
                }
            });
        };
        let plain = |call: TokenStream| call;
        if let Some(contains) = &lookup.contains {
            method(
                contains,
                "contains",
                parse_quote! { bool },
                parse_quote! { bool },
                &plain,
                doc(format!(
                    " Whether the container holds an element whose key is `key`: one \
                     `{container_find}`."
                )),
            );
        }
        if let Some(count) = &lookup.count {
            method(
                count,
                "count",
                parse_quote! { usize },
                parse_quote! { usize },
                &plain,
                doc(format!(
                    " How many elements have the key `key`: one `{container_count}`, which \
                     walks every one of them, clamped to `usize::MAX` as `len` is."
                )),
            );
        }
        if let Some(get_all) = &lookup.get_all {
            let cursor = make_ident(&get_all.cursor);
            let next = make_ident(&get_all.next);
            let iterator = make_ident(&get_all.iterator);
            let item = &get_all.item;
            let storage = lookup.container.storage_note();
            let iterator_doc = format!(
                " The iterator `get_all` returns for this `{container}`. Yields a shared \
                 reference to each element with one key, in the order C++ iterates them. \
                 Neither Send nor Sync."
            );
            result.output_mod_items.push(parse_quote! {
                #[doc = #iterator_doc]
                pub struct #iterator<'a> {
                    cursor: ::cxx::UniquePtr<cxxbridge::#cursor>,
                    done: ::core::primitive::bool,
                    container: ::core::marker::PhantomData<&'a #id>,
                }
            });
            result.output_mod_items.push(parse_quote! {
                impl<'a> ::core::iter::Iterator for #iterator<'a> {
                    type Item = &'a #item;

                    fn next(&mut self) -> ::core::option::Option<Self::Item> {
                        if self.done {
                            return ::core::option::Option::None;
                        }
                        let item = cxxbridge::#next(self.cursor.pin_mut());
                        if item.is_null() {
                            self.done = true;
                            return ::core::option::Option::None;
                        }
                        // SAFETY: non-null, so the address of the lvalue the
                        // cursor's iterator yielded before advancing, between
                        // the ends `equal_range` returned: an element the
                        // container holds, which `'a` borrows shared. The
                        // key the walk was started with is not part of it.
                        // Rust reaches the container's mutation or
                        // destruction only through `Pin<&mut>` or by
                        // dropping its owner, both excluded for 'a; C++
                        // doing either behind the borrow is excluded by the
                        // references policy; nothing else moves or frees an
                        // element of these containers
                        // (`StdContainer::storage_note`).
                        ::core::option::Option::Some(unsafe { &*item })
                    }
                }
            });
            // Once `next` answers null the iterator never calls it again.
            result
                .output_mod_items
                .extend(iterator_trait_impls(&iterator, false));
            // Keeps the container borrowed until the cursor, whose iterators a
            // checked standard library registers with it, is destroyed.
            // Empty: the cursor is a field, destroyed as part of this drop.
            result.output_mod_items.push(parse_quote! {
                impl ::core::ops::Drop for #iterator<'_> {
                    fn drop(&mut self) {}
                }
            });
            let wrap = |call: TokenStream| {
                quote! {
                    #iterator {
                        cursor: #call,
                        done: false,
                        container: ::core::marker::PhantomData,
                    }
                }
            };
            method(
                &get_all.shim,
                "get_all",
                parse_quote! { UniquePtr<#cursor> },
                parse_quote! { #iterator<'_> },
                &wrap,
                doc(format!(
                    " Every element whose key is `key`, in the order C++ iterates them, as \
                     references to the elements this `{container}` holds: one \
                     `{container_equal_range}`, then a step per element.\n\n Each \
                     reference borrows the container, not `key`, which may go at once. Rust \
                     can mutate or destroy the container only through `Pin<&mut Self>` or by \
                     dropping its owner, and the borrow excludes both while it lives; C++ \
                     changing it behind a live borrow is excluded by autocxx's references \
                     policy. {storage} One C++ allocation per call, for the cursor."
                )),
            );
        }
        result.output_mod_items.push(parse_quote! {
            impl #id {
                #(#methods)*
            }
        });
    }

    /// The methods changing a standard container, beside it in its
    /// namespace's mod, each through `Pin<&mut Self>`. A `std::string` key is
    /// any `autocxx::StringParam`, as for the methods looking one up.
    fn generate_container_mutation(
        &self,
        range: &QualifiedName,
        mutation: &ContainerMutation,
        result: &mut RsCodegenResult,
    ) {
        let id = range.get_final_ident();
        let bridge_range = self.bridge_type_names.get(range);
        let container = mutation.container.cpp_name();
        let container_insert = container_member(container, "insert");
        let container_emplace = container_member(container, "emplace");
        let container_erase = container_member(container, "erase");
        let container_clear = container_member(container, "clear");
        let string = mutation
            .operand
            .as_ref()
            .is_some_and(|(_, form)| *form == InsertedValue::ByReference);
        let moved = mutation
            .operand
            .as_ref()
            .is_some_and(|(_, form)| *form == InsertedValue::Moved);
        let mut methods: Vec<ImplItem> = Vec::new();
        for (mutator, shim) in &mutation.mutators {
            if let (Mutator::Insert, Some(mapped), Some(key)) =
                (mutator, &mutation.mapped, &mutation.operand)
            {
                methods.push(self.generate_multimap_insert(
                    mutation,
                    &bridge_range,
                    shim,
                    key,
                    mapped,
                    result,
                ));
                continue;
            }
            let multi = mutation.container.is_multi();
            let (returns, bridge_returns, doc): (Option<Type>, Option<Type>, String) = match mutator
            {
                Mutator::TryInsert => (
                    Some(parse_quote! { ::core::primitive::bool }),
                    Some(parse_quote! { bool }),
                    format!(
                        " Inserts `value` if no element is equal to it, and answers whether it \
                         did: one `{container_insert}`. An element already there stays as it \
                         is."
                    ),
                ),
                Mutator::Insert => (
                    None,
                    None,
                    format!(
                        " Inserts `value`, beside any element equal to it: one \
                         `{container_emplace}`."
                    ),
                ),
                Mutator::Erase if multi => (
                    Some(parse_quote! { ::core::primitive::usize }),
                    Some(parse_quote! { usize }),
                    format!(
                        " Removes and destroys every element whose key is `key`, and answers \
                         how many there were: one `{container_erase}`, clamped to \
                         `usize::MAX` as `len` is."
                    ),
                ),
                Mutator::Erase => (
                    Some(parse_quote! { ::core::primitive::bool }),
                    Some(parse_quote! { bool }),
                    format!(
                        " Removes and destroys the element whose key is `key`, and answers \
                         whether there was one: one `{container_erase}`."
                    ),
                ),
                Mutator::Clear => (
                    None,
                    None,
                    format!(" Removes and destroys every element: one `{container_clear}`."),
                ),
                Mutator::PushBack | Mutator::PushFront => {
                    let (end, emplace) = match mutator {
                        Mutator::PushBack => ("back", "emplace_back"),
                        _ => ("front", "emplace_front"),
                    };
                    let emplace = container_member(container, emplace);
                    (
                        None,
                        None,
                        format!(" Adds `value` at the {end}: one `{emplace}`."),
                    )
                }
                Mutator::PopBack | Mutator::PopFront => {
                    let (end, pop) = match mutator {
                        Mutator::PopBack => ("back", "pop_back"),
                        _ => ("front", "pop_front"),
                    };
                    let pop = container_member(container, pop);
                    (
                        Some(parse_quote! { ::core::primitive::bool }),
                        Some(parse_quote! { bool }),
                        format!(
                            " Removes and destroys the element at the {end}, and answers \
                             whether there was one: one `{pop}` where `empty()` \
                             says there is an element. The element is not handed back."
                        ),
                    )
                }
            };
            let returns = returns.map(|returns| quote! { -> #returns });
            let bridge_returns = bridge_returns.map(|returns| quote! { -> #returns });
            let method = make_ident(mutator.method());
            let shim_id = make_ident(&shim.shim);
            // Each shim takes the container as `T&`, which cxx's `Pin<&mut T>`
            // stands for: the exclusive borrow `self` holds, so no reference
            // Rust handed out into the container is live across the call.
            let (param, param_ty, bridge_param, str_param, doc) =
                match (mutator.operand(), &mutation.operand) {
                    (Some(operand), Some((ty, _))) => {
                        let bridge_ty = unqualify_type(ty.clone(), self.bridge_type_names);
                        let (param, param_ty, bridge_param, str_doc): (
                            TokenStream,
                            Type,
                            TokenStream,
                            String,
                        ) = match operand {
                            Operand::Inserted if moved => (
                                quote! { value },
                                parse_quote! { ::cxx::UniquePtr<#ty> },
                                quote! { value: *mut #bridge_ty },
                                container_moved_doc(),
                            ),
                            Operand::Inserted if string => (
                                quote! { value },
                                parse_quote! { impl autocxx::StringParam },
                                quote! { value: &#bridge_ty },
                                container_string_doc("value", "element"),
                            ),
                            Operand::Inserted => (
                                quote! { value },
                                ty.clone(),
                                quote! { value: #bridge_ty },
                                String::new(),
                            ),
                            Operand::Looked if string => (
                                quote! { key },
                                parse_quote! { impl autocxx::StringParam },
                                quote! { key: &#bridge_ty },
                                map_string_key_doc(),
                            ),
                            Operand::Looked => (
                                quote! { key },
                                parse_quote! { &#ty },
                                quote! { key: &#bridge_ty },
                                String::new(),
                            ),
                        };
                        let str_param = quote! { #param: &str };
                        let doc = if str_doc.is_empty() {
                            doc
                        } else {
                            format!("{doc}\n\n{str_doc}")
                        };
                        (
                            Some(param),
                            Some(param_ty),
                            Some(bridge_param),
                            Some(str_param),
                            doc,
                        )
                    }
                    _ => (None, None, None, None, doc),
                };
            let bridge_params = bridge_param.iter();
            let moves = moved && mutator.operand().is_some();
            let shim_unsafety = moves.then(|| quote! { unsafe });
            result.extern_c_mod_items.push(parse_quote! {
                #[doc(hidden)]
                #shim_unsafety fn #shim_id(container: Pin<&mut #bridge_range> #(, #bridge_params)*) #bridge_returns;
            });
            let call = match (&shim.str_shim, &param) {
                (Some(str_shim), Some(param)) => {
                    let str_id = make_ident(str_shim);
                    let str_params = str_param.iter();
                    result.extern_c_mod_items.push(parse_quote! {
                        #[doc(hidden)]
                        fn #str_id(container: Pin<&mut #bridge_range> #(, #str_params)*) #bridge_returns;
                    });
                    string_param_call(param, &shim_id, &str_id, &quote! {})
                }
                _ if moves => {
                    let released = released_value();
                    moved_value_call(&quote! { cxxbridge::#shim_id(self, #released) })
                }
                _ => {
                    let args = param.iter();
                    quote! { cxxbridge::#shim_id(self #(, #args)*) }
                }
            };
            let (null_check, unique_ptr_bound, doc) = match (moves, &mutation.operand) {
                (true, Some((ty, _))) => (
                    Some(moved_value_null_check(
                        mutator.method(),
                        mutation
                            .moved
                            .as_deref()
                            .expect("a class moved in is one movable! names"),
                        "the container",
                    )),
                    self.config.exclude_impls.then(|| unique_ptr_bound(ty)),
                    self.moved_without_impls_doc(doc),
                ),
                _ => (None, None, doc),
            };
            let doc = format!("{doc}\n\n{}", container_mutation_doc(mutator.method()));
            let params = param
                .iter()
                .zip(param_ty.iter())
                .map(|(param, ty)| quote! { , #param: #ty });
            methods.push(parse_quote! {
                #[doc = #doc]
                pub fn #method(self: ::core::pin::Pin<&mut Self> #(#params)*) #returns #unique_ptr_bound {
                    #null_check
                    #call
                }
            });
        }
        result.output_mod_items.push(parse_quote! {
            impl #id {
                #(#methods)*
            }
        });
    }

    /// `doc`, saying where `exclude_impls!` leaves the block without the
    /// `UniquePtr` support a method moving a class in needs.
    fn moved_without_impls_doc(&self, doc: String) -> String {
        if self.config.exclude_impls {
            format!("{doc}\n\n{}", map_moved_without_impls_doc())
        } else {
            doc
        }
    }

    /// A multimap's `insert`, taking the key and the mapped value each by
    /// value, a `std::string` as any `autocxx::StringParam`, and its shims.
    fn generate_multimap_insert(
        &self,
        mutation: &ContainerMutation,
        bridge_range: &crate::minisyn::Ident,
        shims: &MutatorShims,
        (key, key_form): &(Type, InsertedValue),
        (value, value_form): &(Type, InsertedValue),
        result: &mut RsCodegenResult,
    ) -> ImplItem {
        let string_key = *key_form == InsertedValue::ByReference;
        let string_value = *value_form == InsertedValue::ByReference;
        let moved = *value_form == InsertedValue::Moved;
        let part = |ty: &Type, form: InsertedValue| -> (Type, TokenStream) {
            let bridge_ty = unqualify_type(ty.clone(), self.bridge_type_names);
            match form {
                InsertedValue::ByReference => (
                    parse_quote! { impl autocxx::StringParam },
                    quote! { &#bridge_ty },
                ),
                InsertedValue::Moved => (
                    parse_quote! { ::cxx::UniquePtr<#ty> },
                    quote! { *mut #bridge_ty },
                ),
                InsertedValue::ByValue => (ty.clone(), quote! { #bridge_ty }),
            }
        };
        let (key_param, bridge_key) = part(key, *key_form);
        let (value_param, bridge_value) = part(value, *value_form);
        let str_ty = quote! { &str };
        let shim_unsafety = moved.then(|| quote! { unsafe });
        // Released in the argument list, after the key is converted.
        let value_arg = if moved {
            released_value()
        } else {
            quote! { value }
        };
        let mut declare = |shim: &str, key: &TokenStream, value: &TokenStream| {
            let id = make_ident(shim);
            result.extern_c_mod_items.push(parse_quote! {
                #[doc(hidden)]
                #shim_unsafety fn #id(container: Pin<&mut #bridge_range>, key: #key, value: #value);
            });
            quote! { cxxbridge::#id(self, key, #value_arg) }
        };
        let cxx_cxx = declare(&shims.shim, &bridge_key, &bridge_value);
        let str_cxx = shims
            .str_shim
            .as_ref()
            .map(|shim| declare(shim, &str_ty, &bridge_value));
        let cxx_str = shims
            .str_value_shim
            .as_ref()
            .map(|shim| declare(shim, &bridge_key, &str_ty));
        let str_str = shims
            .str_str_value_shim
            .as_ref()
            .map(|shim| declare(shim, &str_ty, &str_ty));
        // The key is converted, then the value, then C++ is called.
        let by_value = |cxx: TokenStream, str: Option<TokenStream>| match str {
            Some(str) => quote! {
                match autocxx::StringParam::string_form(&value) {
                    autocxx::StringForm::Cxx(value) => #cxx,
                    autocxx::StringForm::Str(value) => #str,
                }
            },
            None => cxx,
        };
        let call = match str_cxx {
            Some(str_cxx) => {
                let cxx = by_value(cxx_cxx, cxx_str);
                let str = by_value(str_cxx, str_str);
                quote! {
                    match autocxx::StringParam::string_form(&key) {
                        autocxx::StringForm::Cxx(key) => #cxx,
                        autocxx::StringForm::Str(key) => #str,
                    }
                }
            }
            None => by_value(cxx_cxx, cxx_str),
        };
        let (call, null_check, unique_ptr_bound) = if moved {
            (
                moved_value_call(&call),
                Some(moved_value_null_check(
                    "insert",
                    mutation
                        .moved
                        .as_deref()
                        .expect("a class moved in is one movable! names"),
                    "the container",
                )),
                self.config.exclude_impls.then(|| unique_ptr_bound(value)),
            )
        } else {
            (call, None, None)
        };
        let mut doc = format!(
            " Inserts an entry of `key` and `value`, beside any entry with that key: \
             one `{}`, constructing both in the new entry.",
            container_member(mutation.container.cpp_name(), "emplace")
        );
        if moved {
            doc = self.moved_without_impls_doc(format!("{doc}\n\n{}", container_moved_doc()));
        }
        if string_key {
            doc = format!("{doc}\n\n{}", container_string_doc("key", "key"));
        }
        if string_value {
            doc = format!("{doc}\n\n{}", container_string_doc("value", "mapped value"));
        }
        let doc = format!("{doc}\n\n{}", container_mutation_doc("insert"));
        parse_quote! {
            #[doc = #doc]
            pub fn insert(self: ::core::pin::Pin<&mut Self>, key: #key_param, value: #value_param) #unique_ptr_bound {
                #null_check
                #call
            }
        }
    }

    /// `first` and `second` of a pair, beside it in its namespace's mod.
    fn generate_pair_accessors(
        &self,
        pair: &QualifiedName,
        accessors: &PairAccessors,
        result: &mut RsCodegenResult,
    ) {
        let id = pair.get_final_ident();
        let bridge_pair = self.bridge_type_names.get(pair);
        let methods = accessors.iter().map(|(member, accessor)| -> ImplItem {
            let shim = make_ident(&accessor.shim);
            let method = make_ident(member);
            let member_type = &accessor.member;
            let bridge_member = unqualify_type(member_type.clone(), self.bridge_type_names);
            // Safe to declare: the member is a subobject of the pair, so it
            // lives as long as the pair's borrow; the C++ asserts it is
            // neither a reference nor volatile, and no enum member gets here.
            result.extern_c_mod_items.push(parse_quote! {
                #[doc(hidden)]
                fn #shim(pair: &#bridge_pair) -> &#bridge_member;
            });
            let doc = format!(" The pair's `{member}`. Borrows the pair, of which it is a part.");
            parse_quote! {
                #[doc = #doc]
                pub fn #method(&self) -> &#member_type {
                    cxxbridge::#shim(self)
                }
            }
        });
        let methods: Vec<ImplItem> = methods.collect();
        result.output_mod_items.push(parse_quote! {
            impl #id {
                #(#methods)*
            }
        });
    }

    fn accumulate_superclass_methods(
        &self,
        apis: &ApiVec<FnPhase>,
    ) -> HashMap<QualifiedName, SuperclassTraitContents> {
        let nested_cpp_names = NestedCppNames::new(self.config, apis.iter().map(Api::name_info));
        let mut results: HashMap<QualifiedName, SuperclassTraitContents> = HashMap::new();
        results.extend(self.config.superclasses().map(|sc| {
            (
                nested_cpp_names.name_for_spelling(sc),
                SuperclassTraitContents::default(),
            )
        }));
        for api in apis.iter() {
            match api {
                Api::SubclassTraitItem { details, .. } => {
                    if let Some(contents) = results.get_mut(&details.receiver) {
                        contents.methods.push(details.clone());
                    }
                }
                Api::Subclass {
                    name,
                    superclass,
                    analysis,
                } => {
                    if let Some(contents) = results.get_mut(superclass) {
                        contents.has_sync_subclass |=
                            self.config.is_sync_subclass(&name.id().to_string());
                        for method in &analysis.inherited_virtuals_left_out {
                            if !contents.inherited_left_out.contains(method) {
                                contents.inherited_left_out.push(method.clone());
                            }
                        }
                        for (method, err) in &analysis.virtuals_not_overridable {
                            if !contents.not_overridable.iter().any(|(m, _)| m == method) {
                                contents
                                    .not_overridable
                                    .push((method.clone(), err.to_string()));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        // The superclass can only implement its own traits by forwarding each
        // method to the binding it got for that method - so it needs one for
        // every method in the trait. Ask the functions which survived analysis
        // rather than guessing from an earlier phase: a protected virtual
        // method, for instance, is analyzed successfully and only then
        // withheld from codegen, and an impl calling a binding which isn't
        // there resolves back to the trait and recurses for ever.
        let emitted = emitted_method_names(apis, |ty| results.contains_key(ty));
        for (superclass, contents) in &mut results {
            let emitted = emitted.get(superclass);
            contents.superclass_implements_traits = contents.methods.iter().all(|method| {
                !method
                    .superclass_binding
                    .takes_rvalue_reference_through_reference
                    && emitted
                        .is_some_and(|emitted| emitted.contains(method.name.to_string().as_str()))
            });
            contents.super_names = super_fn_names(&contents.methods);
        }
        results
    }

    fn make_foreign_mod_unsafe(ifm: &ItemForeignMod) -> Item {
        // At the moment syn does not support outputting 'unsafe extern "C"' except in verbatim
        // items. See https://github.com/dtolnay/syn/pull/938
        Item::Verbatim(quote! {
            unsafe #ifm
        })
    }

    fn build_include_foreign_items(&self, has_additional_cpp_needs: bool) -> Vec<ForeignItem> {
        let extra_inclusion = if has_additional_cpp_needs {
            Some(self.header_name.clone().unwrap())
        } else {
            None
        };
        let chained = self.include_list.iter().chain(extra_inclusion.iter());
        chained
            .map(|inc| {
                ForeignItem::Macro(parse_quote! {
                    include!(#inc);
                })
            })
            .collect()
    }

    /// Generate the final output mod hierarchy which the user will actually
    /// interact with. This is mostly lots of 'use' statements.
    fn generate_final_output_namespace(
        input_items: &[(QualifiedName, RsCodegenResult)],
        include_string_trait: bool,
    ) -> Vec<Item> {
        let mut output_items = Vec::new();
        let ns_entries = NamespaceEntries::new(input_items);
        Self::append_child_output_namespace(&ns_entries, &mut output_items, include_string_trait);
        output_items
    }

    fn append_child_output_namespace(
        ns_entries: &NamespaceEntries<(QualifiedName, RsCodegenResult)>,
        output_items: &mut Vec<Item>,
        include_string_trait: bool,
    ) {
        for (_name, codegen) in ns_entries.entries() {
            output_items.extend(codegen.output_mod_items.iter().cloned());
        }

        let mut impl_entries_by_type: HashMap<_, Vec<_>> = HashMap::new();
        let mut trait_impl_entries_by_trait_and_ty: HashMap<_, Vec<_>> = HashMap::new();
        for item in ns_entries.entries() {
            if let Some(impl_entry) = &item.1.impl_entry {
                impl_entries_by_type
                    .entry(impl_entry.ty.clone())
                    .or_default()
                    .push(&impl_entry.item);
            }
            if let Some(trait_impl_entry) = &item.1.trait_impl_entry {
                trait_impl_entries_by_trait_and_ty
                    .entry(trait_impl_entry.key.clone())
                    .or_default()
                    .push(&trait_impl_entry.item);
            }
        }
        for (ty, entries) in impl_entries_by_type {
            output_items.push(Item::Impl(parse_quote! {
                impl #ty {
                    #(#entries)*
                }
            }));
        }
        for (key, entries) in trait_impl_entries_by_trait_and_ty {
            let unsafety = key.unsafety;
            let ty = key.ty;
            let trt = key.trait_signature;
            output_items.push(Item::Impl(parse_quote! {
                #unsafety impl #trt for #ty {
                    #(#entries)*
                }
            }));
        }

        for (child_name, child_ns_entries) in ns_entries.children() {
            if child_ns_entries.is_empty() {
                continue;
            }
            let child_id = make_ident(child_name);
            let mut new_mod: ItemMod = if include_string_trait {
                parse_quote!(
                    pub mod #child_id {
                        #[allow(unused_imports)]
                        use super::{cxxbridge, output, bindgen, ToCppString, AsCppStringView};
                    }
                )
            } else {
                parse_quote!(
                    pub mod #child_id {
                        #[allow(unused_imports)]
                        use super::{cxxbridge, output, bindgen};
                    }
                )
            };
            Self::append_child_output_namespace(
                child_ns_entries,
                &mut new_mod.content.as_mut().unwrap().1,
                include_string_trait,
            );
            output_items.push(Item::Mod(new_mod));
        }
    }

    fn id_to_expr(id: &Ident) -> Expr {
        parse_quote! { #id }
    }

    fn generate_rs_for_api(
        &self,
        api: Api<FnPhase>,
        associated_methods: &HashMap<QualifiedName, SuperclassTraitContents>,
        peer_constructors: &HashMap<QualifiedName, PeerConstructorImpl>,
        non_pod_types: &HashSet<QualifiedName>,
        concrete_typedefs: &HashMap<QualifiedName, QualifiedName>,
        types_with_no_rust_storage: &HashSet<QualifiedName>,
    ) -> RsCodegenResult {
        let name = api.name().clone();
        let id = name.get_final_ident();
        // What this type is called inside the bridge mod, which may differ
        // from its own name if another namespace holds a type of that name.
        let bridge_id = self.bridge_type_names.get(&name);
        match api {
            Api::StringConstructor { .. } => {
                let make_string_name =
                    make_ident(generated_names::make_string_function(self.config));
                RsCodegenResult {
                    extern_c_mod_items: vec![ForeignItem::Fn(parse_quote!(
                        /// Make a C++ [`cxx::UniquePtr`] to a [`cxx::CxxString`]
                        /// from a Rust `&str`.
                        fn #make_string_name(str_: &str) -> UniquePtr<CxxString>;
                    ))],
                    global_items: get_string_items(),
                    output_mod_items: vec![generate_cxx_use_stmt(
                        &name,
                        Some(&make_ident(generated_names::MAKE_STRING_RUST_NAME).0),
                    )],
                    ..Default::default()
                }
            }
            Api::Function { fun, analysis, .. } => gen_function(
                &name,
                *fun,
                analysis,
                non_pod_types,
                types_with_no_rust_storage,
                &FunctionNaming {
                    bridge_type_names: self.bridge_type_names,
                    cpp_names: &self.original_name_map,
                },
                self.exception_copies().as_ref(),
            ),
            Api::Const {
                const_item,
                member: Some(member),
                ..
            } => {
                let mut entry = associated_consts::associated_const(&member, &const_item);
                if let ImplItem::Const(item) = &mut entry.item {
                    item.attrs.extend(self.carried.deprecation(&name).cloned());
                }
                RsCodegenResult {
                    impl_entry: Some(Box::new(entry)),
                    ..Default::default()
                }
            }
            Api::Const {
                const_item,
                written: true,
                ..
            } => {
                let mut item: syn::ItemConst = const_item.into();
                item.attrs.extend(self.carried.deprecation(&name).cloned());
                RsCodegenResult {
                    output_mod_items: vec![Item::Const(item)],
                    ..Default::default()
                }
            }
            Api::Const { const_item, .. } => RsCodegenResult {
                output_mod_items: vec![if self.modules.contains(&name) {
                    associated_consts::constant_beside_module(&name, &const_item)
                } else {
                    Self::generate_bindgen_use_stmt(&name)
                }],
                ..Default::default()
            },
            Api::Typedef { name: api_name, .. } => {
                let mut item = concrete_typedefs.get(&name).map_or_else(
                    || Self::generate_bindgen_use_stmt(&name),
                    |target| Self::generate_concrete_typedef(&name, target),
                );
                if let (Item::Use(use_item), Some(note)) = (
                    &mut item,
                    crate::conversion::parse::flattened_name_note(&api_name),
                ) {
                    use_item.attrs.push(note);
                }
                if let Item::Type(alias) = &mut item {
                    alias.attrs.extend(self.carried.deprecation(&name).cloned());
                }
                RsCodegenResult {
                    output_mod_items: vec![item],
                    ..Default::default()
                }
            }
            Api::Static { .. } => RsCodegenResult {
                output_mod_items: vec![Self::generate_static_use_stmt(&name)],
                ..Default::default()
            },
            Api::Struct {
                details,
                analysis:
                    PodAndDepAnalysis {
                        pod:
                            PodAnalysis {
                                num_generics,
                                kind,
                                has_unnamed_base,
                                instantiation_bases,
                                instantiation_base_uses,
                                ..
                            },
                        constructors,
                        ..
                    },
                ..
            } => {
                let mut doc_attrs = get_doc_attrs(&details.item.attrs);
                if has_unnamed_base && !instantiation_base_uses.uses.is_empty() {
                    doc_attrs.extend(make_doc_attrs(&describe_instantiation_base_uses(
                        &instantiation_base_uses,
                    )));
                } else if has_unnamed_base {
                    // Name lookup declines every inherited name once a base is
                    // unnamed, so without this the absence is silent.
                    doc_attrs.extend(make_doc_attrs(&format!(
                        "These bindings leave out the members this class inherits from {}: \
                         autocxx does not yet bind what a class inherits from a class template \
                         instantiation. The class's own members are bound. A C++ function taking \
                         this class can reach an inherited one for Rust.",
                        describe_instantiation_bases(&instantiation_bases)
                    )));
                } else if let Some(unseen) = self.unseen_ancestry.get(&name) {
                    doc_attrs.extend(make_doc_attrs(&format!(
                        "These bindings may leave out members this class inherits: its bases \
                         reach {}. Where C++ name lookup for an inherited name passes through \
                         that class, autocxx cannot tell which member a call through this class \
                         reaches, and binds none. The class's own members are bound. A C++ \
                         function taking this class can reach an inherited one for Rust.",
                        unseen.describe()
                    )));
                }
                if constructors.abstract_without_virtual_destructor {
                    // Each container asks cxx for C++ which destroys the
                    // payload through a `T*`, and each in its own way.
                    // `std::unique_ptr<T>`'s deleter does `delete`.
                    // `std::shared_ptr<T>` is safe when it is handed ownership
                    // of a derived object, but cxx's `$raw` shim builds one
                    // from a `T*`, which installs a deleter doing the same
                    // `delete`. `std::vector<T>` destroys its elements, which
                    // for an abstract `T` can never exist - instantiating the
                    // destructor is enough to emit the call. `WeakPtr`
                    // destroys nothing itself and goes only because it is of
                    // no use without `SharedPtr`.
                    //
                    // Where the destructor really is non-virtual, the two
                    // smart-pointer paths perform the invalid deletion named
                    // at
                    // [`PublicConstructors::abstract_without_virtual_destructor`],
                    // and the vector, which can hold nothing to delete, still
                    // instantiates the code which would; the compiler
                    // diagnoses all three. Where the destructor is virtual
                    // through a base we could not see, none of it was wrong
                    // and nothing would have been said - this withdrawal is
                    // then a false alarm, which is the price of the safe
                    // direction.
                    //
                    // What comes back is only what autocxx adds of its own
                    // accord. cxx instantiates the same glue for any
                    // `std::unique_ptr<T>` a bound C++ signature names itself,
                    // and refusing those signatures - which would need a
                    // diagnostic of our own - is not done here.
                    doc_attrs.extend(make_doc_attrs(
                        "autocxx has not added its usual `UniquePtr`, `SharedPtr`, `WeakPtr` \
                         and `CxxVector` support for this type, because it is abstract and no \
                         virtual destructor was found for it. Every pointer to an abstract \
                         class points at an object of some derived class, so if the destructor \
                         is not virtual, destroying one through such a pointer runs the wrong \
                         one. Give the class a virtual destructor if C++ is meant to own one \
                         this way - or, if it has one through a base class autocxx was not \
                         asked to generate, add that base to your `generate!` list so that \
                         autocxx can see it. You can still call this type's methods via a \
                         reference or pointer obtained from C++. Note that a C++ function \
                         which itself returns or takes a `std::unique_ptr` of this type is \
                         still bound, and cxx still generates the deleting C++ for it, which \
                         your compiler may then refuse.",
                    ));
                }
                if constructors.polymorphic_without_virtual_destructor {
                    let found = if constructors.destructor_unread_bases.is_empty() {
                        "This class has virtual functions and no virtual destructor was found \
                         for it."
                            .to_string()
                    } else {
                        format!(
                            "This class has virtual functions, and whether its destructor is \
                             virtual depends on {}, whose members autocxx does not read.",
                            constructors.destructor_unread_bases.join(", ")
                        )
                    };
                    doc_attrs.extend(make_doc_attrs(&format!(
                        "{found} If its destructor is not virtual, dropping a \
                         `UniquePtr<{name}>` which holds an object of a class derived from it \
                         does not run that class's destructor, which is undefined behaviour, as \
                         deleting the object through a `{name}*` is in C++. Give the class a \
                         virtual destructor if Rust is to own objects of derived classes through \
                         it.",
                        name = name.to_cpp_name()
                    )));
                }
                match &constructors.abstract_through_instantiation {
                    Some(AbstractThroughInstantiation::Inherits(pure)) => {
                        doc_attrs.extend(make_doc_attrs(&format!(
                            "autocxx has generated no way to create one of these, because C++ \
                             takes it to be abstract. It inherits the pure virtual function `{}` \
                             from `{}`, a class template instantiation, and nothing overrides it.",
                            pure.method, pure.base
                        )));
                    }
                    Some(AbstractThroughInstantiation::Unread(bases)) => {
                        doc_attrs.extend(make_doc_attrs(&format!(
                            "autocxx has generated no way to create one of these, because C++ \
                             takes it to be abstract. The pure virtual function it leaves without \
                             an override is one autocxx cannot name: it does not read the members \
                             of {}, among the class's bases.",
                            bases.join(", ")
                        )));
                    }
                    None => {}
                }
                if constructors.destructor_inaccessible {
                    // Say so on the type itself, because for a type with no
                    // public constructor there'd otherwise be nothing at all
                    // in the output to explain why it can only be borrowed.
                    // See google/autocxx#829.
                    doc_attrs.extend(make_doc_attrs(
                        "autocxx has not generated any way for Rust to own one of these, \
                         because this type's C++ destructor is inaccessible (private, \
                         protected or deleted) and so Rust could never destroy one. \
                         You can still call its methods via a reference or pointer \
                         obtained from C++.",
                    ));
                } else {
                    // Otherwise, explain any constructor C++'s rules withheld,
                    // because a type which turns up with no `new()` is
                    // otherwise a mystery. See google/autocxx#1034. An
                    // inaccessible destructor withholds all of them at once,
                    // which is what the note above already says.
                    let why = &constructors.why_no_constructors;
                    for (member, why) in [
                        (
                            SpecialMemberKind::DefaultConstructor,
                            &why.default_constructor,
                        ),
                        (SpecialMemberKind::CopyConstructor, &why.copy_constructor),
                        (SpecialMemberKind::MoveConstructor, &why.move_constructor),
                    ] {
                        if let Some(why) = why {
                            doc_attrs.extend(make_doc_attrs(&why.describe(member)));
                        }
                    }
                }
                if let Some(member) = &constructors.undestroyable_member {
                    // Same withdrawal as the abstract case above, for the
                    // other reason a compiler refuses to destroy one of
                    // these. Every position which would destroy one in the
                    // generated C++ is refused during analysis; this is the
                    // one autocxx adds of its own accord.
                    doc_attrs.extend(make_doc_attrs(&format!(
                        "autocxx has not added its usual `UniquePtr`, `SharedPtr`, `WeakPtr` and \
                         `CxxVector` support for this type, because C++ writes its destructor in \
                         this translation unit - it provides none of its own, and defaulting one \
                         comes to the same thing - and writing it destroys {}, which needs `{}` \
                         to be complete. `{}` is a type this header only declares. You can still \
                         reach one through a reference or a pointer obtained from C++. Define \
                         `{}` where autocxx can see it, or give this class a destructor of its \
                         own with a body, if you need to own one.",
                        member.held,
                        member.argument.to_cpp_name(),
                        member.argument.to_cpp_name(),
                        member.argument.to_cpp_name(),
                    )));
                }
                // `destroyable` is the smart-pointer trio and `movable` the
                // vector; the note above says why both go. Where the vector
                // is withheld, `vector_elements` refuses what needs it.
                let deletable = !constructors.abstract_without_virtual_destructor
                    && constructors.undestroyable_member.is_none();
                self.generate_type(
                    &name,
                    &bridge_id,
                    kind,
                    constructors.vector_element(kind),
                    constructors.destructor && deletable,
                    || Some(Item::Struct(details.item.into())),
                    &doc_attrs,
                    associated_methods,
                    num_generics,
                )
            }
            Api::Enum { item, .. } => {
                let doc_attrs = get_doc_attrs(item.attrs());
                self.generate_type(
                    &name,
                    &bridge_id,
                    TypeKind::Pod,
                    true,
                    true,
                    // Read for generics only, which an enum has none of.
                    || None,
                    &doc_attrs,
                    associated_methods,
                    0,
                )
            }
            Api::ConcreteType {
                holder_surface,
                incomplete_argument,
                provenance,
                cpp_definition,
                std_container,
                ..
            } => {
                // A template instantiation built on a type this header only
                // declares is a complete type - C++ will name one and pass
                // references to it - but destroying one needs whatever the
                // template did with that argument, which may be a
                // `std::unique_ptr` of it. The smart-pointer trio is where
                // cxx writes C++ which destroys the payload, so it is withheld
                // and said so; every other position which would destroy one is
                // refused during analysis. See
                // `ConvertErrorFromCpp::InstantiationOnIncompleteType`.
                let mut doc_attrs = Vec::new();
                if !is_named_by_directive(&name, self.config)
                    && generated_names::concrete_type_is_renamed(
                        name.get_final_item(),
                        &cpp_definition,
                    )
                {
                    doc_attrs.extend(make_doc_attrs(&format!(
                        " C++: `{cpp_definition}`, named otherwise because another item holds `{}`.",
                        generated_names::concrete_type(&cpp_definition)
                    )));
                }
                if generated_names::concrete_type_is_hashed_for_length(&cpp_definition) {
                    doc_attrs.extend(make_doc_attrs(&format!(
                        "The C++ type `{cpp_definition}`, named by a hash of that spelling \
                         because a name spelling it out would be too long for some C++ \
                         compilers."
                    )));
                }
                if let Some(template) = self.memberless_instantiations.get(&name) {
                    doc_attrs.extend(make_doc_attrs(&format!(
                        "autocxx has given this type no member function of the class template \
                         `{}`: bindgen reported none, which it does for a class template which \
                         declares none and for one with a template template parameter. A C++ \
                         function taking `{cpp_definition}` can reach one for Rust.",
                        template.to_cpp_name()
                    )));
                }
                if let Some(argument) = &incomplete_argument {
                    doc_attrs.extend(make_doc_attrs(&format!(
                        "autocxx has not added its usual `UniquePtr`, `SharedPtr` and `WeakPtr` \
                         support for this type, because it is a template instantiation whose \
                         argument `{}` is a type this header only declares. Each of those asks \
                         C++ to destroy one, and destroying a template instantiation can need \
                         its argument to be complete. You can still reach one through a \
                         reference or a pointer obtained from C++. Define `{}` where autocxx can \
                         see it if you need to own one.",
                        argument.to_cpp_name(),
                        argument.to_cpp_name(),
                    )));
                }
                // cxx's smart pointer support destroys one, which C++ refuses
                // to compile.
                let no_destructor = match std_container.as_ref().map(|facts| &facts.destruction) {
                    Some(Some(Err(Withheld::NoDestructor(ty, why)))) => Some((ty, why)),
                    _ => None,
                };
                if let Some((ty, why)) = no_destructor {
                    doc_attrs.extend(make_doc_attrs(&format!(
                        "autocxx has not added its usual `UniquePtr`, `SharedPtr` and `WeakPtr` \
                         support for this type, because destroying one destroys a `{ty}`, which \
                         C++ does not let anyone destroy: {why}. You can still reach one through \
                         a reference or a pointer obtained from C++."
                    )));
                }
                for withheld in self.iterables.withheld(&name) {
                    doc_attrs.extend(make_doc_attrs(&format!(
                        "autocxx has not generated `{}` for this type, because {}.",
                        withheld.method, withheld.why
                    )));
                }
                let mut result = self.generate_type(
                    &name,
                    &bridge_id,
                    TypeKind::Abstract,
                    false, // assume for now that these types can't be kept in a Vector
                    // A completed specialization's destructor destroys what it
                    // holds, which may not be destructible: it is instantiated
                    // only where the bridge's own signatures hold one in a
                    // smart pointer, for which cxx writes the support itself.
                    // A `concrete!` directive asserts that its type may be
                    // owned, and a completed one has every argument complete.
                    incomplete_argument.is_none()
                        && no_destructor.is_none()
                        && (provenance != ConcreteProvenance::CanonicalSpecialization
                            || is_named_by_directive(&name, self.config)),
                    || None,
                    &doc_attrs,
                    associated_methods,
                    0,
                );
                if self.named_per_bridge.contains(&name) {
                    // cxx defines `UniquePtr` support in every bridge that
                    // holds the type in one, named after the C++ name.
                    result.extern_c_mod_items = vec![self.generate_cxxbridge_type_as(
                        &name,
                        false,
                        &doc_attrs,
                        Some(bridge_alias_name(&name, self.config)),
                    )];
                }
                match holder_surface {
                    Some(HolderSurface::SharedPtr { payload, .. }) => {
                        self.generate_shared_ptr_surface(&name, &bridge_id, &payload, &mut result);
                    }
                    Some(HolderSurface::UniquePtr { payload, .. }) => {
                        self.generate_unique_ptr_surface(&name, &bridge_id, &payload, &mut result);
                    }
                    Some(HolderSurface::WeakPtr { shared_holder, .. }) => self
                        .generate_weak_ptr_surface(&name, &bridge_id, &shared_holder, &mut result),
                    Some(HolderSurface::VectorOfPointers { element, .. }) => {
                        self.generate_vector_surface(&name, &bridge_id, &element, &mut result);
                    }
                    Some(HolderSurface::CustomPtr {
                        payload,
                        payload_is_const,
                        ..
                    }) => self.generate_custom_ptr_surface(
                        &name,
                        &bridge_id,
                        &payload,
                        payload_is_const,
                        &mut result,
                    ),
                    Some(HolderSurface::ConstRef { payload, .. }) => {
                        self.generate_const_ref_surface(&name, &bridge_id, &payload, &mut result);
                    }
                    Some(HolderSurface::Map {
                        lookup,
                        container,
                        construction,
                    }) => self.generate_map_surface(
                        &name,
                        &bridge_id,
                        &lookup,
                        container,
                        &construction,
                        &mut result,
                    ),
                    None => {}
                }
                result
            }
            Api::ForwardDeclaration { .. } | Api::OpaqueTypedef { .. } => self.generate_type(
                &name,
                &bridge_id,
                TypeKind::Abstract,
                false, // these types can't be kept in a Vector
                // Except a typedef of a `std::function` which is a function
                // value type, these types can't be put in a smart pointer.
                self.function_value_types.contains(&name),
                || None,
                &Vec::new(),
                associated_methods,
                0,
            ),
            Api::CType { .. } => RsCodegenResult {
                extern_c_mod_items: vec![ForeignItem::Verbatim(quote! {
                    type #id = autocxx::#id;
                })],
                ..Default::default()
            },
            Api::RustType { path, .. } => {
                let id = path.get_final_ident();
                RsCodegenResult {
                    global_items: vec![parse_quote! {
                        use super::#path;
                    }],
                    extern_rust_mod_items: vec![parse_quote! {
                        type #id;
                    }],
                    ..Default::default()
                }
            }
            Api::RustFn {
                details:
                    RustFun {
                        path,
                        mut sig,
                        has_receiver,
                        ..
                    },
                ..
            } => {
                sig.inputs = unqualify_params(sig.inputs, self.bridge_type_names);
                sig.output = unqualify_ret_type(sig.output, self.bridge_type_names);
                RsCodegenResult {
                    global_items: if has_receiver {
                        Vec::new()
                    } else {
                        vec![parse_quote! {
                            use super::#path;
                        }]
                    },
                    extern_rust_mod_items: vec![parse_quote! {
                        #sig;
                    }],
                    ..Default::default()
                }
            }
            Api::RustSubclassFn {
                details, subclass, ..
            } => self.generate_subclass_fn(&id.into(), *details, &subclass),
            Api::Subclass {
                name,
                superclass,
                analysis,
            } => {
                let contents = associated_methods.get(&superclass);
                // A subclass with no synthesized constructor at all - nothing
                // reached `decide_peer_constructors` for it - has no generated
                // impl either.
                let peer_constructor = peer_constructors
                    .get(&name.0.name)
                    .copied()
                    .unwrap_or(PeerConstructorImpl::LeftToAuthor);
                self.generate_subclass(&name, &superclass, &analysis, contents, peer_constructor)
            }
            Api::ExternCppType {
                details: ExternCppType { rust_path, opaque },
                definition,
                ..
            } => {
                let stored_in_rust = !opaque
                    && definition == ImportedDefinition::Instantiation
                    && self.constructed_into_rust_storage.contains(&name);
                self.generate_extern_cpp_type(&name, &rust_path, stored_in_rust)
            }
            Api::IgnoredItem {
                name,
                err,
                note: Note::Stub(ctx),
            } => self.generate_error_entry(&name, &err, ctx),
            Api::IgnoredItem {
                name,
                err,
                note: Note::Quiet(why),
            } => {
                log::info!("No note for {}, {why}: {err}", name.name);
                RsCodegenResult::default()
            }
            Api::SubclassTraitItem { .. } => RsCodegenResult::default(),
        }
    }

    fn generate_subclass(
        &self,
        sub: &SubclassName,
        superclass: &QualifiedName,
        analysis: &SubclassAnalysis,
        contents: Option<&SuperclassTraitContents>,
        peer_constructor: PeerConstructorImpl,
    ) -> RsCodegenResult {
        let super_name = superclass.get_final_item();
        let super_path = superclass.to_type_path();
        // The superclass is declared in the bridge under whatever name it was
        // allocated there, which is not its own if something else - another
        // namespace's class of the same name, or cxx's own vocabulary - got
        // there first. Everything below refers to the type, so it has to use
        // that name; the accessors named after it are function names and keep
        // the C++ spelling, which is what the C++ side generates.
        let super_cxxxbridge_id = self.bridge_type_names.get(superclass);
        let id = sub.id();
        let holder = sub.holder();
        let full_cpp = sub.cpp();
        let cpp_path = full_cpp.to_type_path();
        let cpp_id = full_cpp.get_final_ident();
        let mut global_items = Vec::new();
        let relinquish_ownership_call = sub.cpp_remove_ownership();
        let sync = self.config.is_sync_subclass(&id.to_string());
        let (subclass_trait, rust_peer_holder, peer_constructor_trait) = if sync {
            (
                make_ident("CppSubclassSync"),
                make_ident("CppSubclassRustPeerHolderSync"),
                make_ident("CppPeerConstructorSync"),
            )
        } else {
            (
                make_ident("CppSubclass"),
                make_ident("CppSubclassRustPeerHolder"),
                make_ident("CppPeerConstructor"),
            )
        };
        // Said about the peer type, because it is the peer's constructor which
        // the impl would have had to call.
        let peer_type_docs: Vec<Attribute> = match peer_constructor {
            PeerConstructorImpl::LeftToAuthorBecauseFallible if sync => {
                let note = format!(
                    "autocxx has not written a `CppPeerConstructorSync` implementation for this \
                     subclass, because a `throws!` directive names `{cpp_id}`'s constructor: it \
                     hands back a `Result`, which is not what `make_peer` returns. Write the \
                     `unsafe impl`, with `try_make_peer` calling `{cpp_id}::new` and `make_peer` \
                     deciding what to do about an exception."
                );
                vec![parse_quote! { #[doc = #note] }]
            }
            PeerConstructorImpl::LeftToAuthorBecauseFallible => {
                let note = format!(
                    "autocxx has not written a `CppPeerConstructor` implementation for this \
                     subclass, because a `throws!` directive names `{cpp_id}`'s constructor: it \
                     hands back a `Result`, which is not what `make_peer` returns. Write the \
                     implementation, with `try_make_peer` calling `{cpp_id}::new` and `make_peer` \
                     deciding what to do about an exception."
                );
                vec![parse_quote! { #[doc = #note] }]
            }
            PeerConstructorImpl::Generated | PeerConstructorImpl::LeftToAuthor => Vec::new(),
        };
        let mut output_mod_items: Vec<Item> = vec![
            parse_quote! {
                #(#peer_type_docs)*
                pub use cxxbridge::#cpp_id;
            },
            parse_quote! {
                pub struct #holder(pub autocxx::subclass::#rust_peer_holder<super::#id>);
            },
            parse_quote! {
                impl autocxx::subclass::CppSubclassCppPeer for #cpp_id {
                    fn relinquish_ownership(&self) {
                        self.#relinquish_ownership_call();
                    }
                }
            },
        ];
        let mut extern_c_mod_items = vec![
            self.generate_cxxbridge_type(&full_cpp, false, &Vec::new()),
            parse_quote! {
                fn #relinquish_ownership_call(self: &#cpp_id);
            },
        ];
        if sync {
            // SAFETY: the subclass is declared `sync`, which asserts that the
            // superclass tolerates being used and destroyed on any thread.
            output_mod_items.push(parse_quote! {
                unsafe impl autocxx::subclass::CppSubclassCppPeerSync for #cpp_id {
                    type Subclass = super::#id;
                }
            });
        }
        if let Some(contents) = contents {
            let supers = SubclassName::supers_trait_name(superclass, sync).to_type_path();
            let methods_impls: Vec<ImplItem> = contents
                .methods_with_super_names()
                .filter(|(m, _)| m.has_super_helper)
                .map(|(m, trait_super_method_name)| {
                    let peer_super_method_name =
                        SubclassName::get_super_fn_name(&Namespace::new(), &m.name.to_string())
                            .get_final_ident();
                    // The same shape as the trait item this implements, so
                    // that whatever the trait says a parameter is, the peer's
                    // own `_super` method is handed exactly that - and
                    // whatever the trait says the result is, this produces.
                    let (params, param_names, ret) =
                        Self::superclass_trait_method_signature(m, sync);
                    let peer_fn = make_ident(match m.receiver_mutability {
                        ReceiverMutability::Const => "peer",
                        ReceiverMutability::Mutable => "peer_mut",
                    });
                    let unsafe_token = m.requires_unsafe.wrapper_token();
                    // Under the policy which wraps references the peer's
                    // methods take their receiver as a wrapper, like any other
                    // C++ reference.
                    //
                    // SAFETY: `Pin::into_inner_unchecked` asks that the peer not
                    // be moved out of. It isn't: the pointer goes straight to
                    // C++, which holds the peer as `*this`.
                    let receiver: Expr = if sync {
                        Self::sync_super_receiver(self.unsafe_policy, m.receiver_mutability)
                    } else {
                        match (self.unsafe_policy, m.receiver_mutability) {
                            (
                                UnsafePolicy::ReferencesWrappedAllFunctionsSafe,
                                ReceiverMutability::Const,
                            ) => {
                                parse_quote!(autocxx::CppRef::from_ptr(self.#peer_fn()))
                            }
                            (
                                UnsafePolicy::ReferencesWrappedAllFunctionsSafe,
                                ReceiverMutability::Mutable,
                            ) => {
                                parse_quote!(autocxx::CppMutRef::from_ptr(unsafe {
                                ::core::pin::Pin::into_inner_unchecked(self.#peer_fn())
                            } as *mut #cpp_path))
                            }
                            _ => parse_quote!(self.#peer_fn()),
                        }
                    };
                    let call = Self::binding_call_as_trait_return(
                        m,
                        parse_quote!( #receiver.#peer_super_method_name(#param_names) ),
                    );
                    parse_quote! {
                        #unsafe_token fn #trait_super_method_name(#params) #ret {
                            use autocxx::subclass::#subclass_trait;
                            #call
                        }
                    }
                })
                .collect();
            if !methods_impls.is_empty() {
                output_mod_items.push(parse_quote! {
                    #[allow(non_snake_case)]
                    impl #supers for super::#id {
                        #(#methods_impls)*
                    }
                });
            }
        }
        if matches!(peer_constructor, PeerConstructorImpl::Generated) {
            // The peer's `new` allocates in C++ and hands back the pointer, so
            // this is the whole body - see `find_types_with_no_rust_storage`.
            // The `sync` trait is unsafe: it returns the peer made with the
            // holder it is given, as this does.
            let unsafe_token: Option<syn::Token![unsafe]> = sync.then(|| parse_quote!(unsafe));
            output_mod_items.push(parse_quote! {
                #unsafe_token impl autocxx::subclass::#peer_constructor_trait<#cpp_id> for super::#id {
                    fn make_peer(&mut self, peer_holder: autocxx::subclass::#rust_peer_holder<Self>) -> cxx::UniquePtr<#cpp_path> {
                        #cpp_id :: new(peer_holder)
                    }
                }
            });
        }

        // Once for each superclass, in future...
        let as_id = make_ident(&analysis.upcasts.as_ref);
        extern_c_mod_items.push(parse_quote! {
            fn #as_id(self: &#cpp_id) -> &#super_cxxxbridge_id;
        });
        let as_mut_id = make_ident(&analysis.upcasts.as_mut);
        extern_c_mod_items.push(parse_quote! {
            fn #as_mut_id(self: Pin<&mut #cpp_id>) -> Pin<&mut #super_cxxxbridge_id>;
        });
        output_mod_items.push(parse_quote! {
            impl ::core::convert::AsRef<#super_path> for super::#id {
                fn as_ref(&self) -> &cxxbridge::#super_cxxxbridge_id {
                    use autocxx::subclass::#subclass_trait;
                    self.peer().#as_id()
                }
            }
        });
        // TODO it would be nice to impl AsMut here but pin prevents us
        output_mod_items.push(parse_quote! {
            impl super::#id {
                pub fn pin_mut(&mut self) -> ::core::pin::Pin<&mut cxxbridge::#super_cxxxbridge_id> {
                    use autocxx::subclass::#subclass_trait;
                    self.peer_mut().#as_mut_id()
                }
            }
        });
        // Only a superclass with a public destructor can live in a
        // `std::unique_ptr`, so this conversion exists only for those, and the
        // destructor has to be virtual besides: what the `std::unique_ptr`
        // this hands out owns is a peer, never a plain superclass, so
        // `delete`ing it through a superclass pointer whose destructor is not
        // virtual runs the wrong one. The C++ side agrees; see
        // `CppCodeGenerator::generate_subclass`.
        if analysis.superclass_destructor_virtual
            && matches!(
                analysis.superclass_destructor_visibility,
                Some(CppVisibility::Public)
            )
        {
            let (as_unique_ptr, rs_as_unique_ptr) =
                generated_names::subclass_as_unique_ptr(&cpp_id.to_string(), super_name);
            let as_unique_ptr_id = make_ident(as_unique_ptr);
            extern_c_mod_items.push(parse_quote! {
                fn #as_unique_ptr_id(u: UniquePtr<#cpp_id>) -> UniquePtr<#super_cxxxbridge_id>;
            });
            let rs_as_unique_ptr_id = make_ident(rs_as_unique_ptr);
            output_mod_items.push(parse_quote! {
                impl super::#id {
                    #[must_use]
                    pub fn #rs_as_unique_ptr_id(u: cxx::UniquePtr<#cpp_id>) -> cxx::UniquePtr<cxxbridge::#super_cxxxbridge_id> {
                        cxxbridge::#as_unique_ptr_id(u)
                    }
                }
            });
        }
        let remove_ownership = sub.remove_ownership();
        // By reference, so that the peer keeps its holder - and so the strong
        // reference - for the duration: releasing that reference runs Rust
        // destructors, and the peer must not be mid-exchange when they run.
        // `CppSubclassRustPeerHolder::unowned` states the whole invariant.
        // A `sync` subclass's holder is never replaced: what is returned
        // carries the strong reference away, and C++ drops it last. See
        // `CppSubclassRustPeerHolderSync::release_ownership`.
        // Unsafe for a `sync` subclass, whose contract it carries.
        let (remaining, unsafe_token): (Expr, Option<syn::Token![unsafe]>) = if sync {
            (
                // SAFETY: only the peer calls this, giving up its ownership,
                // and it drops the result last.
                parse_quote!(unsafe { me.0.release_ownership() }),
                Some(parse_quote!(unsafe)),
            )
        } else {
            (parse_quote!(me.0.unowned()), None)
        };
        global_items.push(parse_quote! {
            #[allow(non_snake_case)]
            pub #unsafe_token fn #remove_ownership(me: &#holder) -> ::std::boxed::Box<#holder> {
                ::std::boxed::Box::new(#holder(#remaining))
            }
        });
        RsCodegenResult {
            extern_c_mod_items,
            // For now we just assume we can't keep subclasses in vectors, but we can put them in
            // smart pointers.
            // That's the reason for the 'false' and 'true'
            bridge_items: create_impl_items(&cpp_id, false, true, self.config),
            output_mod_items,
            global_items,
            extern_rust_mod_items: vec![
                parse_quote! {
                    pub type #holder;
                },
                parse_quote! {
                    #unsafe_token fn #remove_ownership(me: &#holder) -> Box<#holder>;
                },
            ],
            ..Default::default()
        }
    }

    /// The receiver through which a `sync` subclass's `_super` helper calls
    /// its peer, from the `&self` every item of its traits takes.
    fn sync_super_receiver(
        unsafe_policy: &UnsafePolicy,
        receiver_mutability: ReceiverMutability,
    ) -> Expr {
        match (unsafe_policy, receiver_mutability) {
            (UnsafePolicy::ReferencesWrappedAllFunctionsSafe, ReceiverMutability::Const) => {
                parse_quote!(autocxx::CppRef::from_ptr(CppSubclassSync::peer(self)))
            }
            (UnsafePolicy::ReferencesWrappedAllFunctionsSafe, ReceiverMutability::Mutable) => {
                parse_quote!(autocxx::CppMutRef::from_ptr(
                    CppSubclassSync::peer_holder(self).as_mut_ptr()
                ))
            }
            (_, ReceiverMutability::Const) => parse_quote!(CppSubclassSync::peer(self)),
            // SAFETY: the pinned reference lasts for the call alone, while
            // other threads may hold references to the same peer. The peer is
            // a cxx opaque type, zero-sized and `!Unpin`, so the reference
            // covers no bytes, and C++ never moves the peer; what the method
            // does to it concurrently is the thread safety declaring the
            // subclass `sync` asserts. See
            // `CppSubclassCppPeerHolderSync::as_mut_ptr`.
            (_, ReceiverMutability::Mutable) => parse_quote!(unsafe {
                ::core::pin::Pin::new_unchecked(
                    &mut *CppSubclassSync::peer_holder(self).as_mut_ptr(),
                )
            }),
        }
    }

    fn generate_subclass_fn(
        &self,
        api_name: &Ident,
        details: RustSubclassFnDetails,
        subclass: &SubclassName,
    ) -> RsCodegenResult {
        let params = details.params;
        let ret = details.ret;
        // cxx refuses an `extern "Rust"` function with a raw pointer parameter
        // unless it is declared unsafe, and under
        // `ReferencesWrappedAllFunctionsSafe` every C++ reference this method
        // takes is one. The Rust definition has to match the declaration, so
        // both read from here; the `_methods` trait item this forwards to is
        // still safe, because by then each pointer is back inside a `CppRef`.
        let unsafe_token = details.requires_unsafe.wrapper_token().or_else(|| {
            params
                .iter()
                .any(|param| matches!(&param.0, FnArg::Typed(pt) if matches!(*pt.ty, Type::Ptr(_))))
                .then(|| parse_quote! { unsafe })
        });
        let global_def = quote! { #unsafe_token fn #api_name(#params) #ret };
        let params = unqualify_params(minisynize_punctuated(params), self.bridge_type_names);
        let ret = unqualify_ret_type(ret.into(), self.bridge_type_names);
        let method_name = details.method_name;
        let cxxbridge_decl: ForeignItemFn =
            parse_quote! { #unsafe_token fn #api_name(#params) #ret; };
        // The trait implemented by the Rust subclass sees each parameter the
        // way Rust would rather have it, so undo whatever the Rust-calls-C++
        // direction did to it on the way past.
        let args: Punctuated<Expr, Comma> = Self::args_from_sig(&cxxbridge_decl.sig.inputs)
            .zip(details.cpp_impl.argument_conversion.iter())
            .map(
                |(arg, conversion)| match conversion.inverse_rust_conversion() {
                    Some((_, wrapper)) => parse_quote! { #wrapper::from_ptr(#arg) },
                    None => arg,
                },
            )
            .collect();
        // And the same for what it hands back. The bridge returns the pointer
        // cxx requires; the trait item speaks in wrappers, so unwrap what it
        // gives us. `as_ptr`/`as_mut_ptr` are safe: no reference is created,
        // and the pointer's onward journey is into C++, where the returned
        // reference has to outlive the call by C++'s own rules for a virtual
        // method - which this wrapper neither strengthens nor weakens.
        let return_unwrap = details
            .cpp_impl
            .return_conversion
            .as_ref()
            .and_then(TypeConversionPolicy::inverse_rust_return_conversion)
            .map(|(_, unwrap)| unwrap);
        let superclass_id = details.superclass.get_final_ident();
        let sync = self.config.is_sync_subclass(&subclass.id().to_string());
        let methods_trait = SubclassName::methods_trait_name(&details.superclass, sync);
        let methods_trait = methods_trait.to_type_path();
        let (deref_ty, deref_call, borrow, mut_token) = match details.receiver_mutability {
            ReceiverMutability::Const => ("Deref", "deref", "try_borrow", None),
            ReceiverMutability::Mutable => (
                "DerefMut",
                "deref_mut",
                "try_borrow_mut",
                Some(syn::token::Mut(Span::call_site())),
            ),
        };
        let deref_ty = make_ident(deref_ty);
        let deref_call = make_ident(deref_call);
        let borrow = make_ident(borrow);
        let destroy_panic_msg = format!("Rust subclass API (method {} of subclass {} of superclass {}) called after subclass destroyed", method_name, subclass.0.name, superclass_id);
        let reentrancy_panic_msg = format!("Rust subclass API (method {} of subclass {} of superclass {}) called whilst subclass already borrowed - likely a re-entrant call",  method_name, subclass.0.name, superclass_id);
        let holder = match cxxbridge_decl.sig.inputs.first() {
            Some(FnArg::Typed(pt)) => match &*pt.pat {
                syn::Pat::Ident(id) => id.ident.clone(),
                _ => panic!("Subclass function's holder parameter had no name"),
            },
            _ => panic!("Subclass function had no holder parameter"),
        };
        // One expression, with the borrow of the Rust object held in
        // temporaries which last until it has been evaluated. A `let` would
        // need a name, and the method's parameters are in scope under
        // whatever names C++ gave them: a parameter called the same as a
        // local here would be shadowed by it, and the local passed on in its
        // place.
        let call: Expr = if sync {
            // SAFETY: C++ passes its peer's `obs` field, which lives at least
            // until the peer is destroyed, and does not destroy the peer
            // during the call. The reference made from it ends once the weak
            // reference is upgraded; the `Arc` this yields keeps the object
            // alive for the call, and dropping it at the end may destroy the
            // object, the peer and the holder in turn.
            parse_quote! {
                #methods_trait :: #method_name (
                    &*unsafe { (*#holder).0.get() }
                        .expect(#destroy_panic_msg),
                    #args
                )
            }
        } else {
            parse_quote! {
                #methods_trait :: #method_name (
                    ::core::ops::#deref_ty::#deref_call(
                        & #mut_token #holder.0
                            .get()
                            .expect(#destroy_panic_msg)
                            .as_ref()
                            .#borrow()
                            .expect(#reentrancy_panic_msg)
                    ),
                    #args
                )
            }
        };
        let call: Expr = match return_unwrap {
            Some(unwrap) => parse_quote!( #call.#unwrap() ),
            None => call,
        };
        // C++ assumes a `noreturn` method never returns, so an override which
        // does must not hand control back to it.
        let call: Expr = if details.never_returns {
            parse_quote! { { #call; ::std::process::abort() } }
        } else {
            call
        };
        RsCodegenResult {
            global_items: vec![parse_quote! {
                #global_def {
                    #call
                }
            }],
            extern_rust_mod_items: vec![ForeignItem::Fn(cxxbridge_decl)],
            ..Default::default()
        }
    }

    /// The Rust half of one closure signature: the holder of a boxed closure,
    /// which the C++ callable owns through a `rust::Box`, and the
    /// `extern "Rust"` trampoline it calls the closure through. See
    /// [`ClosureGlue`].
    ///
    /// The holder's closure is `Send + Sync + 'static`, which is what the C++
    /// side may do with it: see [`function_wrapper_rs::closure_bound`]. cxx's
    /// trampoline and its `rust::Box` destructor each abort the process if
    /// the closure or its destructor panics, since neither may unwind into C++.
    ///
    /// SAFETY: each argument is a valid value of its Rust type whatever C++
    /// passes, which the analysis ensures by accepting only these kinds:
    /// - integers and `char` (a C integer type in Rust, never `char`): every
    ///   bit pattern of the C++ type is a value of the Rust integer;
    /// - floating point: every bit pattern is an `f32`/`f64`;
    /// - `bool`: a C++ `bool` object holds only `false` or `true` in a program
    ///   without undefined behaviour, by value and through `const bool&`,
    ///   and the ABI passes it as 0 or 1;
    /// - raw pointers: any address is a valid raw pointer, and only `unsafe`
    ///   Rust reads through one;
    /// - `const` references to `std::string` and to a bound class: the Rust
    ///   type is opaque or a POD of the same layout, and the reference is
    ///   valid for the call, which is C++'s promise for any reference it
    ///   passes; the closure cannot keep it beyond that.
    ///
    /// Enums are refused, by value and by reference: C++ may hold any value
    /// of the underlying type in one, and the Rust enum allows only its
    /// enumerators. So are `char16_t`, `char32_t` and `wchar_t`.
    fn generate_closure(&self, glue: &ClosureGlue) -> (Vec<ForeignItem>, Vec<Item>) {
        let holder = make_ident(&glue.holder);
        let trampoline = make_ident(glue.trampoline());
        let params = &glue.params;
        let ret = glue.ret.as_ref().map(|ret| quote! { -> #ret });
        let args: Vec<_> = (0..params.len())
            .map(|i| make_ident(format!("arg{i}")))
            .collect();
        let bridge_params = params
            .iter()
            .map(|ty| unqualify_type(ty.0.clone(), self.bridge_type_names));
        let bridge_ret = glue.ret.as_ref().map(|ret| {
            let ret = unqualify_type(ret.0.clone(), self.bridge_type_names);
            quote! { -> #ret }
        });
        // cxx takes a raw pointer in an `extern "Rust"` function only if it
        // is declared unsafe; the definition matches the declaration.
        let unsafe_token = glue.takes_pointer().then(|| quote! { unsafe });
        let bridge_items = vec![
            parse_quote! {
                pub type #holder;
            },
            parse_quote! {
                #unsafe_token fn #trampoline(holder: &#holder, #(#args: #bridge_params),*) #bridge_ret;
            },
        ];
        let items = vec![
            parse_quote! {
                #[doc(hidden)]
                pub struct #holder(::std::boxed::Box<dyn ::core::ops::Fn(#(#params),*) #ret + ::core::marker::Send + ::core::marker::Sync>);
            },
            parse_quote! {
                #unsafe_token fn #trampoline(holder: &#holder, #(#args: #params),*) #ret {
                    (holder.0)(#(#args),*)
                }
            },
        ];
        (bridge_items, items)
    }

    /// The Rust half of a function pointer parameter passed a closure: a
    /// generic `extern "C"` trampoline per signature, which C++ calls as the
    /// function pointer, and the generic function which hands C++ its
    /// address for one closure type. A function pointer has no slot for
    /// state, so the closure must capture nothing; the trampoline calls a
    /// value of its type parameter it conjures. A panic in the closure aborts
    /// the process: it may not unwind out of an `extern "C"` function.
    ///
    /// The trampoline takes the types the closure does, which have the ABI
    /// of the C++ types the function pointer declares: a C integer newtype
    /// or an enum newtype is `#[repr(transparent)]` over the integer, and
    /// the rest are the same types. Each is valid whatever C++ passes, by
    /// the same argument as [`Self::generate_closure`]'s.
    ///
    /// SAFETY of the reference the trampoline conjures: `F` is zero-sized,
    /// which the erasing function asserts at compile time before handing out
    /// the trampoline's address, so a dangling, aligned pointer is a valid
    /// reference to a value of it. A value of `F` was moved into that
    /// function and forgotten, never dropped, so the reference stands for a
    /// value which exists for the rest of the program, as a leaked one does.
    /// `F: Fn + Sync` permits any number of calls through shared references,
    /// from any thread.
    fn generate_stateless_closure(glue: &ClosureGlue) -> Vec<Item> {
        let erase = make_ident(glue.stateless_erase());
        let trampoline = make_ident(glue.stateless_trampoline());
        let params = &glue.params;
        let ret = glue.ret.as_ref().map(|ret| quote! { -> #ret });
        let args: Vec<_> = (0..params.len())
            .map(|i| make_ident(format!("arg{i}")))
            .collect();
        let bound = quote! {
            ::core::ops::Fn(#(#params),*) #ret + ::core::marker::Send + ::core::marker::Sync + 'static
        };
        vec![
            parse_quote! {
                #[doc(hidden)]
                pub fn #erase<F: #bound>(f: F) -> *const () {
                    const {
                        assert!(
                            ::core::mem::size_of::<F>() == 0,
                            "a C++ function pointer cannot carry captured state: pass a function, or a closure which captures nothing"
                        );
                    };
                    // Never dropped: the trampoline stands for it from now on.
                    ::core::mem::forget(f);
                    let trampoline: unsafe extern "C" fn(#(#params),*) #ret = #trampoline::<F>;
                    trampoline as *const ()
                }
            },
            parse_quote! {
                #[doc(hidden)]
                unsafe extern "C" fn #trampoline<F: #bound>(#(#args: #params),*) #ret {
                    // SAFETY: see `generate_stateless_closure`.
                    let f: &F = unsafe { ::core::ptr::NonNull::<F>::dangling().as_ref() };
                    f(#(#args),*)
                }
            },
        ]
    }

    /// The Rust half of a callback a `callback!` directive pairs with a
    /// context: a generic `extern "C"` trampoline per signature, context
    /// slot and scope, which C++ calls as the callback and which finds the
    /// closure through the context, a destroy function where the scope has
    /// one, and the generic function which makes their addresses and the
    /// context for one closure. Each comes with its name, since the
    /// trampoline of one scope is shared by both kinds of destroy function.
    /// A panic in the closure, or in dropping it, aborts the process: it may
    /// not unwind out of an `extern "C"` function.
    ///
    /// The arguments are valid values of their Rust types whatever C++
    /// passes, by the same argument as [`Self::generate_closure`]'s, and
    /// have the ABI of the C++ types, as [`Self::generate_stateless_closure`]
    /// says.
    ///
    /// * `call`: the context is the address of the closure, borrowed by the
    ///   wrapper for the whole call, which the directive promises every call
    ///   of the callback falls within, on the calling thread.
    /// * `notified`: the context is an `autocxx::callback::SharedClosure`,
    ///   whose reference C++ holds until it calls the destroy function. Each
    ///   call takes a reference of its own first, so a closure which makes
    ///   C++ destroy the context keeps its captures until it returns.
    ///   `Send + Sync + 'static`: C++ calls it from any thread, at any time
    ///   before the destroy function, and frees it on any thread.
    /// * `forever`: the context is the closure, leaked, which C++ calls from
    ///   any thread at any time.
    /// * `manual`: the context is the closure, boxed, which C++ calls from
    ///   any thread until `autocxx::CallbackHandle::release` frees it.
    /// * `once`: the context is the closure, boxed, which its single call
    ///   takes back and consumes. A callback never called leaks it.
    fn generate_context_closure(glue: &ContextGlue) -> Vec<(String, Item)> {
        let pass = make_ident(glue.pass());
        let trampoline = make_ident(glue.trampoline());
        let all_params = &glue.glue.params;
        let visible = glue.visible_params();
        let ret = glue.glue.ret.as_ref().map(|ret| quote! { -> #ret });
        let args: Vec<_> = (0..all_params.len())
            .map(|i| make_ident(format!("arg{i}")))
            .collect();
        let context = &args[glue.slot];
        let visible_args: Vec<_> = args
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != glue.slot)
            .map(|(_, arg)| arg)
            .collect();
        let callable = quote! { ::core::ops::Fn(#(#visible),*) #ret };
        let bound = match glue.scope {
            CallbackScope::Call => callable,
            CallbackScope::Notified | CallbackScope::Forever | CallbackScope::Manual => {
                quote! { #callable + ::core::marker::Send + ::core::marker::Sync + 'static }
            }
            CallbackScope::Once => {
                quote! { ::core::ops::FnOnce(#(#visible),*) #ret + ::core::marker::Send + 'static }
            }
        };
        let trampoline_type = quote! { unsafe extern "C" fn(#(#all_params),*) #ret };
        let mut items = Vec::new();
        match glue.scope {
            CallbackScope::Call => {
                items.push(parse_quote! {
                    #[doc(hidden)]
                    pub fn #pass<F: #bound>(f: &F) -> (*const (), *const ()) {
                        let trampoline: #trampoline_type = #trampoline::<F>;
                        (trampoline as *const (), (f as *const F).cast())
                    }
                });
                items.push(parse_quote! {
                    #[doc(hidden)]
                    unsafe extern "C" fn #trampoline<F: #bound>(#(#args: #all_params),*) #ret {
                        // SAFETY: the context is the `&F` `pass` made, which C++
                        // hands back unchanged, and only to this callback, during
                        // the call the wrapper borrows the closure for: the
                        // `callback!` directive's promise for this scope.
                        let f: &F = unsafe { &*#context.cast::<F>() };
                        f(#(#visible_args),*)
                    }
                });
            }
            CallbackScope::Notified => {
                let destroy = make_ident(glue.destroy());
                let destroy_param = glue
                    .destroy
                    .as_ref()
                    .expect("scope = notified names a destroy function");
                items.push(parse_quote! {
                    #[doc(hidden)]
                    pub fn #pass<F: #bound>(f: F) -> (*const (), *const (), *const ()) {
                        let trampoline: #trampoline_type = #trampoline::<F>;
                        let destroy: unsafe extern "C" fn(#destroy_param) = #destroy::<F>;
                        (
                            trampoline as *const (),
                            autocxx::callback::SharedClosure::into_context(f).cast_const().cast(),
                            destroy as *const (),
                        )
                    }
                });
                items.push(parse_quote! {
                    #[doc(hidden)]
                    unsafe extern "C" fn #trampoline<F: #bound>(#(#args: #all_params),*) #ret {
                        // SAFETY: the context is the `SharedClosure<F>` `pass`
                        // made, which C++ hands back unchanged, and only to this
                        // callback, holding its reference until it calls the
                        // destroy function, which it does not do while a call
                        // is entering: the `callback!` directive's promise for
                        // this scope.
                        let call = unsafe {
                            autocxx::callback::SharedClosure::<F>::enter(
                                #context.cast::<::core::ffi::c_void>(),
                            )
                        };
                        (call.closure())(#(#visible_args),*)
                    }
                });
                items.push(parse_quote! {
                    #[doc(hidden)]
                    unsafe extern "C" fn #destroy<F: #bound>(context: #destroy_param) {
                        // SAFETY: the context is the `SharedClosure<F>` `pass`
                        // made, which C++ hands back unchanged and destroys
                        // once: the `callback!` directive's promise for this
                        // scope.
                        unsafe {
                            autocxx::callback::SharedClosure::<F>::release(
                                context.cast::<::core::ffi::c_void>(),
                            )
                        }
                    }
                });
            }
            CallbackScope::Once => {
                items.push(parse_quote! {
                    #[doc(hidden)]
                    pub fn #pass<F: #bound>(f: F) -> (*const (), *const ()) {
                        let trampoline: #trampoline_type = #trampoline::<F>;
                        (
                            trampoline as *const (),
                            ::std::boxed::Box::into_raw(::std::boxed::Box::new(f))
                                .cast_const()
                                .cast(),
                        )
                    }
                });
                items.push(parse_quote! {
                    #[doc(hidden)]
                    unsafe extern "C" fn #trampoline<F: #bound>(#(#args: #all_params),*) #ret {
                        // SAFETY: the context is the `Box<F>` `pass` made, which
                        // C++ hands back unchanged, and only to this callback, at
                        // most once: the `callback!` directive's promise for this
                        // scope. Taking it back here is the one release, after
                        // which the closure runs and its captures go with it.
                        let f = unsafe { ::std::boxed::Box::from_raw(#context.cast::<F>() as *mut F) };
                        f(#(#visible_args),*)
                    }
                });
            }
            CallbackScope::Manual => {
                items.push(parse_quote! {
                    #[doc(hidden)]
                    pub fn #pass<F: #bound>(f: F) -> (*const (), *const (), autocxx::CallbackHandle) {
                        let trampoline: #trampoline_type = #trampoline::<F>;
                        let (context, handle) = autocxx::CallbackHandle::into_context(f);
                        (trampoline as *const (), context.cast_const().cast(), handle)
                    }
                });
                items.push(parse_quote! {
                    #[doc(hidden)]
                    unsafe extern "C" fn #trampoline<F: #bound>(#(#args: #all_params),*) #ret {
                        // SAFETY: the context is the closure `pass` boxed, which
                        // C++ hands back unchanged, and only to this callback,
                        // and which is freed only by `CallbackHandle::release`,
                        // whose caller promises C++ no longer calls it. `F:
                        // Sync` lets any thread call it.
                        let f: &F = unsafe { &*#context.cast::<F>() };
                        f(#(#visible_args),*)
                    }
                });
            }
            CallbackScope::Forever => {
                items.push(parse_quote! {
                    #[doc(hidden)]
                    pub fn #pass<F: #bound>(f: F) -> (*const (), *const ()) {
                        let trampoline: #trampoline_type = #trampoline::<F>;
                        (
                            trampoline as *const (),
                            autocxx::callback::leak_closure(f).cast_const().cast(),
                        )
                    }
                });
                items.push(parse_quote! {
                    #[doc(hidden)]
                    unsafe extern "C" fn #trampoline<F: #bound>(#(#args: #all_params),*) #ret {
                        // SAFETY: the context is the closure `pass` leaked, which
                        // lives for the rest of the program and which C++ hands
                        // back unchanged, and only to this callback: the
                        // `callback!` directive's promise. `F: Sync` lets any
                        // thread call it.
                        let f: &F = unsafe { &*#context.cast::<F>() };
                        f(#(#visible_args),*)
                    }
                });
            }
        }
        items
            .into_iter()
            .map(|item: Item| {
                let name = match &item {
                    Item::Fn(f) => f.sig.ident.to_string(),
                    _ => unreachable!("only functions are made here"),
                };
                (name, item)
            })
            .collect()
    }

    fn args_from_sig(params: &Punctuated<FnArg, Comma>) -> impl Iterator<Item = Expr> + '_ {
        params.iter().skip(1).filter_map(|fnarg| match fnarg {
            syn::FnArg::Receiver(_) => None,
            syn::FnArg::Typed(fnarg) => match &*fnarg.pat {
                syn::Pat::Ident(id) => Some(Self::id_to_expr(&id.ident)),
                _ => None,
            },
        })
    }

    /// Declare the three C++ helpers of a `std::shared_ptr<const T>` holder in
    /// the bridge, and put a method for each on the holder itself.
    ///
    /// The holder is opaque, so these are what make it usable at all: without
    /// them a caller could receive one and hand it back to C++, and nothing
    /// else. They are written here rather than synthesized as `Api::Function`s
    /// because the holder is manufactured during function analysis, which is
    /// over by the time such a function could be analysed - see
    /// `FnAnalyzer::analyze_functions`, whose extra APIs are added with
    /// `add_analysis` and so can only be types.
    ///
    /// See google/autocxx#799.
    fn generate_shared_ptr_surface(
        &self,
        name: &QualifiedName,
        bridge_id: &crate::minisyn::Ident,
        payload: &Type,
        result: &mut RsCodegenResult,
    ) {
        let base = holder_companion_base(name, &self.named_per_bridge, self.config);
        // The bridge mod has a flat namespace and spells cxx's own types
        // unqualified, so every type in a declaration there needs the same
        // treatment a function signature gets. The output mod, where the
        // methods go, uses the qualified spellings instead.
        let holder = name.get_final_ident();
        let bridge_payload = unqualify_type(payload.clone(), self.bridge_type_names);
        let wrapped = matches!(
            self.unsafe_policy,
            UnsafePolicy::ReferencesWrappedAllFunctionsSafe
        );
        let mut methods: Vec<ImplItem> = Vec::new();
        for shim in SharedPtrShim::ALL {
            let shim_id = make_ident(shim.cpp_name(&base));
            let method_id = make_ident(shim.rust_name());
            // A `CppRef` is the one return here which safe code may go on to
            // *dereference*: under this policy it is what a C++ `const T&`
            // parameter takes, and the generated C++ wrapper turns it back
            // into a reference with `(*p)` - no `unsafe` anywhere in the
            // caller. Every other function which hands one out got it from a
            // C++ function returning a real reference; `std::shared_ptr::get`
            // is documented to return null, and with the aliasing constructor
            // may return a pointer this holder does not keep alive. So this
            // one method is `unsafe`, and its safety comment is where the
            // caller vouches for what the C++ header would have promised.
            let unsafety: Option<syn::token::Unsafe> =
                matches!(shim, SharedPtrShim::Get if wrapped).then(|| parse_quote! { unsafe });
            let (bridge_ret, method_ret, body): (Type, Type, Expr) = match shim {
                SharedPtrShim::Get if wrapped => (
                    parse_quote! { *const #bridge_payload },
                    parse_quote! { autocxx::CppRef<#payload> },
                    parse_quote! { autocxx::CppRef::from_ptr(cxxbridge::#shim_id(self)) },
                ),
                SharedPtrShim::Get => (
                    parse_quote! { *const #bridge_payload },
                    parse_quote! { *const #payload },
                    parse_quote! { cxxbridge::#shim_id(self) },
                ),
                SharedPtrShim::Clone => (
                    parse_quote! { UniquePtr<#bridge_id> },
                    parse_quote! { cxx::UniquePtr<#holder> },
                    parse_quote! { cxxbridge::#shim_id(self) },
                ),
                SharedPtrShim::UseCount => (
                    parse_quote! { i64 },
                    parse_quote! { i64 },
                    parse_quote! { cxxbridge::#shim_id(self) },
                ),
            };
            result.extern_c_mod_items.push(parse_quote! {
                fn #shim_id(self_: &#bridge_id) -> #bridge_ret;
            });
            let doc = shared_ptr_method_doc(shim, wrapped);
            methods.push(parse_quote! {
                #[doc = #doc]
                pub #unsafety fn #method_id(&self) -> #method_ret {
                    #body
                }
            });
        }
        let doc = shared_ptr_holder_doc();
        result.output_mod_items.push(parse_quote! {
            #[doc = #doc]
            impl #holder {
                #(#methods)*
            }
        });
    }

    /// Declare the two C++ helpers of a `std::unique_ptr<const T>` holder in
    /// the bridge, and put a method for each on the holder itself.
    ///
    /// Written here rather than as synthesized `Api::Function`s for the reason
    /// [`Self::generate_shared_ptr_surface`] gives, and `get` is that surface's
    /// `get` in every respect - the same pointer, the same `unsafe fn` under
    /// the wrapped-references policy, and the same reason for it. What it does
    /// not have is `clone` or `use_count`: a `std::unique_ptr` is the one
    /// owner, so there is nothing to copy and no count to read. See
    /// google/autocxx#799.
    fn generate_unique_ptr_surface(
        &self,
        name: &QualifiedName,
        bridge_id: &crate::minisyn::Ident,
        payload: &Type,
        result: &mut RsCodegenResult,
    ) {
        let base = holder_companion_base(name, &self.named_per_bridge, self.config);
        // As in `generate_shared_ptr_surface`: the bridge mod has a flat
        // namespace, and the output mod, where the methods go, uses the
        // qualified spellings.
        let holder = name.get_final_ident();
        let bridge_payload = unqualify_type(payload.clone(), self.bridge_type_names);
        let wrapped = matches!(
            self.unsafe_policy,
            UnsafePolicy::ReferencesWrappedAllFunctionsSafe
        );
        let mut methods: Vec<ImplItem> = Vec::new();
        for shim in UniquePtrShim::ALL {
            let shim_id = make_ident(shim.cpp_name(&base));
            let method_id = make_ident(shim.rust_name());
            // `std::shared_ptr::get`'s reasoning, unchanged: under this policy
            // a `CppRef` is what safe code may go on to dereference, and the
            // stored pointer may be null.
            let unsafety: Option<syn::token::Unsafe> =
                matches!(shim, UniquePtrShim::Get if wrapped).then(|| parse_quote! { unsafe });
            let (bridge_ret, method_ret, body): (Type, Type, Expr) = match shim {
                UniquePtrShim::Get if wrapped => (
                    parse_quote! { *const #bridge_payload },
                    parse_quote! { autocxx::CppRef<#payload> },
                    parse_quote! { autocxx::CppRef::from_ptr(cxxbridge::#shim_id(self)) },
                ),
                UniquePtrShim::Get => (
                    parse_quote! { *const #bridge_payload },
                    parse_quote! { *const #payload },
                    parse_quote! { cxxbridge::#shim_id(self) },
                ),
                UniquePtrShim::PayloadIsNull => (
                    parse_quote! { bool },
                    parse_quote! { bool },
                    parse_quote! { cxxbridge::#shim_id(self) },
                ),
            };
            result.extern_c_mod_items.push(parse_quote! {
                fn #shim_id(self_: &#bridge_id) -> #bridge_ret;
            });
            let doc = unique_ptr_method_doc(shim, wrapped);
            methods.push(parse_quote! {
                #[doc = #doc]
                pub #unsafety fn #method_id(&self) -> #method_ret {
                    #body
                }
            });
        }
        let doc = unique_ptr_holder_doc();
        result.output_mod_items.push(parse_quote! {
            #[doc = #doc]
            impl #holder {
                #(#methods)*
            }
        });
    }

    /// Declare the one C++ helper of a `const`-reference holder in the bridge,
    /// and put a method for it on the holder itself.
    ///
    /// Written here rather than as a synthesized `Api::Function` for the reason
    /// [`Self::generate_shared_ptr_surface`] gives, and `get` is that
    /// surface's `get` in every respect, `unsafe` under the wrapped-references
    /// policy included. Not being null is not the whole of what a `CppRef`
    /// promises: the referent has to be alive, and a variable of static
    /// storage duration is not alive before its dynamic initialization or
    /// after static destruction - both of which C++ can call into Rust from.
    /// The holder is a `std::reference_wrapper` like any other, at that, so a
    /// header which returns one of its own shares this type and can refer to
    /// whatever it likes. See google/autocxx#94.
    fn generate_const_ref_surface(
        &self,
        name: &QualifiedName,
        bridge_id: &crate::minisyn::Ident,
        payload: &Type,
        result: &mut RsCodegenResult,
    ) {
        let base = holder_companion_base(name, &self.named_per_bridge, self.config);
        // As in `generate_shared_ptr_surface`: the bridge mod has a flat
        // namespace, and the output mod, where the methods go, uses the
        // qualified spellings.
        let holder = name.get_final_ident();
        let bridge_payload = unqualify_type(payload.clone(), self.bridge_type_names);
        let wrapped = matches!(
            self.unsafe_policy,
            UnsafePolicy::ReferencesWrappedAllFunctionsSafe
        );
        let mut methods: Vec<ImplItem> = Vec::new();
        for shim in ConstRefShim::ALL {
            let shim_id = make_ident(shim.cpp_name(&base));
            let method_id = make_ident(shim.rust_name());
            // `std::shared_ptr::get`'s reasoning, less the nullness half:
            // under this policy a `CppRef` is what safe code may go on to
            // dereference, and this one promises a live referent rather than a
            // non-null pointer.
            let unsafety: Option<syn::token::Unsafe> =
                matches!(shim, ConstRefShim::Get if wrapped).then(|| parse_quote! { unsafe });
            let (bridge_ret, method_ret, body): (Type, Type, Expr) = match shim {
                ConstRefShim::Get if wrapped => (
                    parse_quote! { *const #bridge_payload },
                    parse_quote! { autocxx::CppRef<#payload> },
                    parse_quote! { autocxx::CppRef::from_ptr(cxxbridge::#shim_id(self)) },
                ),
                ConstRefShim::Get => (
                    parse_quote! { *const #bridge_payload },
                    parse_quote! { *const #payload },
                    parse_quote! { cxxbridge::#shim_id(self) },
                ),
            };
            result.extern_c_mod_items.push(parse_quote! {
                fn #shim_id(self_: &#bridge_id) -> #bridge_ret;
            });
            let doc = const_ref_method_doc(shim, wrapped);
            methods.push(parse_quote! {
                #[doc = #doc]
                pub #unsafety fn #method_id(&self) -> #method_ret {
                    #body
                }
            });
        }
        let doc = const_ref_holder_doc();
        result.output_mod_items.push(parse_quote! {
            #[doc = #doc]
            impl #holder {
                #(#methods)*
            }
        });
    }

    /// Declare the one C++ helper of a user smart pointer's holder in the
    /// bridge, and put a method for it on the holder itself.
    ///
    /// Written here rather than as a synthesized `Api::Function` for the reason
    /// [`Self::generate_shared_ptr_surface`] gives, and `get` is that surface's
    /// `get` in every respect: the same raw pointer, the same `unsafe fn` under
    /// the wrapped-references policy, and the same reason for it - a smart
    /// pointer may hold nothing, and what it does hold is kept alive by C++ on
    /// terms nothing here knows. The pointer is `*mut` where C++ wrote a
    /// mutable argument, because that is what the template's `get` hands back;
    /// mutating through one is `unsafe` for the ordinary reason, and it is a
    /// raw pointer, so it makes no promise about aliasing to break. See
    /// google/autocxx#670.
    fn generate_custom_ptr_surface(
        &self,
        name: &QualifiedName,
        bridge_id: &crate::minisyn::Ident,
        payload: &Type,
        payload_is_const: bool,
        result: &mut RsCodegenResult,
    ) {
        let base = holder_companion_base(name, &self.named_per_bridge, self.config);
        // As in `generate_shared_ptr_surface`: the bridge mod has a flat
        // namespace, and the output mod, where the methods go, uses the
        // qualified spellings.
        let holder = name.get_final_ident();
        let bridge_payload = unqualify_type(payload.clone(), self.bridge_type_names);
        let wrapped = matches!(
            self.unsafe_policy,
            UnsafePolicy::ReferencesWrappedAllFunctionsSafe
        );
        let mut methods: Vec<ImplItem> = Vec::new();
        for shim in CustomPtrShim::ALL {
            let shim_id = make_ident(shim.cpp_name(&base));
            let method_id = make_ident(shim.rust_name());
            let unsafety: Option<syn::token::Unsafe> =
                matches!(shim, CustomPtrShim::Get if wrapped).then(|| parse_quote! { unsafe });
            // What the bridge declares is what the C++ shim returns, and that
            // is the template's own `get`: a `const T*` for a `MyPtr<const T>`
            // and a `T*` otherwise. cxx typechecks the declaration against the
            // real C++ signature through a function pointer, so the two have to
            // agree exactly.
            let bridge_ret: Type = if payload_is_const {
                parse_quote! { *const #bridge_payload }
            } else {
                parse_quote! { *mut #bridge_payload }
            };
            let (method_ret, body): (Type, Expr) = match shim {
                // A `CppRef` is what safe code may dereference under this
                // policy, and this pointer promises neither to be non-null nor
                // to outlive the call, so the method is `unsafe` and its safety
                // comment is where the caller vouches for both - exactly as for
                // `std::shared_ptr::get`. A mutable payload is handed over as a
                // shared `CppRef` all the same, which is the surface every
                // other holder's `get` has; `CppRef::const_cast` is how a
                // caller asks for the other one.
                CustomPtrShim::Get if wrapped => (
                    parse_quote! { autocxx::CppRef<#payload> },
                    parse_quote! { autocxx::CppRef::from_ptr(cxxbridge::#shim_id(self)) },
                ),
                CustomPtrShim::Get if payload_is_const => (
                    parse_quote! { *const #payload },
                    parse_quote! { cxxbridge::#shim_id(self) },
                ),
                CustomPtrShim::Get => (
                    parse_quote! { *mut #payload },
                    parse_quote! { cxxbridge::#shim_id(self) },
                ),
            };
            result.extern_c_mod_items.push(parse_quote! {
                fn #shim_id(self_: &#bridge_id) -> #bridge_ret;
            });
            let doc = custom_ptr_method_doc(shim, wrapped);
            methods.push(parse_quote! {
                #[doc = #doc]
                pub #unsafety fn #method_id(&self) -> #method_ret {
                    #body
                }
            });
        }
        let doc = custom_ptr_holder_doc();
        result.output_mod_items.push(parse_quote! {
            #[doc = #doc]
            impl #holder {
                #(#methods)*
            }
        });
    }

    /// Declare the two C++ helpers of a `std::weak_ptr<const T>` holder in the
    /// bridge, and put the surface built from them on the holder itself.
    ///
    /// `lock` hands back the `std::shared_ptr<const T>` holder, which is where
    /// the payload becomes readable: a `std::weak_ptr` gives no access to it
    /// at all, so nothing here names the payload and everything a caller can
    /// do with it is on the other holder. `expired` is written in Rust as the
    /// `use_count() == 0` C++ defines it to be, rather than costing a third
    /// shim. See google/autocxx#799.
    fn generate_weak_ptr_surface(
        &self,
        name: &QualifiedName,
        bridge_id: &crate::minisyn::Ident,
        shared_holder: &QualifiedName,
        result: &mut RsCodegenResult,
    ) {
        let base = holder_companion_base(name, &self.named_per_bridge, self.config);
        let holder = name.get_final_ident();
        // Both holders live in the root namespace, so within the output mod
        // the sibling is reached by its own name; the bridge mod, being flat,
        // needs the name settled for it there.
        let shared_id = shared_holder.get_final_ident();
        let shared_bridge_id = self.bridge_type_names.get(shared_holder);
        for shim in WeakPtrShim::ALL {
            let shim_id = make_ident(shim.cpp_name(&base));
            result.extern_c_mod_items.push(match shim {
                WeakPtrShim::Lock => parse_quote! {
                    fn #shim_id(self_: &#bridge_id) -> UniquePtr<#shared_bridge_id>;
                },
                WeakPtrShim::UseCount => parse_quote! {
                    fn #shim_id(self_: &#bridge_id) -> i64;
                },
            });
        }
        let lock_id = make_ident(WeakPtrShim::Lock.cpp_name(&base));
        let use_count_id = make_ident(WeakPtrShim::UseCount.cpp_name(&base));
        let holder_doc = weak_ptr_holder_doc();
        let lock_doc = weak_ptr_lock_doc();
        let use_count_doc = weak_ptr_use_count_doc();
        let expired_doc = weak_ptr_expired_doc();
        result.output_mod_items.push(parse_quote! {
            #[doc = #holder_doc]
            impl #holder {
                #[doc = #lock_doc]
                pub fn lock(&self) -> cxx::UniquePtr<#shared_id> {
                    cxxbridge::#lock_id(self)
                }

                #[doc = #use_count_doc]
                pub fn use_count(&self) -> i64 {
                    cxxbridge::#use_count_id(self)
                }

                #[doc = #expired_doc]
                pub fn expired(&self) -> bool {
                    self.use_count() == 0
                }
            }
        });
    }

    /// Declare the two C++ helpers of a `std::vector<T*>` holder in the
    /// bridge, and put the read-only surface built from them on the holder
    /// itself.
    ///
    /// Written here rather than as synthesized `Api::Function`s for the reason
    /// [`Self::generate_shared_ptr_surface`] gives, and shaped after
    /// `cxx::CxxVector`, which is what a caller reaching for a `std::vector`
    /// will already know: `len`, `is_empty`, a checked `get`, an unchecked
    /// one, and `iter`.
    ///
    /// Every one of them hands back the element by value - a copy of the
    /// stored `T*`. That is the whole safety story of this type. The vector
    /// owns its pointers and not their pointees, so it makes no promise about
    /// what one points at and this makes none either: the element is a raw
    /// pointer under every unsafe policy, may be null, and needs `unsafe` to
    /// dereference. It follows that a later mutation of the vector cannot
    /// change which address a caller is holding - nothing handed out is a
    /// borrow of an element's slot - though it says nothing about what that
    /// address points at, which the vector never spoke for.
    ///
    /// Rust reads it and makes an empty one, for C++ to fill through a
    /// reference; it does not change one. See google/autocxx#330.
    fn generate_vector_surface(
        &self,
        name: &QualifiedName,
        bridge_id: &crate::minisyn::Ident,
        element: &Type,
        result: &mut RsCodegenResult,
    ) {
        let base = holder_companion_base(name, &self.named_per_bridge, self.config);
        // As in `generate_shared_ptr_surface`: the bridge mod has a flat
        // namespace, and the output mod, where the methods go, uses the
        // qualified spellings.
        let holder = name.get_final_ident();
        let bridge_element = unqualify_type(element.clone(), self.bridge_type_names);
        for shim in VectorShim::ALL {
            let shim_id = make_ident(shim.cpp_name(&base));
            result.extern_c_mod_items.push(match shim {
                VectorShim::New => parse_quote! {
                    fn #shim_id() -> UniquePtr<#bridge_id>;
                },
                VectorShim::Len => parse_quote! {
                    fn #shim_id(self_: &#bridge_id) -> usize;
                },
                // cxx would insist this be an `unsafe fn` if a raw pointer
                // were a *parameter*; returning one is safe, here as in every
                // other binding autocxx writes for a C++ function returning
                // `T*`. What is unsafe is the index, and the mod this is
                // declared in is private to the generated `ffi` mod, so the
                // only way to reach it is the `unsafe fn` below.
                VectorShim::GetUnchecked => parse_quote! {
                    fn #shim_id(self_: &#bridge_id, pos: usize) -> #bridge_element;
                },
            });
        }
        let new_id = make_ident(VectorShim::New.cpp_name(&base));
        let len_id = make_ident(VectorShim::Len.cpp_name(&base));
        let get_unchecked_id = make_ident(VectorShim::GetUnchecked.cpp_name(&base));
        let holder_doc = vector_holder_doc();
        let new_doc = vector_new_doc();
        let len_doc = vector_len_doc();
        let is_empty_doc = vector_is_empty_doc();
        let get_doc = vector_get_doc();
        let get_unchecked_doc = vector_get_unchecked_doc();
        let iter_doc = vector_iter_doc();
        result.output_mod_items.push(parse_quote! {
            #[doc = #holder_doc]
            impl #holder {
                #[doc = #new_doc]
                pub fn new() -> ::cxx::UniquePtr<Self> {
                    cxxbridge::#new_id()
                }

                #[doc = #len_doc]
                pub fn len(&self) -> ::core::primitive::usize {
                    cxxbridge::#len_id(self)
                }

                #[doc = #is_empty_doc]
                pub fn is_empty(&self) -> bool {
                    self.len() == 0
                }

                #[doc = #get_unchecked_doc]
                pub unsafe fn get_unchecked(&self, pos: ::core::primitive::usize) -> #element {
                    cxxbridge::#get_unchecked_id(self, pos)
                }

                #[doc = #get_doc]
                pub fn get(&self, pos: ::core::primitive::usize) -> ::core::option::Option<#element> {
                    if pos < self.len() {
                        // Safe: the bound was just read from the vector, and
                        // nothing between there and here can have changed it -
                        // this thread makes no other call into C++, and any
                        // other thread mutating a vector Rust holds a
                        // reference to is already a data race the caller owes
                        // us against.
                        ::core::option::Option::Some(unsafe { self.get_unchecked(pos) })
                    } else {
                        ::core::option::Option::None
                    }
                }

                #[doc = #iter_doc]
                pub fn iter(&self) -> impl ::core::iter::Iterator<Item = #element> + '_ {
                    (0usize..).map_while(move |pos| self.get(pos))
                }
            }
        });
    }

    /// Declare a bound map's C++ helpers in the bridge, and put `len`,
    /// `is_empty`, `get`, `index_mut`, `try_insert`, `insert_or_assign`,
    /// `erase` and `iter` on the map itself, and for an enum mapped type
    /// `get_copied`. Where any but the first two is
    /// withheld, an associated function of that name carries the reason, so
    /// calling it as a method does not compile. `&Map` is `IntoIterator`
    /// exactly where `iter` is generated.
    fn generate_map_surface(
        &self,
        name: &QualifiedName,
        bridge_id: &crate::minisyn::Ident,
        lookup: &MapLookup,
        container: MapContainer,
        construction: &MapConstruction,
        result: &mut RsCodegenResult,
    ) {
        let holder = name.get_final_ident();
        let new: ImplItem = match construction.new_fn() {
            Ok(()) => {
                let new_id = make_ident(MapShim::New.cpp_name(name, self.config));
                result.extern_c_mod_items.push(parse_quote! {
                    fn #new_id() -> UniquePtr<#bridge_id>;
                });
                let doc = map_new_doc(container);
                parse_quote! {
                    #[doc = #doc]
                    pub fn new() -> ::cxx::UniquePtr<Self> {
                        cxxbridge::#new_id()
                    }
                }
            }
            Err(refusal) => {
                let doc = stub_doc(&refusal);
                parse_quote! {
                    // Holds the name of the constructor it stands in for.
                    #[allow(clippy::new_ret_no_self)]
                    #[doc = #doc]
                    const fn new(_uhoh: autocxx::BindingGenerationFailure) {}
                }
            }
        };
        let len_id = make_ident(MapShim::Len.cpp_name(name, self.config));
        let is_empty_id = make_ident(MapShim::IsEmpty.cpp_name(name, self.config));
        result.extern_c_mod_items.push(parse_quote! {
            fn #len_id(self_: &#bridge_id) -> usize;
        });
        result.extern_c_mod_items.push(parse_quote! {
            fn #is_empty_id(self_: &#bridge_id) -> bool;
        });
        let (get, iter) = lookup.operations(self.unsafe_policy);
        // A `std::string` key is any `autocxx::StringParam`: a C++ string
        // goes to the shim taking `key_type`, a Rust string to its `_str`
        // twin, which builds the `std::string`.
        let string_key = lookup.string_key();
        let key_param = |key: &Type| -> Type {
            if string_key {
                parse_quote! { impl autocxx::StringParam }
            } else {
                parse_quote! { &#key }
            }
        };
        let key_doc = |doc: String| -> String {
            if string_key {
                format!("{doc}\n\n{}", map_string_key_doc())
            } else {
                doc
            }
        };
        let call = |shim: MapShim, str_shim: MapShim, rest: TokenStream| -> TokenStream {
            let id = make_ident(shim.cpp_name(name, self.config));
            if string_key {
                let str_id = make_ident(str_shim.cpp_name(name, self.config));
                string_param_call(&quote! { key }, &id, &str_id, &rest)
            } else {
                quote! { cxxbridge::#id(self, key #rest) }
            }
        };
        let get: ImplItem = match get {
            Ok((key, value)) => {
                let (key, value): (&Type, &Type) = (key, value);
                let get_id = make_ident(MapShim::Get.cpp_name(name, self.config));
                let bridge_key = unqualify_type(key.clone(), self.bridge_type_names);
                let bridge_value = unqualify_type(value.clone(), self.bridge_type_names);
                result.extern_c_mod_items.push(parse_quote! {
                    fn #get_id(self_: &#bridge_id, key: &#bridge_key) -> *const #bridge_value;
                });
                let doc = key_doc(map_get_doc(container));
                let key_param = key_param(key);
                let found = call(MapShim::Get, MapShim::GetStr, quote! {});
                // SAFETY: the shim answers null or the address of the mapped
                // value in a node of the map `self` borrows - not a copy, and
                // not `key`, which may go at once (for a Rust string, the
                // `get_str` shim's temporary `std::string` is gone before it
                // returns). A node and its value stay put until the map is
                // mutated or destroyed, and the result
                // borrows `self`: Rust's only route to either is
                // `Pin<&mut Self>` or dropping the owner, both shut out while
                // it lives. C++ doing either behind a live reference is
                // already the caller's to exclude under autocxx's references
                // policy.
                parse_quote! {
                    #[doc = #doc]
                    pub fn get(&self, key: #key_param) -> ::core::option::Option<&#value> {
                        let found = #found;
                        unsafe { found.as_ref() }
                    }
                }
            }
            Err(refusal) => {
                let doc = stub_doc(&refusal);
                parse_quote! {
                    #[doc = #doc]
                    const fn get(_uhoh: autocxx::BindingGenerationFailure) {}
                }
            }
        };
        let get_copied: Option<ImplItem> =
            lookup
                .get_copied(self.unsafe_policy)
                .map(|get_copied| match get_copied {
                    Ok((key, value, copied)) => {
                        let (key, value): (&Type, &Type) = (key, value);
                        let get_copied_id =
                            make_ident(MapShim::GetCopied.cpp_name(name, self.config));
                        let bridge_key = unqualify_type(key.clone(), self.bridge_type_names);
                        let repr = Ident::new(copied.repr.rust_name(), Span::call_site());
                        result.extern_c_mod_items.push(parse_quote! {
                            fn #get_copied_id(self_: &#bridge_id, key: &#bridge_key, value: &mut #repr) -> bool;
                        });
                        if string_key {
                            let str_id =
                                make_ident(MapShim::GetCopiedStr.cpp_name(name, self.config));
                            result.extern_c_mod_items.push(parse_quote! {
                                fn #str_id(self_: &#bridge_id, key: &str, value: &mut #repr) -> bool;
                            });
                        }
                        let doc = key_doc(map_get_copied_doc(
                            container,
                            copied.construction.is_checked(),
                        ));
                        let raw = Ident::new("value", Span::call_site());
                        let checked = checked_enum(value, copied, &raw);
                        let key_param = key_param(key);
                        let found = call(
                            MapShim::GetCopied,
                            MapShim::GetCopiedStr,
                            quote! { , &mut #raw },
                        );
                        parse_quote! {
                            #[doc = #doc]
                            pub fn get_copied(&self, key: #key_param) -> ::core::option::Option<#value> {
                                let mut #raw: ::core::primitive::#repr = 0;
                                if !#found {
                                    return ::core::option::Option::None;
                                }
                                ::core::option::Option::Some(#checked)
                            }
                        }
                    }
                    Err(refusal) => {
                        let doc = stub_doc(&refusal);
                        parse_quote! {
                            #[doc = #doc]
                            const fn get_copied(_uhoh: autocxx::BindingGenerationFailure) {}
                        }
                    }
                });
        let get_str: Option<ImplItem> = lookup.get_str(self.unsafe_policy).map(|value| {
            let value: &Type = value;
            let get_str_id = make_ident(MapShim::GetStr.cpp_name(name, self.config));
            let bridge_value = unqualify_type(value.clone(), self.bridge_type_names);
            result.extern_c_mod_items.push(parse_quote! {
                fn #get_str_id(self_: &#bridge_id, key: &str) -> *const #bridge_value;
            });
            let doc = map_get_str_doc();
            parse_quote! {
                #[doc = #doc]
                pub fn get_str(&self, key: &::core::primitive::str) -> ::core::option::Option<&#value> {
                    self.get(key)
                }
            }
        });
        let index_mut: ImplItem = match lookup.index_mut(self.unsafe_policy) {
            Ok((key, value, form)) => {
                let (key, value): (&Type, &Type) = (key, value);
                let index_mut_id = make_ident(MapShim::IndexMut.cpp_name(name, self.config));
                let bridge_key = unqualify_type(key.clone(), self.bridge_type_names);
                let bridge_value = unqualify_type(value.clone(), self.bridge_type_names);
                result.extern_c_mod_items.push(parse_quote! {
                    fn #index_mut_id(self_: Pin<&mut #bridge_id>, key: &#bridge_key) -> *mut #bridge_value;
                });
                if string_key {
                    let str_id = make_ident(MapShim::IndexMutStr.cpp_name(name, self.config));
                    result.extern_c_mod_items.push(parse_quote! {
                        fn #str_id(self_: Pin<&mut #bridge_id>, key: &str) -> *mut #bridge_value;
                    });
                }
                let doc = key_doc(map_index_mut_doc(container));
                let key_param = key_param(key);
                let found = call(MapShim::IndexMut, MapShim::IndexMutStr, quote! {});
                match form {
                    // SAFETY: the shim answers null or `addressof` the mapped
                    // value in a node of the map `self` pins - not a copy, not
                    // `key`. A node stays put until its entry is erased or the
                    // map is cleared, assigned, swapped or destroyed; `self`
                    // is the only reference to the map for 'a, so Rust reaches
                    // none of those, nor any other reference into the map,
                    // while the result lives. Keys are const in the node and
                    // the comparator, hasher and key equality read only keys,
                    // so writing the value cannot disturb the ordering or the
                    // buckets. The value is bool, a
                    // built-in integer (the `c_*` newtypes are
                    // repr(transparent) plain data) or a float: any bits Rust
                    // writes are a valid C++ value. A const mapped type is a
                    // pointer to const, which cxx refuses for `*mut`. C++
                    // touching the map behind a live reference is the
                    // caller's to exclude under autocxx's references policy.
                    MutableValue::Plain => parse_quote! {
                        #[doc = #doc]
                        #[doc(alias = "get_mut")]
                        pub fn index_mut<'a>(self: ::core::pin::Pin<&'a mut Self>, key: #key_param) -> ::core::option::Option<&'a mut #value> {
                            let found = #found;
                            unsafe { found.as_mut() }
                        }
                    },
                    // SAFETY: the address and the exclusive borrow as for a
                    // plain value. Pinning: the value lives in a node, which
                    // never moves, and C++ destroys it in place when the
                    // entry is erased or the map destroyed, so it is not moved
                    // or reused before its destructor runs. A POD is Unpin, so
                    // the Pin adds nothing and Rust may overwrite the whole
                    // value without C++'s assignment operator - the exposure
                    // every by-value POD already has, which generate_pod!
                    // bounds by asserting IsRelocatable and
                    // is_trivially_destructible.
                    MutableValue::Pinned => parse_quote! {
                        #[doc = #doc]
                        #[doc(alias = "get_mut")]
                        pub fn index_mut<'a>(self: ::core::pin::Pin<&'a mut Self>, key: #key_param) -> ::core::option::Option<::core::pin::Pin<&'a mut #value>> {
                            let found = #found;
                            unsafe { found.as_mut().map(|v| ::core::pin::Pin::new_unchecked(v)) }
                        }
                    },
                }
            }
            Err(refusal) => {
                let doc = stub_doc(&refusal);
                parse_quote! {
                    #[doc = #doc]
                    const fn index_mut(_uhoh: autocxx::BindingGenerationFailure) {}
                }
            }
        };
        let insertion: [ImplItem; 2] = match lookup.insertion(self.unsafe_policy) {
            Ok((key, value, form)) => {
                let (key, value): (&Type, &Type) = (key, value);
                let try_insert_id = make_ident(MapShim::TryInsert.cpp_name(name, self.config));
                let insert_or_assign_id =
                    make_ident(MapShim::InsertOrAssign.cpp_name(name, self.config));
                let bridge_key = unqualify_type(key.clone(), self.bridge_type_names);
                let bridge_value = unqualify_type(value.clone(), self.bridge_type_names);
                // A `std::string` value is any `autocxx::StringParam`, as a
                // `std::string` key is.
                let string_value = form == InsertedValue::ByReference;
                let moved = form == InsertedValue::Moved;
                // A moved value crosses as the pointer `into_raw` released:
                // a `UniquePtr` in the bridge needs cxx's `unique_ptr` support
                // for the class, which one bridge in a binary at most can
                // define, its C++ symbols being named after the class.
                let (value_param, bridge_value_param): (Type, Type) = match form {
                    InsertedValue::ByValue => (value.clone(), bridge_value),
                    InsertedValue::ByReference => (
                        parse_quote! { impl autocxx::StringParam },
                        parse_quote! { &#bridge_value },
                    ),
                    InsertedValue::Moved => (
                        parse_quote! { ::cxx::UniquePtr<#value> },
                        parse_quote! { *mut #bridge_value },
                    ),
                };
                let shim_unsafety = moved.then(|| quote! { unsafe });
                for id in [&try_insert_id, &insert_or_assign_id] {
                    result.extern_c_mod_items.push(parse_quote! {
                        #shim_unsafety fn #id(self_: Pin<&mut #bridge_id>, key: &#bridge_key, value: #bridge_value_param) -> bool;
                    });
                }
                if string_key {
                    for shim in [MapShim::TryInsertStr, MapShim::InsertOrAssignStr] {
                        let id = make_ident(shim.cpp_name(name, self.config));
                        result.extern_c_mod_items.push(parse_quote! {
                            #shim_unsafety fn #id(self_: Pin<&mut #bridge_id>, key: &str, value: #bridge_value_param) -> bool;
                        });
                    }
                }
                if string_value {
                    for shim in [MapShim::TryInsertStrValue, MapShim::InsertOrAssignStrValue] {
                        let id = make_ident(shim.cpp_name(name, self.config));
                        result.extern_c_mod_items.push(parse_quote! {
                            fn #id(self_: Pin<&mut #bridge_id>, key: &#bridge_key, value: &str) -> bool;
                        });
                    }
                    if string_key {
                        for shim in [
                            MapShim::TryInsertStrStrValue,
                            MapShim::InsertOrAssignStrStrValue,
                        ] {
                            let id = make_ident(shim.cpp_name(name, self.config));
                            result.extern_c_mod_items.push(parse_quote! {
                                fn #id(self_: Pin<&mut #bridge_id>, key: &str, value: &str) -> bool;
                            });
                        }
                    }
                }
                let (try_insert_doc, insert_or_assign_doc) = match form {
                    InsertedValue::Moved => {
                        (map_try_insert_moved_doc(), map_insert_or_assign_moved_doc())
                    }
                    _ => (map_try_insert_doc(), map_insert_or_assign_doc()),
                };
                let (try_insert_doc, insert_or_assign_doc) =
                    (key_doc(try_insert_doc), key_doc(insert_or_assign_doc));
                let (try_insert_doc, insert_or_assign_doc) = if string_value {
                    (
                        format!("{try_insert_doc}\n\n{}", map_string_value_doc()),
                        format!("{insert_or_assign_doc}\n\n{}", map_string_value_doc()),
                    )
                } else {
                    (try_insert_doc, insert_or_assign_doc)
                };
                let (try_insert_doc, insert_or_assign_doc) = if moved && self.config.exclude_impls {
                    (
                        format!("{try_insert_doc}\n\n{}", map_moved_without_impls_doc()),
                        format!(
                            "{insert_or_assign_doc}\n\n{}",
                            map_moved_without_impls_doc()
                        ),
                    )
                } else {
                    (try_insert_doc, insert_or_assign_doc)
                };
                let key_param = key_param(key);
                // A C++ string value goes to the shim a C++ value always went
                // to; a Rust string value to its `_str_value` twin, which
                // constructs the mapped value from the bytes.
                let insertion_call = |shim: MapShim,
                                      str_shim: MapShim,
                                      str_value_shim: MapShim,
                                      str_str_value_shim: MapShim|
                 -> TokenStream {
                    // Released in the argument list: converting the key, which
                    // may panic, comes first and leaves the value owned.
                    let value_arg = if moved {
                        let released = released_value();
                        quote! { , #released }
                    } else {
                        quote! { , value }
                    };
                    let cxx_value = call(shim, str_shim, value_arg);
                    if !string_value {
                        return cxx_value;
                    }
                    let str_value = call(str_value_shim, str_str_value_shim, quote! { , value });
                    quote! {
                        match autocxx::StringParam::string_form(&value) {
                            autocxx::StringForm::Cxx(value) => #cxx_value,
                            autocxx::StringForm::Str(value) => #str_value,
                        }
                    }
                };
                let moved_call = |call: TokenStream| -> TokenStream {
                    if moved {
                        moved_value_call(&call)
                    } else {
                        call
                    }
                };
                let try_insert_call = moved_call(insertion_call(
                    MapShim::TryInsert,
                    MapShim::TryInsertStr,
                    MapShim::TryInsertStrValue,
                    MapShim::TryInsertStrStrValue,
                ));
                let insert_or_assign_call = moved_call(insertion_call(
                    MapShim::InsertOrAssign,
                    MapShim::InsertOrAssignStr,
                    MapShim::InsertOrAssignStrValue,
                    MapShim::InsertOrAssignStrStrValue,
                ));
                let null_check = |method: &str| {
                    moved.then(|| {
                        moved_value_null_check(
                            method,
                            lookup.value_cpp().unwrap_or_default(),
                            "the map",
                        )
                    })
                };
                let try_insert_null_check = null_check("try_insert");
                let insert_or_assign_null_check = null_check("insert_or_assign");
                let unique_ptr_bound =
                    (moved && self.config.exclude_impls).then(|| unique_ptr_bound(value));
                [
                    parse_quote! {
                        #[doc = #try_insert_doc]
                        pub fn try_insert(self: ::core::pin::Pin<&mut Self>, key: #key_param, value: #value_param) -> ::core::primitive::bool #unique_ptr_bound {
                            #try_insert_null_check
                            #try_insert_call
                        }
                    },
                    parse_quote! {
                        #[doc = #insert_or_assign_doc]
                        pub fn insert_or_assign(self: ::core::pin::Pin<&mut Self>, key: #key_param, value: #value_param) -> ::core::primitive::bool #unique_ptr_bound {
                            #insert_or_assign_null_check
                            #insert_or_assign_call
                        }
                    },
                ]
            }
            Err(refusal) => {
                let doc = stub_doc(&refusal);
                [
                    parse_quote! {
                        #[doc = #doc]
                        const fn try_insert(_uhoh: autocxx::BindingGenerationFailure) {}
                    },
                    parse_quote! {
                        #[doc = #doc]
                        const fn insert_or_assign(_uhoh: autocxx::BindingGenerationFailure) {}
                    },
                ]
            }
        };
        let erase: ImplItem = match lookup.erase(self.unsafe_policy) {
            Ok(key) => {
                let key: &Type = key;
                let erase_id = make_ident(MapShim::Erase.cpp_name(name, self.config));
                let bridge_key = unqualify_type(key.clone(), self.bridge_type_names);
                result.extern_c_mod_items.push(parse_quote! {
                    fn #erase_id(self_: Pin<&mut #bridge_id>, key: &#bridge_key) -> bool;
                });
                if string_key {
                    let str_id = make_ident(MapShim::EraseStr.cpp_name(name, self.config));
                    result.extern_c_mod_items.push(parse_quote! {
                        fn #str_id(self_: Pin<&mut #bridge_id>, key: &str) -> bool;
                    });
                }
                let erase_doc = key_doc(map_erase_doc());
                let key_param = key_param(key);
                let erased = call(MapShim::Erase, MapShim::EraseStr, quote! {});
                parse_quote! {
                    #[doc = #erase_doc]
                    pub fn erase(self: ::core::pin::Pin<&mut Self>, key: #key_param) -> ::core::primitive::bool {
                        #erased
                    }
                }
            }
            Err(refusal) => {
                let doc = stub_doc(&refusal);
                parse_quote! {
                    #[doc = #doc]
                    const fn erase(_uhoh: autocxx::BindingGenerationFailure) {}
                }
            }
        };
        let iter: ImplItem = match iter {
            Ok((key, value)) => {
                let (key, value): (&Type, &Type) = (key, value);
                let cursor_id = make_ident(map_cursor_name(name, self.config));
                let iter_id = make_ident(MapShim::Iter.cpp_name(name, self.config));
                let next_id = make_ident(MapShim::Next.cpp_name(name, self.config));
                let (copied_key, copied_value) = lookup.copied();
                let bridge_out = |ty: &Type, copied: Option<&CopiedEnum>| -> Type {
                    if let Some(copied) = copied {
                        let repr = Ident::new(copied.repr.rust_name(), Span::call_site());
                        parse_quote! { #repr }
                    } else {
                        let ty = unqualify_type(ty.clone(), self.bridge_type_names);
                        parse_quote! { *const #ty }
                    }
                };
                let bridge_key = bridge_out(key, copied_key);
                let bridge_value = bridge_out(value, copied_value);
                result.extern_c_mod_items.push(parse_quote! {
                    type #cursor_id;
                });
                result.extern_c_mod_items.push(parse_quote! {
                    fn #iter_id(self_: &#bridge_id) -> UniquePtr<#cursor_id>;
                });
                result.extern_c_mod_items.push(parse_quote! {
                    fn #next_id(
                        cursor: Pin<&mut #cursor_id>,
                        key: &mut #bridge_key,
                        value: &mut #bridge_value,
                    ) -> bool;
                });
                let iter_type = make_ident(map_iterator_name(name));
                let iter_type_doc = map_iter_type_doc(container);
                let mut item_type: Type = parse_quote! { (&'a #key, &'a #value) };
                // SAFETY: `next` answered true, so it wrote the addresses of
                // the key and the mapped value in one node of the map this
                // iterator borrows for 'a: `std::addressof` of the node's
                // `first` and `second`, not copies and nothing inside the
                // cursor. Both are non-null, aligned and point at live objects
                // of exactly these types. A node and its contents stay put
                // until that entry is erased or the map is cleared, assigned,
                // swapped or destroyed; Rust reaches none of those except
                // through `Pin<&mut>` or by dropping the owner, which the
                // `&'a` in `map` shuts out for 'a, so the references are valid
                // for 'a whether or not this iterator still lives. They are
                // shared: the key is bool, a built-in integer or std::string,
                // and the mapped type passed the checks `get`'s result passes.
                // C++ mutating or destroying the map behind a live borrow is
                // already the caller's to exclude under autocxx's references
                // policy. An enum key or mapped value is never referenced: `next`
                // writes it as an integer, which `checked_enum` matches.
                result.output_mod_items.push(parse_quote! {
                    #[doc = #iter_type_doc]
                    pub struct #iter_type<'a> {
                        cursor: ::cxx::UniquePtr<cxxbridge::#cursor_id>,
                        remaining: ::core::primitive::usize,
                        map: ::core::marker::PhantomData<&'a #holder>,
                    }
                });
                let next: ImplItem = if copied_key.is_none() && copied_value.is_none() {
                    parse_quote! {
                        fn next(&mut self) -> ::core::option::Option<Self::Item> {
                            let mut key: *const #key = ::core::ptr::null();
                            let mut value: *const #value = ::core::ptr::null();
                            if !cxxbridge::#next_id(self.cursor.pin_mut(), &mut key, &mut value) {
                                return ::core::option::Option::None;
                            }
                            self.remaining = self.remaining.saturating_sub(1);
                            unsafe { ::core::option::Option::Some((&*key, &*value)) }
                        }
                    }
                } else {
                    // An enum is written as its integer, then matched against
                    // the Rust enum's variants; any other side as for
                    // `(&K, &V)` above.
                    let side = |name: &str, ty: &Type, copied: Option<&CopiedEnum>| {
                        let raw = Ident::new(name, Span::call_site());
                        match copied {
                            Some(copied) => {
                                let repr = Ident::new(copied.repr.rust_name(), Span::call_site());
                                let checked = checked_enum(ty, copied, &raw);
                                (
                                    quote! { let mut #raw: ::core::primitive::#repr = 0; },
                                    quote! { #ty },
                                    quote! { #checked },
                                )
                            }
                            None => (
                                quote! { let mut #raw: *const #ty = ::core::ptr::null(); },
                                quote! { &'a #ty },
                                quote! { unsafe { &*#raw } },
                            ),
                        }
                    };
                    let (key_decl, key_item, key_out) = side("key", key, copied_key);
                    let (value_decl, value_item, value_out) = side("value", value, copied_value);
                    item_type = parse_quote! { (#key_item, #value_item) };
                    parse_quote! {
                        fn next(&mut self) -> ::core::option::Option<Self::Item> {
                            #key_decl
                            #value_decl
                            if !cxxbridge::#next_id(self.cursor.pin_mut(), &mut key, &mut value) {
                                return ::core::option::Option::None;
                            }
                            self.remaining = self.remaining.saturating_sub(1);
                            ::core::option::Option::Some((#key_out, #value_out))
                        }
                    }
                };
                result.output_mod_items.push(parse_quote! {
                    impl<'a> ::core::iter::Iterator for #iter_type<'a> {
                        type Item = #item_type;
                        #next

                        fn size_hint(&self) -> (::core::primitive::usize, ::core::option::Option<::core::primitive::usize>) {
                            (self.remaining, ::core::option::Option::Some(self.remaining))
                        }
                    }
                });
                // Fused: `next` never advances past the end.
                result
                    .output_mod_items
                    .extend(iterator_trait_impls(&iter_type, true));
                // Shared only: nothing iterates the map mutably.
                result
                    .output_mod_items
                    .push(into_iterator_impl(&holder, &item_type, &iter_type));
                let checked = [copied_key, copied_value]
                    .into_iter()
                    .flatten()
                    .any(|copied| copied.construction.is_checked());
                let doc = match (copied_key, copied_value) {
                    (None, None) => map_iter_doc(container),
                    (Some(_), None) => map_iter_copied_doc(container, "key", checked),
                    (None, Some(_)) => map_iter_copied_doc(container, "mapped value", checked),
                    (Some(_), Some(_)) => {
                        map_iter_copied_doc(container, "key and mapped value", checked)
                    }
                };
                parse_quote! {
                    #[doc = #doc]
                    pub fn iter(&self) -> #iter_type<'_> {
                        #iter_type {
                            cursor: cxxbridge::#iter_id(self),
                            remaining: self.len(),
                            map: ::core::marker::PhantomData,
                        }
                    }
                }
            }
            Err(refusal) => {
                let doc = stub_doc(&refusal);
                parse_quote! {
                    #[doc = #doc]
                    const fn iter(_uhoh: autocxx::BindingGenerationFailure) {}
                }
            }
        };
        let policy = self.unsafe_policy;
        let holder_doc = map_holder_doc(
            container,
            &MapSurface {
                new: construction.new_fn().is_ok(),
                lookup: lookup.operations(policy).0.is_ok()
                    || matches!(lookup.get_copied(policy), Some(Ok(_))),
                iter: lookup.operations(policy).1.is_ok(),
                index_mut: lookup.index_mut(policy).is_ok(),
                insertion: lookup.insertion(policy).is_ok(),
                erase: lookup.erase(policy).is_ok(),
            },
        );
        let len_doc = map_len_doc(container);
        let is_empty_doc = map_is_empty_doc(container);
        result.output_mod_items.push(parse_quote! {
            #[doc = #holder_doc]
            impl #holder {
                #new

                #[doc = #len_doc]
                pub fn len(&self) -> ::core::primitive::usize {
                    cxxbridge::#len_id(self)
                }

                #[doc = #is_empty_doc]
                pub fn is_empty(&self) -> ::core::primitive::bool {
                    cxxbridge::#is_empty_id(self)
                }

                #get

                #get_copied

                #get_str

                #index_mut

                #(#insertion)*

                #erase

                #iter
            }
        });
    }

    #[allow(clippy::too_many_arguments)] // currently the least unclear way
    fn generate_type<F>(
        &self,
        name: &QualifiedName,
        id: &crate::minisyn::Ident,
        type_kind: TypeKind,
        movable: bool,
        destroyable: bool,
        item_creator: F,
        doc_attrs: &[Attribute],
        associated_methods: &HashMap<QualifiedName, SuperclassTraitContents>,
        num_generics: usize,
    ) -> RsCodegenResult
    where
        F: FnOnce() -> Option<Item>,
    {
        let mut output_mod_items = Vec::new();
        // As the match on `type_kind` below decides.
        let storage = match type_kind {
            TypeKind::Abstract if !self.is_declared_as_bindgen_alias(name) => {
                SuperclassStorage::ZeroSized
            }
            TypeKind::Pod | TypeKind::NonPod | TypeKind::Opaque | TypeKind::Abstract => {
                SuperclassStorage::InUnsafeCell
            }
        };
        Self::add_superclass_stuff_to_type(
            name,
            &mut output_mod_items,
            associated_methods.get(name),
            self.unsafe_policy,
            storage,
        );
        // On the definition the output mod's name resolves to, where that is
        // one of ours rather than bindgen's.
        let definition_attrs: Vec<Attribute> = doc_attrs
            .iter()
            .cloned()
            .chain(self.carried.deprecation(name).cloned())
            .chain(self.carried.must_use(name).cloned())
            .collect();
        // The generic parameters bindgen declared, carried verbatim into any
        // wrapper this generates: a parameter can have a bound, which a fresh
        // parameter of our own invention could not reproduce.
        let bindgen_generics = match item_creator() {
            Some(Item::Struct(s)) => s.generics,
            _ => Generics::default(),
        };
        // We have a choice here to either:
        // a) tell cxx to generate an opaque type using 'type A;'
        // b) generate a concrete type definition, e.g. by using bindgen's
        //    or doing our own, and then telling cxx 'type A = bindgen::A';'
        match type_kind {
            TypeKind::Pod | TypeKind::NonPod | TypeKind::Opaque => {
                // Feed cxx "type T = root::bindgen::T"
                // For non-POD types, there might be the option of simply giving
                // cxx a "type T;" as we do for abstract types below. There's
                // two reasons we don't:
                // a) we want to specify size and alignment for the sake of
                //    moveit;
                // b) for nested types such as 'A::B', there is no combination
                //    of cxx-acceptable attributes which will inform cxx that
                //    A is a class rather than a namespace.
                output_mod_items.push(match type_kind {
                    TypeKind::Pod => Self::generate_bindgen_use_stmt(name),
                    _ => non_pod_struct::generate_opaque_type(
                        name,
                        &bindgen_generics,
                        &definition_attrs,
                        self.carried.storage(name),
                    ),
                });
                if num_generics > 0 {
                    // Still generate the type as emitted by bindgen,
                    // but don't attempt to tell cxx about it
                    RsCodegenResult {
                        output_mod_items,
                        ..Default::default()
                    }
                } else {
                    output_mod_items.append(&mut self.generate_extern_type_impl(type_kind, name));
                    RsCodegenResult {
                        bridge_items: create_impl_items(id, movable, destroyable, self.config),
                        extern_c_mod_items: vec![
                            self.generate_cxxbridge_type(name, true, doc_attrs)
                        ],
                        output_mod_items,
                        ..Default::default()
                    }
                }
            }
            TypeKind::Abstract => {
                if num_generics > 0 {
                    RsCodegenResult::default()
                } else if self.is_declared_as_bindgen_alias(name) {
                    // For types nested within a class (e.g. Foo::CallbackType)
                    // which have no alias at namespace scope, a bare "type T;"
                    // makes cxx emit a forward declaration
                    // 'namespace Foo { using CallbackType = ...; }' which
                    // treats the enclosing class as a namespace and fails to
                    // compile. Alias the bindgen definition instead; cxx does
                    // not forward-declare aliases.
                    output_mod_items.push(non_pod_struct::generate_opaque_type(
                        name,
                        &bindgen_generics,
                        &definition_attrs,
                        self.carried.storage(name),
                    ));
                    output_mod_items.append(&mut self.generate_extern_type_impl(type_kind, name));
                    RsCodegenResult {
                        extern_c_mod_items: vec![
                            self.generate_cxxbridge_type(name, true, doc_attrs)
                        ],
                        bridge_items: create_impl_items(id, movable, destroyable, self.config),
                        output_mod_items,
                        ..Default::default()
                    }
                } else {
                    // Feed cxx "type T;"
                    // We MUST do this because otherwise cxx assumes this can be
                    // instantiated using UniquePtr etc.
                    let rust_id = name.get_final_ident();
                    output_mod_items.push(generate_cxx_use_stmt_for_id(
                        name,
                        id,
                        (*id != rust_id).then_some(&rust_id.0),
                    ));
                    RsCodegenResult {
                        extern_c_mod_items: vec![self.generate_cxxbridge_type(
                            name,
                            false,
                            &definition_attrs,
                        )],
                        bridge_items: create_impl_items(id, movable, destroyable, self.config),
                        output_mod_items,
                        ..Default::default()
                    }
                }
            }
        }
    }

    fn add_superclass_stuff_to_type(
        name: &QualifiedName,
        output_mod_items: &mut Vec<Item>,
        contents: Option<&SuperclassTraitContents>,
        unsafe_policy: &UnsafePolicy,
        storage: SuperclassStorage,
    ) {
        if let Some(contents) = contents {
            let has_supers_trait =
                Self::add_superclass_traits(name, output_mod_items, contents, false);
            if contents.superclass_implements_traits {
                Self::implement_superclass_traits_for_superclass(
                    name,
                    output_mod_items,
                    contents,
                    has_supers_trait,
                    unsafe_policy,
                    None,
                );
            }
            // A separate pair, because every item takes `&self`: a `sync` and
            // a plain subclass of one superclass cannot share a trait.
            if contents.has_sync_subclass {
                let has_supers_trait =
                    Self::add_superclass_traits(name, output_mod_items, contents, true);
                if contents.superclass_implements_traits {
                    Self::implement_superclass_traits_for_superclass(
                        name,
                        output_mod_items,
                        contents,
                        has_supers_trait,
                        unsafe_policy,
                        Some(storage),
                    );
                }
            }
        }
    }

    /// Adds the `_methods` and `_supers` traits of a superclass, or their
    /// `sync` counterparts, and says whether there is a `_supers` trait.
    fn add_superclass_traits(
        name: &QualifiedName,
        output_mod_items: &mut Vec<Item>,
        contents: &SuperclassTraitContents,
        sync: bool,
    ) -> bool {
        let supers_name = SubclassName::supers_trait_name(name, sync).get_final_ident();
        let (supers, mains): (Vec<_>, Vec<_>) = contents
            .methods_with_super_names()
            .map(|(method, super_id)| {
                let id = &method.name;
                let (params, param_names, ret_type) =
                    Self::superclass_trait_method_signature(method, sync);
                let unsafe_token = method.requires_unsafe.wrapper_token();
                if method.has_super_helper {
                    let a: Option<TraitItem> = Some(parse_quote!(
                        #unsafe_token fn #super_id(#params) #ret_type;
                    ));
                    // Spell out which trait's item this is. The `_methods`
                    // trait inherits from the `_supers` one, so if the
                    // superclass happens to have a method of its own by
                    // this name, both would be in scope on `self` here.
                    let b: TraitItem = parse_quote!(
                        #unsafe_token fn #id(#params) #ret_type {
                            #supers_name::#super_id(self, #param_names)
                        }
                    );
                    (a, b)
                } else {
                    // No superclass implementation this subclass could
                    // call, so no default body: every Rust subclass has
                    // to provide one.
                    (
                        None,
                        parse_quote!(
                            #unsafe_token fn #id(#params) #ret_type;
                        ),
                    )
                }
            })
            .unzip();
        let supers: Vec<_> = supers.into_iter().flatten().collect();
        let methods_name = SubclassName::methods_trait_name(name, sync).get_final_ident();
        let mut docs = Self::inherited_left_out_docs(name, &contents.inherited_left_out);
        docs.extend(Self::not_overridable_docs(name, &contents.not_overridable));
        if supers.is_empty() {
            output_mod_items.push(parse_quote! {
                #(#docs)*
                #[allow(non_snake_case)]
                pub trait #methods_name {
                    #(#mains)*
                }
            });
        } else {
            output_mod_items.push(parse_quote! {
                #[allow(non_snake_case)]
                pub trait #supers_name {
                    #(#supers)*
                }
            });
            output_mod_items.push(parse_quote! {
                #(#docs)*
                #[allow(non_snake_case)]
                pub trait #methods_name : #supers_name {
                    #(#mains)*
                }
            });
        }
        !supers.is_empty()
    }

    /// The documentation of a superclass's `_methods` trait naming the
    /// inherited virtual methods it has no items for, each with the directive
    /// which would give it one. None where there are none.
    fn inherited_left_out_docs(superclass: &QualifiedName, methods: &[String]) -> Vec<Attribute> {
        if methods.is_empty() {
            return Vec::new();
        }
        let superclass = superclass.to_cpp_name();
        std::iter::once(format!(
            " Virtual methods `{superclass}` inherits with an implementation, which a Rust subclass overrides only once the `include_cpp!` block names each in a directive:"
        ))
        .chain(std::iter::once(String::new()))
        .chain(methods.iter().map(|method| {
            format!(" * `{method}`: `override_inherited!(\"{superclass}\", \"{method}\")`")
        }))
        .map(|line| parse_quote! { #[doc = #line] })
        .collect()
    }

    /// The documentation of a superclass's `_methods` trait naming the
    /// virtual methods it has no items for because no Rust subclass may
    /// override them, each with why. None where there are none.
    fn not_overridable_docs(
        superclass: &QualifiedName,
        methods: &[(String, String)],
    ) -> Vec<Attribute> {
        if methods.is_empty() {
            return Vec::new();
        }
        let superclass = superclass.to_cpp_name();
        std::iter::once(format!(
            " Virtual methods of `{superclass}` which a Rust subclass cannot override, so which stay C++'s:"
        ))
        .chain(std::iter::once(String::new()))
        .chain(
            methods
                .iter()
                .map(|(method, why)| format!(" * `{method}`: {why}")),
        )
        .map(|line| parse_quote! { #[doc = #line] })
        .collect()
    }

    /// The signature a `_methods`/`_supers` trait item gets for one superclass
    /// method - the C++ receiver swapped for a plain `self`, because
    /// implementers are Rust types - plus the names by which to pass the rest
    /// of the parameters on to whoever really does the work.
    ///
    /// Parameters and return value alike are the ones the bridge carries,
    /// undoing any conversion which only makes sense in the Rust-calls-C++
    /// direction: a trait a Rust subclass implements is called the other way
    /// about, so the override receives what C++ passes and produces what C++
    /// will receive.
    fn superclass_trait_method_signature(
        method: &SuperclassMethod,
        sync: bool,
    ) -> (
        Punctuated<crate::minisyn::FnArg, Comma>,
        Punctuated<Expr, Comma>,
        crate::minisyn::ReturnType,
    ) {
        let param_names = Self::args_from_sig(&minisynize_punctuated(method.params.clone()))
            .collect::<Punctuated<Expr, Comma>>();
        let mut params = method.params.clone();
        for (param, conversion) in params
            .iter_mut()
            .zip(method.param_conversions.iter())
            .skip(1)
        {
            if let (syn::FnArg::Typed(pt), Some((ty, _))) =
                (&mut param.0, conversion.inverse_rust_conversion())
            {
                *pt.ty = ty;
            }
        }
        let ret_type = match Self::superclass_trait_return_conversion(method) {
            Some((ty, _)) => parse_quote! { -> #ty },
            None => method.ret_type.clone(),
        };
        *(params
            .iter_mut()
            .next()
            .expect("Superclass method had no receiver")) = match method.receiver_mutability {
            // A `sync` subclass is shared, so everything takes `&self`.
            ReceiverMutability::Mutable if !sync => parse_quote!(&mut self),
            ReceiverMutability::Const | ReceiverMutability::Mutable => parse_quote!(&self),
        };
        (params, param_names, ret_type)
    }

    /// How the return value of one `_methods`/`_supers` trait item differs from
    /// the one the bridge carries, or `None` when it doesn't.
    ///
    /// Under `ReferencesWrappedAllFunctionsSafe` a virtual method returning a
    /// C++ reference reaches the bridge as a raw pointer, and the trait says
    /// `CppRef`/`CppMutRef` instead, just as it does for such a method's
    /// parameters. The second element is the method which gets the pointer
    /// back out of the wrapper, for whoever has to hand one to the bridge.
    fn superclass_trait_return_conversion(method: &SuperclassMethod) -> Option<(Type, Ident)> {
        method
            .ret_conversion
            .as_ref()
            .and_then(TypeConversionPolicy::inverse_rust_return_conversion)
    }

    /// Adapts a call to one of autocxx's own Rust-calls-C++ bindings for a
    /// superclass method so that it yields what the matching
    /// `_methods`/`_supers` trait item promises.
    ///
    /// The two differ only under `ReferencesWrappedAllFunctionsSafe`, and only
    /// for a method returning a C++ reference: such a binding hands back a
    /// `CppLtRef`/`CppMutLtRef` whose lifetime parameter it invented - the
    /// lifetime appears nowhere among the binding's own arguments, so its
    /// caller already picks it freely - whereas the trait says the
    /// lifetime-free `CppRef`/`CppMutRef` that a Rust subclass's override
    /// returns. `lifetime_cast` is the documented way across, and is safe for
    /// the reason those wrappers exist at all: a `CppRef` is never
    /// dereferenced in Rust, so how long the referent must live is C++'s
    /// business, exactly as it is for the C++ method being wrapped.
    fn binding_call_as_trait_return(method: &SuperclassMethod, call: Expr) -> Expr {
        match Self::superclass_trait_return_conversion(method) {
            Some(_) => parse_quote!( #call.lifetime_cast() ),
            None => call,
        }
    }

    /// Implements a superclass's own `_methods` (and `_supers`) trait, or
    /// their `sync` counterparts, for the superclass itself, so that code
    /// generic over the trait accepts the C++ type as readily as any of its
    /// Rust subclasses.
    /// See <https://github.com/google/autocxx/issues/609>.
    ///
    /// Each method simply calls the superclass's own binding for it, so only
    /// call this once every one of them is known to have such a binding -
    /// `SuperclassTraitContents::superclass_implements_traits` is that
    /// question. `storage` is `Some` for the `sync` traits.
    fn implement_superclass_traits_for_superclass(
        name: &QualifiedName,
        output_mod_items: &mut Vec<Item>,
        contents: &SuperclassTraitContents,
        has_supers_trait: bool,
        unsafe_policy: &UnsafePolicy,
        storage: Option<SuperclassStorage>,
    ) {
        let ty = name.get_final_ident();
        let sync = storage.is_some();
        let (supers, mains): (Vec<_>, Vec<_>) = contents
            .methods_with_super_names()
            .map(|(method, super_id)| {
                let id = &method.name;
                let (params, param_names, ret_type) =
                    Self::superclass_trait_method_signature(method, sync);
                let unsafe_token = method.requires_unsafe.wrapper_token();
                let receiver =
                    Self::superclass_receiver(unsafe_policy, method.receiver_mutability, storage);
                let call: Expr = parse_quote!( #ty::#id(#receiver, #param_names) );
                // A method returning a non-POD value by value hands the
                // superclass's caller an `impl New`, whereas the trait
                // promises a `UniquePtr`. That can't also be a returned
                // reference, so the two adaptations never both apply.
                let body: Expr = if method.superclass_binding.returns_new {
                    parse_quote!({
                        use autocxx::moveit::Emplace;
                        cxx::UniquePtr::emplace(#call)
                    })
                } else {
                    Self::binding_call_as_trait_return(method, call)
                };
                if method.has_super_helper {
                    let item: ImplItem = parse_quote!(
                        #unsafe_token fn #super_id(#params) #ret_type { #body }
                    );
                    (Some(item), None)
                } else {
                    // There's no `_super` item for a pure virtual method, so
                    // this has to implement the `_methods` item itself; for
                    // the others the trait's own default body forwards to
                    // `_supers` for us. The other reason for a method to have
                    // no `_super` item - being `private` - can't reach here,
                    // because such a method has no binding of the superclass's
                    // own for this impl to call, and our caller only runs when
                    // every method has one.
                    let item: ImplItem = parse_quote!(
                        #unsafe_token fn #id(#params) #ret_type { #body }
                    );
                    (None, Some(item))
                }
            })
            .unzip();
        let supers: Vec<_> = supers.into_iter().flatten().collect();
        let mains: Vec<_> = mains.into_iter().flatten().collect();
        if has_supers_trait {
            let supers_name = SubclassName::supers_trait_name(name, sync).get_final_ident();
            output_mod_items.push(parse_quote! {
                #[allow(non_snake_case)]
                impl #supers_name for #ty {
                    #(#supers)*
                }
            });
        }
        let methods_name = SubclassName::methods_trait_name(name, sync).get_final_ident();
        output_mod_items.push(parse_quote! {
            #[allow(non_snake_case)]
            impl #methods_name for #ty {
                #(#mains)*
            }
        });
    }

    /// The receiver with which an impl from
    /// `implement_superclass_traits_for_superclass` calls the superclass's own
    /// binding for a method. `storage` is `Some` for the `sync` traits.
    fn superclass_receiver(
        unsafe_policy: &UnsafePolicy,
        receiver_mutability: ReceiverMutability,
        storage: Option<SuperclassStorage>,
    ) -> Expr {
        let wraps_references = matches!(
            unsafe_policy,
            UnsafePolicy::ReferencesWrappedAllFunctionsSafe
        );
        match (receiver_mutability, storage) {
            // Under the policy which wraps references, the superclass's own
            // binding takes its receiver as a `CppRef` like any other C++
            // reference, so the trait's `&self` has to become one. `from_ptr`
            // is safe: a `CppRef` is never dereferenced in Rust.
            (ReceiverMutability::Const, _) if wraps_references => {
                parse_quote!(autocxx::CppRef::from_ptr(self))
            }
            (ReceiverMutability::Mutable, Some(storage)) if wraps_references => {
                let ptr = Self::sync_superclass_mut_ptr(storage);
                parse_quote!(autocxx::CppMutRef::from_ptr(#ptr))
            }
            (ReceiverMutability::Mutable, None) if wraps_references => {
                parse_quote!(autocxx::CppMutRef::from_ptr(self))
            }
            (ReceiverMutability::Const, _) => parse_quote!(self),
            // The `sync` trait's mutable methods take `&self`.
            //
            // SAFETY: the pinned reference lasts for the call alone and is
            // only turned back into the pointer C++ gets. Other references to
            // the object may exist meanwhile, on other threads or re-entrantly
            // on this one. The pointer may be written through while they do:
            // see `sync_superclass_mut_ptr`. The type is `!Unpin`, so rustc
            // gives the reference no `noalias`, and Stacked and Tree Borrows
            // do not retag it as unique. What the method does to the object
            // concurrently is the thread safety declaring a subclass `sync`
            // asserts.
            (ReceiverMutability::Mutable, Some(storage)) => {
                let ptr = Self::sync_superclass_mut_ptr(storage);
                parse_quote!(unsafe { ::core::pin::Pin::new_unchecked(&mut *#ptr) })
            }
            // The trait's mutable methods take `&mut self` - that's what a
            // Rust subclass wants - whereas the superclass's own binding takes
            // the `Pin<&mut Self>` every C++ object is held behind.
            //
            // SAFETY: the emitted `Pin::new_unchecked` asserts that this
            // object will not be moved. It won't: the C++ type is `!Unpin` and
            // has private fields, safe Rust can neither construct one nor
            // obtain a `&mut` to one (autocxx hands out only `Pin<&mut T>`,
            // and `Pin::get_mut` wants `Unpin`), so the `&mut self` we were
            // passed can only have come from unsafe code which already took on
            // exactly this obligation - `Pin::into_inner_unchecked` and
            // `Pin::get_unchecked_mut` both demand it of their callers.
            (ReceiverMutability::Mutable, None) => {
                parse_quote!(unsafe { ::core::pin::Pin::new_unchecked(self) })
            }
        }
    }

    /// A `*mut Self` to the superclass object behind a `sync` trait method's
    /// `&self`, which may be written through while other references to the
    /// object exist. Where the object has bytes, never a cast of the shared
    /// reference itself: that gives no right to write them.
    fn sync_superclass_mut_ptr(storage: SuperclassStorage) -> Expr {
        match storage {
            // `UnsafeCell::get` is what grants writes through a shared
            // reference, and the cell spans the whole object.
            SuperclassStorage::InUnsafeCell => {
                parse_quote!(self._hidden_contents.get().cast::<Self>())
            }
            // A reference to a zero-sized type covers no bytes, so it neither
            // needs nor withholds a right to write; the assertion keeps that
            // premise checked.
            SuperclassStorage::ZeroSized => parse_quote!({
                const { assert!(::core::mem::size_of::<Self>() == 0) };
                ::core::ptr::NonNull::from(self).as_ptr()
            }),
        }
    }

    /// `stored_in_rust` for an instantiation `extern_cpp_type!` takes, which
    /// promises a Rust type laid out as the C++ one is, where a by-value
    /// return is constructed into Rust storage. A C++ type is never
    /// zero-sized, and cxx's opaque type, which a type another block names
    /// is, always is.
    fn generate_extern_cpp_type(
        &self,
        name: &QualifiedName,
        rust_path: &TypePath,
        stored_in_rust: bool,
    ) -> RsCodegenResult {
        let name_final = name.get_final_ident();
        let mut output_mod_items: Vec<Item> =
            vec![parse_quote! { pub use #rust_path as #name_final; }];
        if stored_in_rust {
            let message = format!(
                "extern_cpp_type! promises that {} is laid out as the C++ type is, and it is zero-sized: an instantiation another include_cpp! block names is an opaque type, which extern_cpp_opaque_type! imports",
                quote! { #rust_path }.to_string().replace(' ', "")
            );
            output_mod_items.push(parse_quote! {
                const _: () = assert!(::core::mem::size_of::<#rust_path>() != 0, #message);
            });
        }
        RsCodegenResult {
            extern_c_mod_items: vec![self.generate_cxxbridge_type(name, true, &Vec::new())],
            output_mod_items,
            ..Default::default()
        }
    }

    /// Generates something in the output mod that will carry a docstring
    /// explaining why a given type or function couldn't have bindings
    /// generated.
    fn generate_error_entry(
        &self,
        name: &ApiName,
        err: &ConvertErrorFromCpp,
        ctx: ErrorContext,
    ) -> RsCodegenResult {
        let ctx = ctx.into_type();
        if !ctx.is_declarable() {
            // No name Rust would let us hang the docstring on - see
            // `ErrorContextType::is_declarable`.
            return RsCodegenResult::default();
        }
        let err = stub_doc(err);
        let cpp_name = stub_cpp_name_doc(name, &ctx).into_iter();
        let is_module = |id: &crate::minisyn::Ident| {
            self.modules
                .contains(&QualifiedName::new(name.name.get_namespace(), id.clone()))
        };
        let (impl_entry, output_mod_items) = match ctx {
            // A struct would take the module's name.
            ErrorContextType::Item(id) if is_module(&id) => (
                None,
                vec![parse_quote! {
                    #[doc = #err]
                    #(#[doc = #cpp_name])*
                    pub const fn #id(_uhoh: autocxx::BindingGenerationFailure) {}
                }],
            ),
            ErrorContextType::Item(id) | ErrorContextType::SanitizedItem { display: id, .. } => (
                None,
                vec![parse_quote! {
                    #[doc = #err]
                    #(#[doc = #cpp_name])*
                    pub struct #id;
                }],
            ),
            ErrorContextType::Method { self_ty, method } => (
                Some(Box::new(ImplBlockDetails {
                    item: parse_quote! {
                        // Holds the name of the method it stands in for,
                        // which may be a constructor's `new`.
                        #[allow(clippy::new_ret_no_self)]
                        #[doc = #err]
                        const fn #method(_uhoh: autocxx::BindingGenerationFailure) {}
                    },
                    ty: parse_quote! { #self_ty },
                })),
                vec![],
            ),
        };
        RsCodegenResult {
            impl_entry,
            output_mod_items,
            ..Default::default()
        }
    }

    /// A `pub use` for each re-export whose item is still generated and, for
    /// a type, put something in the output.
    fn generate_using_reexports(
        &self,
        reexported: &HashSet<QualifiedName>,
        results: &[(QualifiedName, RsCodegenResult)],
    ) -> Vec<(QualifiedName, RsCodegenResult)> {
        let emitted: HashSet<&QualifiedName> = results
            .iter()
            .filter(|(_, result)| !result.output_mod_items.is_empty())
            .map(|(name, _)| name)
            .collect();
        let (constants, reexports): (Vec<&UsingReExport>, Vec<&UsingReExport>) = self
            .using_reexports
            .iter()
            .partition(|reexport| reexport.class.is_some());
        let constants = constants.into_iter().filter_map(|constant| {
            let class = constant.class.as_ref()?;
            let enumerator = constant.enumerator.as_ref()?;
            emitted
                .contains(class)
                .then(|| self.generate_class_enumerator(class, constant, enumerator))
        });
        reexports
            .into_iter()
            .filter(|reexport| {
                reexported.contains(&reexport.target)
                    && ((reexport.kind != NameKind::Type && reexport.enumerator.is_none())
                        || emitted.contains(&reexport.target))
            })
            .map(|reexport| {
                let segs: Vec<_> = find_output_mod_root(&reexport.namespace)
                    .chain(reexport.target.segment_iter().map(make_ident))
                    .collect();
                let name = make_ident(&reexport.name);
                let namespace = reexport.namespace.to_cpp_path();
                let item = match &reexport.enumerator {
                    Some(enumerator) => {
                        let doc = format!(
                            "The enumerator `{enumerator}` of `{}`, which a `using` in `{namespace}` \
                             makes visible.",
                            reexport.target
                        );
                        let enumerator = make_ident(enumerator);
                        Item::Const(parse_quote! {
                            #[doc = #doc]
                            pub const #name: #(#segs)::* = #(#segs)::*::#enumerator;
                        })
                    }
                    None => {
                        let doc = reexport.member.as_ref().map_or_else(
                            || {
                                format!(
                                    "Re-exports `{}`, which a `using` in `{namespace}` makes \
                                     visible.",
                                    reexport.target
                                )
                            },
                            |member| {
                                format!(
                                    "Re-exports `{}`, which a `using` brings in as `{member}`.",
                                    reexport.target
                                )
                            },
                        );
                        Item::Use(parse_quote! {
                            #[doc = #doc]
                            pub use #(#segs)::* as #name;
                        })
                    }
                };
                (
                    QualifiedName::new(&reexport.namespace, name),
                    RsCodegenResult {
                        output_mod_items: vec![item],
                        ..Default::default()
                    },
                )
            })
            .chain(constants)
            .collect()
    }

    /// The associated constant of `class` for the enumerator a declaration
    /// written in it brings in, typed by its enumeration as bindgen generated
    /// it, which code outside the class may be unable to name, as in C++.
    fn generate_class_enumerator(
        &self,
        class: &QualifiedName,
        constant: &UsingReExport,
        enumerator: &str,
    ) -> (QualifiedName, RsCodegenResult) {
        let ty: Vec<_> = find_output_mod_root(&constant.namespace)
            .chain(constant.target.get_bindgen_path_idents())
            .collect();
        let name = make_ident(&constant.name);
        let cpp_enumerator =
            unescaped_keyword(enumerator).unwrap_or_else(|| enumerator.to_string());
        let doc = format!(
            "The enumerator `{}`, of `{}`, which a `using` written in the class \
             makes its member.",
            self.original_name_map
                .cpp_name(class)
                .member(&cpp_enumerator)
                .written(),
            self.original_name_map.cpp_name(&constant.target).written(),
        );
        let enumerator = make_ident(enumerator);
        let class_ident = class.get_final_ident();
        (
            QualifiedName::new(&constant.namespace, name.clone()),
            RsCodegenResult {
                impl_entry: Some(Box::new(ImplBlockDetails {
                    item: parse_quote! {
                        #[doc = #doc]
                        pub const #name: #(#ty)::* = #(#ty)::*::#enumerator;
                    },
                    ty: parse_quote! { #class_ident },
                })),
                ..Default::default()
            },
        )
    }

    fn generate_bindgen_use_stmt(name: &QualifiedName) -> Item {
        let segs = find_output_mod_root(name.get_namespace()).chain(name.get_bindgen_path_idents());
        Item::Use(parse_quote! {
            #[allow(unused_imports)]
            pub use #(#segs)::*;
        })
    }

    /// Declare a typedef which finally names a concrete template
    /// instantiation as an alias for the type autocxx made for that
    /// instantiation.
    ///
    /// The alternative - re-exporting the typedef as bindgen wrote it - names
    /// bindgen's rendering of the class template with its arguments filled in,
    /// `root::A<u32>`, which is a Rust type cxx has never heard of: it can be
    /// neither constructed nor passed anywhere. See google/autocxx#723.
    fn generate_concrete_typedef(name: &QualifiedName, target: &QualifiedName) -> Item {
        let id = name.get_final_ident();
        let segs = find_output_mod_root(name.get_namespace())
            .chain(target.get_namespace().iter().map(make_ident))
            .chain(std::iter::once(target.get_final_ident()));
        Item::Type(parse_quote! {
            pub type #id = #(#segs)::*;
        })
    }

    /// Re-export a C++ variable, spelling out the assumption Rust makes about
    /// anything it can take a reference to.
    fn generate_static_use_stmt(name: &QualifiedName) -> Item {
        let segs = find_output_mod_root(name.get_namespace()).chain(name.get_bindgen_path_idents());
        Item::Use(parse_quote! {
            #[doc = "A variable defined in C++."]
            #[doc = ""]
            #[doc = "Reading it is `unsafe`. Rust further requires that the object does not change while Rust holds a reference to it, which autocxx cannot enforce: C++ mutating it behind Rust's back - through a `mutable` member of an otherwise `const` object, say - is undefined behaviour and is not supported."]
            #[allow(unused_imports)]
            pub use #(#segs)::*;
        })
    }

    /// Whether this type is nested within a C++ class (as opposed to a
    /// namespace), e.g. a class-scoped typedef or nested class. Such types
    /// have an original C++ name with extra path segments relative to their
    /// enclosing namespace.
    /// Whether an abstract type is declared to cxx as an alias of its bindgen
    /// type rather than as a `type T;` of cxx's own: a type nested in a class
    /// which has no alias at namespace scope to give cxx instead.
    fn is_declared_as_bindgen_alias(&self, name: &QualifiedName) -> bool {
        self.is_nested_in_class(name) && self.original_name_map.unshadowing_alias(name).is_none()
    }

    fn is_nested_in_class(&self, name: &QualifiedName) -> bool {
        self.original_name_map.get(name).is_some_and(|cpp_name| {
            cpp_name
                .to_qualified_name()
                .ns_segment_iter()
                .next()
                .is_some()
        })
    }

    /// Hold the generated Rust type to the size and alignment autocxx
    /// measured for the C++ one.
    ///
    /// The C++ half of this asks the C++ compiler the same question. Both are
    /// needed: this is the half a mistake in the layout arithmetic lands in -
    /// a Rust type shorter than the object C++ builds in it - and it is the
    /// only one which can see the type Rust actually ended up with.
    fn generate_layout_assertion(
        name: &QualifiedName,
        cpp_name: &str,
        assertion: &LayoutAssertion,
    ) -> Item {
        let id = name.get_final_ident();
        let size = assertion.size;
        let align = assertion.align;
        // Calls rather than an `assert!` written out here: the message says
        // what the Rust type came to as well as what it should have, and only
        // a function can put a number into a `const` panic. By path, so that
        // nothing in scope where these bindings are `include!`d - a
        // `macro_rules! assert` of the user's, say - can take the check's
        // place and leave it silently absent.
        Item::Verbatim(quote! {
            const _: () = {
                autocxx::layout::assert_size(#cpp_name, ::std::mem::size_of::<#id>(), #size);
                autocxx::layout::assert_align(#cpp_name, ::std::mem::align_of::<#id>(), #align);
            };
        })
    }

    /// Hold each field of a by-value type's generated struct to the offset
    /// clang measured for the member it holds.
    ///
    /// Written into the bindgen mod beside the struct rather than beside the
    /// size and alignment assertion, because `offset_of!` names the field and
    /// a field C++ declared `private` is private to that mod. A type whose
    /// struct is not there is left alone: nothing in Rust holds its fields.
    fn add_field_offset_assertions(
        bindgen_mod: &mut ItemMod,
        cpp_names: &CppNameMap,
        layout_assertions: &HashMap<QualifiedName, LayoutAssertion>,
    ) {
        for (name, assertion) in layout_assertions {
            if !assertion.assert_rust
                || (assertion.fields.is_empty()
                    && assertion.bases.is_empty()
                    && assertion.bitfields.is_empty())
            {
                continue;
            }
            let id = name.get_final_ident();
            let Some(items) = bindgen_namespace_items(bindgen_mod, name) else {
                continue;
            };
            let Some(fields) = items.iter().find_map(|item| match item {
                Item::Struct(s) if s.ident == id.0 => Some(&s.fields),
                _ => None,
            }) else {
                continue;
            };
            let field_names: HashSet<String> = fields
                .iter()
                .filter_map(|field| field.ident.as_ref().map(ToString::to_string))
                .collect();
            let cpp_name = cpp_names.cpp_name(name).written();
            let base_checks = assertion
                .bases
                .iter()
                .filter(|base| field_names.contains(&base.rust_name))
                .map(|base| {
                    let rust_field = make_ident(&base.rust_name);
                    let base_name = cpp_names.cpp_name(&base.base).written();
                    let offset = base.offset;
                    quote! {
                        autocxx::layout::assert_base_offset(
                            #cpp_name,
                            #base_name,
                            ::core::mem::offset_of!(#id, #rust_field),
                            #offset,
                        );
                    }
                });
            let bitfield_checks = assertion
                .bitfields
                .iter()
                .filter(|bitfield| field_names.contains(&bitfield.unit_field))
                .filter_map(|bitfield| {
                    let clang = bitfield.clang_bit_offset?;
                    let unit = make_ident(&bitfield.unit_field);
                    let member = &bitfield.cpp_name;
                    let into_unit = bitfield.offset_into_unit;
                    Some(quote! {
                        autocxx::layout::assert_bit_offset(
                            #cpp_name,
                            #member,
                            ::core::mem::offset_of!(#id, #unit) * 8 + #into_unit,
                            #clang,
                        );
                    })
                });
            let checks: Vec<_> = assertion
                .fields
                .iter()
                .filter(|field| field_names.contains(&field.rust_name))
                .map(|field| {
                    let rust_field = make_ident(&field.rust_name);
                    let member = &field.cpp_name;
                    let offset = field.offset;
                    quote! {
                        autocxx::layout::assert_offset(
                            #cpp_name,
                            #member,
                            ::core::mem::offset_of!(#id, #rust_field),
                            #offset,
                        );
                    }
                })
                .chain(base_checks)
                .chain(bitfield_checks)
                .collect();
            if !checks.is_empty() {
                items.push(Item::Verbatim(quote! {
                    const _: () = {
                        #(#checks)*
                    };
                }));
            }
        }
    }

    fn generate_extern_type_impl(&self, type_kind: TypeKind, tyname: &QualifiedName) -> Vec<Item> {
        let tynamestring = self.original_name_map.cxx_decl(tyname).type_id;
        let ty_ident = tyname.get_final_ident();
        let kind_item = match type_kind {
            TypeKind::Pod => "Trivial",
            _ => "Opaque",
        };
        let kind_item = make_ident(kind_item);
        vec![Item::Impl(parse_quote! {
            unsafe impl cxx::ExternType for #ty_ident {
                type Id = cxx::type_id!(#tynamestring);
                type Kind = cxx::kind::#kind_item;
            }
        })]
    }

    fn generate_cxxbridge_type(
        &self,
        name: &QualifiedName,
        references_bindgen: bool,
        doc_attrs: &[Attribute],
    ) -> ForeignItem {
        self.generate_cxxbridge_type_as(name, references_bindgen, doc_attrs, None)
    }

    /// [`Self::generate_cxxbridge_type`], telling cxx the C++ name is
    /// `cxx_name_override` where there is one.
    fn generate_cxxbridge_type_as(
        &self,
        name: &QualifiedName,
        references_bindgen: bool,
        doc_attrs: &[Attribute],
        cxx_name_override: Option<String>,
    ) -> ForeignItem {
        let ns = name.get_namespace();
        let rust_id = name.get_final_ident();
        let id = self.bridge_type_names.get(name);
        let decl = self.original_name_map.cxx_decl(name);
        let mut cxx_name = decl.cxx_name;
        if cxx_name.is_none() && id != rust_id {
            // We had to rename the type to keep the bridge mod's flat
            // namespace unambiguous, so tell cxx what it's really called.
            cxx_name = Some(rust_id.to_string());
        }
        if cxx_name_override.is_some() {
            cxx_name = cxx_name_override;
        }

        let mut for_extern_c_ts = if decl.namespace.is_empty() {
            TokenStream::new()
        } else {
            let ns_string = decl.namespace;
            quote! {
                #[namespace = #ns_string]
            }
        };

        if let Some(n) = cxx_name {
            for_extern_c_ts.extend(quote! {
                #[cxx_name = #n]
            });
        }

        for_extern_c_ts.extend(quote! {
            #(#doc_attrs)*
        });

        if references_bindgen {
            for_extern_c_ts.extend(quote! {
                type #id = super::
            });
            for_extern_c_ts.extend(ns.iter().map(make_ident).map(|id| {
                quote! {
                    #id::
                }
            }));
            for_extern_c_ts.extend(quote! {
                #rust_id;
            });
        } else {
            for_extern_c_ts.extend(quote! {
                type #id;
            });
        }
        ForeignItem::Verbatim(for_extern_c_ts)
    }
}

/// Whether autocxx writes a subclass's `CppPeerConstructor` implementation.
#[derive(Clone, Copy)]
enum PeerConstructorImpl {
    /// autocxx writes it.
    Generated,
    /// The author writes it, for a reason `CppPeerConstructor`'s own
    /// documentation covers: the superclass has several constructors, or one
    /// which takes arguments, or the unsafety policy makes the peer's
    /// constructor an unsafe call.
    LeftToAuthor,
    /// The author writes it, and the generated code says why, because nothing
    /// else would: the peer's constructor is designated by `throws!`, so it
    /// hands back a `Result` and no `make_peer` body could be written by
    /// calling it.
    LeftToAuthorBecauseFallible,
}

/// Whether autocxx writes each subclass's `CppPeerConstructor` implementation.
///
/// autocxx writes one only for a subclass whose superclass offers a single
/// constructor taking no arguments, because that is the only case in which
/// there is no choice to make about which constructor to call and what to pass
/// it. The peer constructor being fallible takes even that case away: a
/// designated constructor hands back a `Result` where the trait promises a
/// `UniquePtr`, so the generated body would not compile - and, being generated
/// anyway, would also collide with the one the author wrote to do the job
/// properly, leaving them no way to have such a subclass at all.
///
/// Designating the *superclass's* constructor marks a different function; a
/// designation which reaches the peer's constructor names the peer.
fn decide_peer_constructors(
    apis: &ApiVec<FnPhase>,
    unsafe_policy: &UnsafePolicy,
) -> HashMap<QualifiedName, PeerConstructorImpl> {
    // Per subclass: whether every constructor synthesized for it takes no
    // arguments, and whether any of them is designated as throwing.
    let mut constructors: HashMap<QualifiedName, (bool, bool)> = HashMap::new();
    for (subclass, is_trivial, may_throw) in apis.iter().filter_map(|api| match api {
        Api::Function { fun, analysis, .. } => match &fun.provenance {
            Provenance::SynthesizedSubclassConstructor(details) => Some((
                details.subclass.0.name.clone(),
                details.is_trivial,
                analysis.may_throw,
            )),
            _ => None,
        },
        _ => None,
    }) {
        let entry = constructors.entry(subclass).or_insert((true, false));
        entry.0 &= is_trivial;
        entry.1 |= may_throw;
    }
    constructors
        .into_iter()
        .map(|(subclass, (all_trivial, any_fallible))| {
            let decision = if !all_trivial {
                PeerConstructorImpl::LeftToAuthor
            } else if any_fallible {
                PeerConstructorImpl::LeftToAuthorBecauseFallible
            } else if matches!(unsafe_policy, UnsafePolicy::AllFunctionsUnsafe) {
                // `CppPeerConstructor::make_peer` is a safe method, so it can
                // only call the generated constructor under a policy which
                // makes that constructor safe. Both of the policies which do
                // are named for it.
                //
                // What this withholds under `AllFunctionsUnsafe` is the
                // automatic impl, not the ability to have subclasses: the user
                // writes `make_peer` themselves with the unsafe call inside it,
                // which is what `test_subclass_no_safety` exercises and what the
                // book's "Callbacks into Rust" chapter shows.
                // The alternative the old note wondered about, a parallel
                // unsafe trait, does not stop at one trait: `CppSubclass`
                // requires `CppPeerConstructor`, and `CppSubclassSelfOwned`,
                // `CppSubclassDefault` and `CppSubclassSelfOwnedDefault` each
                // build on `CppSubclass`, so an unsafe peer constructor drags an
                // unsafe twin of the ownership constructors behind it. Other
                // shapes are available - making those ownership constructors
                // unsafe for everybody, say - but each of them charges the whole
                // subclass API for something the user can write once, in one
                // impl, when they need it.
                //
                // Decision: no unsafe trait; the manual impl is the supported
                // route.
                PeerConstructorImpl::LeftToAuthor
            } else {
                PeerConstructorImpl::Generated
            };
            (subclass, decision)
        })
        .collect()
}

/// The types Rust can only hold behind a pointer, which is what
/// [`lifetime::add_explicit_lifetime_if_necessary`] wants to know for the
/// cxx#1024 case.
///
/// A `concrete!` template instantiation belongs here as much as a non-POD
/// struct does - codegen gives it [`TypeKind::Abstract`] - even though no shape
/// was found in which its membership changes what gets built. It can only flip
/// the cxx#1024 answer, and that answer only ever decides whether a lifetime is
/// written out or elided: a function may return a reference only if it takes
/// exactly one (see `MultipleInputReferences` and `NoInputReference` in
/// `analysis::fun`), or none and has the lifetime written out anyway, so
/// elision always reaches the same conclusion.
/// `test_concrete_template_reference_return` and
/// `test_concrete_template_reference_parameter` are the two shapes, one for
/// each direction the answer flips.
fn find_non_pod_types(apis: &ApiVec<FnPhase>) -> HashSet<QualifiedName> {
    apis.iter()
        .filter_map(|api| match api {
            Api::Struct {
                name,
                analysis:
                    PodAndDepAnalysis {
                        pod:
                            PodAnalysis {
                                kind: TypeKind::NonPod,
                                ..
                            },
                        ..
                    },
                ..
            }
            | Api::ConcreteType { name, .. } => Some(name.name.clone()),
            _ => None,
        })
        .collect()
}

/// The constructor-bearing types autocxx declares to cxx as a plain opaque
/// `type T;`.
///
/// Read for one thing only: the Rust side of such a type is cxx's opaque
/// stand-in, which is zero-sized, so no Rust storage of that type can hold the
/// C++ object and nothing may build one there. See
/// `generate_constructor_impl`.
///
/// Two kinds of type are in it, and autocxx knows the size of neither:
///
/// * a concrete template instantiation, because bindgen reports the template
///   and never the specialization;
/// * a subclass's C++ peer class, because autocxx writes that class itself
///   *after* bindgen has run, so nothing ever measures it. Its superclass is
///   opaque to autocxx too.
///
/// The rest of the opaque `type T;` population - an abstract class, a forward
/// declaration, an opaque typedef - reaches no constructor, so leaving them
/// out changes nothing here: `mark_types_abstract` deletes an abstract class's
/// constructors along with its `CopyNew` and `MoveNew`, and the other two are
/// types whose members autocxx never learns. What an abstract class can still
/// reach is the by-value *return* path; see `build_correctly_sized_type_set`.
fn find_types_with_no_rust_storage(apis: &ApiVec<FnPhase>) -> HashSet<QualifiedName> {
    apis.iter()
        .filter_map(|api| match api {
            Api::ConcreteType { name, .. } => Some(name.name.clone()),
            Api::Subclass { name, .. } => Some(name.cpp()),
            _ => None,
        })
        .collect()
}

/// Each typedef which finally names a concrete template instantiation, and
/// the instantiation it names.
///
/// Follows chains, because C++ allows them: `typedef A<uint32_t> B; typedef B
/// C;` - and it is the last hop which knows whether a concrete type is what
/// this alias is for. See google/autocxx#723.
fn find_concrete_typedefs(apis: &ApiVec<FnPhase>) -> HashMap<QualifiedName, QualifiedName> {
    let concrete_types: HashSet<QualifiedName> = apis
        .iter()
        .filter_map(|api| match api {
            Api::ConcreteType { name, .. } => Some(name.name.clone()),
            _ => None,
        })
        .collect();
    if concrete_types.is_empty() {
        return HashMap::new();
    }
    let targets = typedef_targets(apis);
    apis.iter()
        .filter_map(|api| match api {
            Api::Typedef { name, .. } => {
                let target = resolve_typedefs(&targets, &name.name);
                concrete_types
                    .contains(&target)
                    .then(|| (name.name.clone(), target))
            }
            _ => None,
        })
        .collect()
}

impl HasNs for (QualifiedName, RsCodegenResult) {
    fn get_namespace(&self) -> &Namespace {
        self.0.get_namespace()
    }
}

impl<T: AnalysisPhase> HasNs for Api<T> {
    fn get_namespace(&self) -> &Namespace {
        self.name().get_namespace()
    }
}

/// What the generated docs say about a `std::shared_ptr<const T>` holder, on
/// the impl block carrying its three methods.
///
/// The point of saying it in the generated code is that the type's name gives
/// no clue: a caller who expected `cxx::SharedPtr` needs to know both that this
/// is a real `std::shared_ptr` and why it isn't spelt as one. See
/// google/autocxx#799.
fn shared_ptr_holder_doc() -> String {
    "This type is a C++ `std::shared_ptr<const T>`, held opaquely.\n\n\
     `cxx::SharedPtr<T>` cannot stand for it. cxx spells that specialization \
     `std::shared_ptr<T>`, dropping the `const`, because Rust has no `const T` \
     to put in the `T`; the C++ which cxx then generates does not compile \
     against the real signature. autocxx therefore declares this instantiation \
     to cxx as an opaque extern type whose C++ definition is exactly \
     `std::shared_ptr<const T>`, and gives it the methods below.\n\n\
     Ownership works as it does in C++, which is to say it is the C++ object's \
     and not this wrapper's: dropping the `UniquePtr` holding one of these \
     destroys a `shared_ptr`, releasing a reference to whatever ownership \
     group it belonged to, and `clone` copy-constructs one into the same \
     group. A `shared_ptr` need not belong to a group at all - an empty one \
     does not, and neither does one built with the aliasing constructor - and \
     for those there is no count to move. What this type does not have is \
     cxx's `SharedPtr` API - `null`, `Deref`, and the rest - because it is not \
     one.\n\n\
     The `const` is C++'s, and describes the access path this type gives you \
     rather than the payload. C++ may hold a `std::shared_ptr<T>` to the same \
     object and write through it, so treat what `get` returns as you would any \
     other pointer into C++.\n\n\
     Nothing here makes the holder `Send` or `Sync`: the reference count is \
     atomic, which says nothing about whether the payload may be touched from \
     another thread."
        .to_string()
}

/// What the generated docs say about each of the holder's three methods.
fn shared_ptr_method_doc(shim: SharedPtrShim, wrapped: bool) -> String {
    // The two `Get` arms describe the same C++ call and differ only in what
    // Rust receives, so they say the same things about it.
    let get_caveats = "It may be null, and this does not check. Holding the \
         holder does not by itself establish that the pointer refers to a live \
         object either: `std::shared_ptr` has an aliasing constructor, and one \
         built with it stores a pointer whose lifetime is not tied to the \
         ownership group it shares.";
    match shim {
        SharedPtrShim::Get if wrapped => format!(
            "The stored pointer, as a `CppRef` - `std::shared_ptr::get`.\n\n\
             {get_caveats}\n\n\
             # Safety\n\n\
             Under this policy a `CppRef` is what a C++ `const T&` parameter \
             takes, and the generated C++ dereferences it without any further \
             `unsafe` on your part - so producing one is where the promise has \
             to be made. The caller must establish what the C++ header would \
             otherwise have promised: that the stored pointer is non-null, \
             aligned, and refers to a live object for as long as the `CppRef` \
             is used.\n\n\
             The payload's C++ type is `const`, so no method here yields \
             anything mutable - though `CppRef::const_cast` will hand you a \
             `CppMutRef` if you ask, exactly as C++'s `const_cast` would."
        ),
        SharedPtrShim::Get => format!(
            "The stored pointer - `std::shared_ptr::get`.\n\n\
             {get_caveats} Both are why dereferencing it is `unsafe`.\n\n\
             The payload's C++ type is `const`, so this is a `*const` and no \
             method here yields a `*mut` - though Rust will let you cast one, \
             exactly as C++'s `const_cast` would."
        ),
        SharedPtrShim::Clone => "A copy of this `shared_ptr`, sharing whatever it owns.\n\n\
             This is C++ copy-construction, not a copy of the payload: the two \
             join the same ownership group and the group's count rises by one. \
             A `shared_ptr` which owns nothing - an empty one, or one built \
             with the aliasing constructor - has no group and no count, and \
             copying it produces another of the same."
            .to_string(),
        SharedPtrShim::UseCount => {
            "`std::shared_ptr::use_count` - the number of `shared_ptr`s sharing \
             ownership with this one, itself included.\n\n\
             Zero where this one owns nothing, which does not mean `get` is \
             null: the aliasing constructor produces exactly that pair. As in \
             C++, the answer is for diagnostics - in the presence of other \
             threads it may already be stale."
                .to_string()
        }
    }
}

/// What the generated docs say about a `std::unique_ptr<const T>` holder, on
/// the impl block carrying its two methods. See google/autocxx#799.
/// What the generated docs say about the holder standing for a `const`
/// reference to a C++ variable.
fn const_ref_holder_doc() -> String {
    "This type stands for a `const` reference to a C++ variable, held \
     opaquely.\n\n\
     A C++ variable whose type is one Rust may hold by value is re-exported \
     as itself. This one is not: its type reaches Rust as an opaque wrapper \
     rather than as the layout C++ gave it, so there is nothing for Rust to \
     hold. autocxx generates a getter instead, and what it hands back is \
     this - a `std::reference_wrapper<const T>` declared to cxx as an opaque \
     extern type, with the method below.\n\n\
     Nothing is copied. The holder is a pointer's worth of C++ vocabulary \
     type referring to the variable itself, so reading through it sees \
     whatever C++ has most recently written there, and the variable's type \
     need not be copy-constructible.\n\n\
     The `const` is C++'s, and describes the access path this type gives you \
     rather than the variable; C++ may write to it. Nothing here makes the \
     holder `Send` or `Sync`."
        .to_string()
}

/// What the generated docs say about that holder's one method.
fn const_ref_method_doc(shim: ConstRefShim, wrapped: bool) -> String {
    let lifetime = "It is never null - a `std::reference_wrapper` always \
         refers to something - but that is not the same as alive. A variable \
         of static storage duration is alive from its initialization until \
         static destruction runs, and C++ can call into Rust from either side \
         of that window. Nothing here checks, and a holder which came from \
         somewhere other than a variable's getter need not refer to a variable \
         at all.";
    match shim {
        ConstRefShim::Get if wrapped => format!(
            "The variable this refers to, as a `CppRef` - \
             `std::reference_wrapper::get`.\n\n\
             {lifetime}\n\n\
             # Safety\n\n\
             Under this policy a `CppRef` is what a C++ `const T&` parameter \
             takes, and the generated C++ dereferences it without any further \
             `unsafe` on your part - so producing one is where the promise has \
             to be made. The caller must establish that the referent is alive \
             for as long as the `CppRef` is used.\n\n\
             The referent's C++ type is `const`, so this yields nothing \
             mutable - though `CppRef::const_cast` will hand you a \
             `CppMutRef` if you ask, exactly as C++'s `const_cast` would."
        ),
        ConstRefShim::Get => format!(
            "The address of the variable this refers to - \
             `std::reference_wrapper::get`.\n\n\
             {lifetime} That is why dereferencing it is `unsafe`.\n\n\
             The referent's C++ type is `const`, so this is a `*const` - \
             though Rust will let you cast one, exactly as C++'s \
             `const_cast` would."
        ),
    }
}

/// What the generated docs say about the holder of an instantiation of a user's
/// own smart pointer template.
fn custom_ptr_holder_doc() -> String {
    "This type is an instantiation of a C++ class template a `smart_pointer!` \
     directive declared to be a smart pointer, held opaquely.\n\n\
     autocxx knows nothing about such a template beyond that declaration, so \
     the instantiation is declared to cxx as an opaque extern type whose C++ \
     definition is exactly that specialization. C++ can hand one to Rust and \
     take it back, and destroys it when Rust drops it; the method below is what \
     the directive adds, and is the whole of what Rust can do with one \
     besides.\n\n\
     The method below is the whole of what the directive adds: there is no way \
     to make one of these from Rust and no way to copy one, so a \
     reference-counted pointer can be moved from Rust but not shared from it. \
     Nothing here makes the holder `Send` or `Sync`."
        .to_string()
}

/// What the generated docs say about that holder's one method.
fn custom_ptr_method_doc(shim: CustomPtrShim, wrapped: bool) -> String {
    let claim = "What this points at is whatever the template's own `get` \
         hands back, and the `smart_pointer!` directive is the only thing which \
         says there is such a member: autocxx cannot inspect a specialization, \
         so the C++ compiler is the arbiter of the claim.";
    let lifetime = "A smart pointer may hold nothing, in which case this is \
         null. What it does hold is kept alive by C++ on terms autocxx does not \
         know - a reference count this holder owns a share of, or something \
         else entirely - and dropping the holder may be what ends that.";
    match shim {
        CustomPtrShim::Get if wrapped => format!(
            "What this smart pointer points at, as a `CppRef` - the \
             template's `get`.\n\n\
             {claim}\n\n\
             {lifetime}\n\n\
             # Safety\n\n\
             Under this policy a `CppRef` is what a C++ `const T&` parameter \
             takes, and the generated C++ dereferences it without any further \
             `unsafe` on your part - so producing one is where the promise has \
             to be made. The caller must establish that this smart pointer is \
             not empty and that what it points at outlives the `CppRef`.\n\n\
             A mutable payload reaches Rust as a shared `CppRef` all the same, \
             which is the surface every other holder's `get` has. \
             `CppRef::const_cast` will hand you a `CppMutRef` if you ask, \
             exactly as C++'s `const_cast` would."
        ),
        CustomPtrShim::Get => format!(
            "What this smart pointer points at - the template's `get`.\n\n\
             {claim}\n\n\
             {lifetime} That is why dereferencing this pointer is `unsafe`: \
             nothing here promises it is non-null, and nothing here ties what \
             it points at to the life of the holder."
        ),
    }
}

fn unique_ptr_holder_doc() -> String {
    "This type is a C++ `std::unique_ptr<const T>`, held opaquely.\n\n\
     `cxx::UniquePtr<T>` cannot stand for it. cxx spells that specialization \
     `std::unique_ptr<T>`, dropping the `const`, because Rust has no `const T` \
     to put in the `T`; the C++ which cxx then generates does not compile \
     against the real signature. autocxx therefore declares this instantiation \
     to cxx as an opaque extern type whose C++ definition is exactly \
     `std::unique_ptr<const T>`, and gives it the methods below.\n\n\
     Ownership is the C++ object's, as it is in C++: dropping the \
     `cxx::UniquePtr` holding one of these runs `~unique_ptr`, which destroys \
     the payload. Note the two levels - the outer `cxx::UniquePtr` is how any \
     opaque C++ object reaches Rust, and the inner one is the C++ type this \
     is.\n\n\
     The surface is read-only: `release`, `reset` and `swap` would need a \
     `Pin<&mut>` receiver and a way to build one of these from Rust, and \
     neither is needed to bind a header which passes these around. Nor is \
     there any way to move the payload out.\n\n\
     The `const` is C++'s, and describes the access path this type gives you \
     rather than the payload; C++ may hold a mutable pointer to the same \
     object. Nothing here makes the holder `Send` or `Sync`."
        .to_string()
}

/// What the generated docs say about each of the `std::unique_ptr<const T>`
/// holder's two methods.
fn unique_ptr_method_doc(shim: UniquePtrShim, wrapped: bool) -> String {
    let get_caveats = "It may be null - a `std::unique_ptr` need not hold \
         anything, and `payload_is_null` is how to find out; note that the \
         `cxx::UniquePtr` this arrives in has an `is_null` of its own, which \
         answers about that outer pointer instead. Beyond null, the pointer is \
         only as good as the holder: the payload dies with the `unique_ptr`.";
    match shim {
        UniquePtrShim::Get if wrapped => format!(
            "The stored pointer, as a `CppRef` - `std::unique_ptr::get`.\n\n\
             {get_caveats}\n\n\
             # Safety\n\n\
             Under this policy a `CppRef` is what a C++ `const T&` parameter \
             takes, and the generated C++ dereferences it without any further \
             `unsafe` on your part - so producing one is where the promise has \
             to be made. The caller must establish what the C++ header would \
             otherwise have promised: that the stored pointer is non-null - \
             [`Self::payload_is_null`] answers that - aligned, and refers to a \
             live object for as long as the `CppRef` is used.\n\n\
             The payload's C++ type is `const`, so no method here yields \
             anything mutable - though `CppRef::const_cast` will hand you a \
             `CppMutRef` if you ask, exactly as C++'s `const_cast` would."
        ),
        UniquePtrShim::Get => format!(
            "The stored pointer - `std::unique_ptr::get`.\n\n\
             {get_caveats} Both are why dereferencing it is `unsafe`.\n\n\
             The payload's C++ type is `const`, so this is a `*const` and no \
             method here yields a `*mut` - though Rust will let you cast one, \
             exactly as C++'s `const_cast` would."
        ),
        UniquePtrShim::PayloadIsNull => "Whether this `unique_ptr` holds nothing - \
             C++'s `operator bool`, negated.\n\n\
             The question [`Self::get`] does not answer, and the one to settle \
             before dereferencing what it returns."
            .to_string(),
    }
}

/// What the generated docs say about a `std::weak_ptr<const T>` holder, on the
/// impl block carrying its methods. See google/autocxx#799.
fn weak_ptr_holder_doc() -> String {
    "This type is a C++ `std::weak_ptr<const T>`, held opaquely.\n\n\
     `cxx::WeakPtr<T>` cannot stand for it. cxx spells that specialization \
     `std::weak_ptr<T>`, dropping the `const`, because Rust has no `const T` \
     to put in the `T`; the C++ which cxx then generates does not compile \
     against the real signature. autocxx therefore declares this instantiation \
     to cxx as an opaque extern type whose C++ definition is exactly \
     `std::weak_ptr<const T>`, and gives it the methods below.\n\n\
     A `std::weak_ptr` observes an ownership group without joining it, so it \
     gives no access to the payload at all: `lock` is the only way to read \
     one, and it answers with a `std::shared_ptr` which does own a share. That \
     is why the payload is nowhere in this type's own methods - everything you \
     can do with it is on what `lock` returns.\n\n\
     Nothing here makes the holder `Send` or `Sync`."
        .to_string()
}

fn weak_ptr_lock_doc() -> String {
    "A `std::shared_ptr` sharing ownership of the payload, if it is still \
     there - `std::weak_ptr::lock`.\n\n\
     The result is always a holder, never nothing: C++ answers an expired \
     `weak_ptr` with an *empty* `shared_ptr`, and so does this. `get` on it is \
     then null and `use_count` is zero, which is how to tell the two apart. \
     Taking the lock is the only way to read the payload safely - checking \
     [`Self::expired`] first and reading afterwards would be checking \
     something another thread may since have changed."
        .to_string()
}

/// Every namespace with an API in it or in one it encloses, as an item of its
/// own enclosing namespace.
fn namespaces_of(apis: &ApiVec<FnPhase>) -> HashSet<QualifiedName> {
    let mut found = HashSet::new();
    for api in apis.iter() {
        let mut outer = Namespace::new();
        for segment in api.name().get_namespace().iter() {
            found.insert(QualifiedName::new(&outer, make_ident(segment)));
            outer = outer.push(segment.to_string());
        }
    }
    found
}

fn weak_ptr_use_count_doc() -> String {
    "`std::weak_ptr::use_count` - the number of `shared_ptr`s owning the \
     payload this observes. This `weak_ptr` is not one of them, so it does not \
     count itself.\n\n\
     As in C++, the answer is for diagnostics - in the presence of other \
     threads it may already be stale."
        .to_string()
}

fn weak_ptr_expired_doc() -> String {
    "Whether the payload is gone - `std::weak_ptr::expired`, which C++ defines \
     as `use_count() == 0` and this computes the same way.\n\n\
     Also as in C++, a `false` answer may already be stale by the time you \
     read it. [`Self::lock`] is the answer which cannot be, because what it \
     hands back keeps the payload alive."
        .to_string()
}

/// What the generated docs say about a `std::vector<T*>` holder, on the impl
/// block carrying its methods.
///
/// As with the smart-pointer holder, the type's name gives no clue, so this is
/// where a caller who expected `cxx::CxxVector` learns what they have. It is
/// also the only place the ownership contract can be stated once rather than
/// per method. See google/autocxx#330.
fn vector_holder_doc() -> String {
    "This type is a C++ `std::vector<T*>`, held opaquely.\n\n\
     `cxx::CxxVector<T>` cannot stand for it: cxx implements its `VectorElement` \
     for its own types and for opaque `ExternType`s, and a raw pointer is \
     neither. autocxx therefore declares this instantiation to cxx as an opaque \
     extern type whose C++ definition is exactly `std::vector<T*>`, and gives it \
     the methods below.\n\n\
     **The vector owns the pointers, not what they point at.** Dropping the \
     `UniquePtr` holding one of these runs `~vector`, which frees the array of \
     pointers and touches no pointee. So an element is exactly as good as C++ \
     made it: it may be null, it may already dangle, and nothing about holding \
     this vector keeps it alive. Every accessor hands the element back as a raw \
     pointer for that reason, under every unsafe policy, so that reading through \
     one stays `unsafe` and the promise stays yours to make.\n\n\
     What an accessor gives you is the stored pointer's *value*, copied out, \
     and not a reference to the slot it sits in. So `push_back`, `erase` and \
     the reallocation they cause cannot change which address you are holding, \
     the way they would leave a borrow of the element itself dangling. They can \
     still end the life of what it points at, if that happens to live in \
     storage those operations own - an element made to point into the vector's \
     own buffer is invalidated by a reallocation like anything else in there. \
     The pointee's lifetime was never this vector's promise, and it is not this \
     type's either.\n\n\
     Rust may make an empty one with `new`, and has no way to change one; C++ \
     can, and `len` and `get` ask it afresh every time."
        .to_string()
}

/// Which of a bound map's methods are generated rather than stubs, for its
/// doc.
struct MapSurface {
    new: bool,
    /// `get` or `get_copied`.
    lookup: bool,
    iter: bool,
    index_mut: bool,
    insertion: bool,
    erase: bool,
}

fn map_holder_doc(container: MapContainer, surface: &MapSurface) -> String {
    let owned = if surface.new {
        "created empty with `new()` or owned through a smart pointer C++ hands over"
    } else {
        "owned only through a smart pointer C++ hands over"
    };
    let mut reads = vec!["its size"];
    if surface.lookup {
        reads.push("a lookup by key");
    }
    if surface.iter {
        reads.push("iteration");
    }
    let reads = match reads.split_last() {
        Some((last, [])) => last.to_string(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    };
    let mut doc = format!("A C++ `{}`: {reads}.", container.cpp_name());
    if surface.index_mut {
        doc.push_str(" Values (not keys) may be changed in place with `index_mut`.");
    }
    match (surface.insertion, surface.erase) {
        (true, true) => doc.push_str(
            " Entries may be added with `try_insert` and `insert_or_assign` and removed with `erase`.",
        ),
        (true, false) => {
            doc.push_str(" Entries may be added with `try_insert` and `insert_or_assign`.");
        }
        (false, true) => doc.push_str(" Entries may be removed with `erase`."),
        (false, false) => {}
    }
    let _ = write!(doc, " Neither Send nor Sync, and {owned}.");
    doc
}

fn map_new_doc(container: MapContainer) -> String {
    format!(
        "An empty `{}`, made on the C++ heap; if that allocation fails the \
         process aborts.",
        container.cpp_name()
    )
}

/// `member` of the standard container `container`, as documentation names it.
fn container_member(container: &str, member: &str) -> String {
    CppName::from_text(container, ScopeKind::Namespace)
        .member(member)
        .written()
}

fn map_len_doc(container: MapContainer) -> String {
    format!(
        "The number of entries - `{}`.",
        container_member(container.cpp_name(), "size")
    )
}

fn map_is_empty_doc(container: MapContainer) -> String {
    format!(
        "Whether the map has no entries - `{}`.",
        container_member(container.cpp_name(), "empty")
    )
}

fn map_get_doc(container: MapContainer) -> String {
    format!(
        "The value stored under `key`, found by one `{}`, or `None`.\n\n\
         A reference into the map itself, not a copy: it lives as long as the \
         borrow of the map, during which C++ must not mutate or destroy the map.",
        container_member(container.cpp_name(), "find")
    )
}

fn map_get_copied_doc(container: MapContainer, checked: bool) -> String {
    let handover = if checked {
        "C++ hands over the stored value as its underlying integer, and Rust \
         matches it against the enum's enumerators.\n\n\
         # Panics\n\n\
         If C++ stored a value which is not one of the enum's enumerators."
    } else {
        "C++ hands over the stored value as its underlying integer, any value \
         of which the enum holds."
    };
    format!(
        "A copy of the enum value stored under `key`, found by one `{}`, \
         or `None`.\n\n{handover}",
        container_member(container.cpp_name(), "find")
    )
}

fn map_get_str_doc() -> String {
    "`get` with a `&str` key, which `get` also takes directly: kept so code \
     written against it compiles."
        .to_string()
}

/// A call passing `param`, an `autocxx::StringParam`, and `rest`: a C++
/// string to the shim `id` taking `key_type`, a Rust string to its `_str`
/// twin `str_id`.
fn string_param_call(
    param: &TokenStream,
    id: &crate::minisyn::Ident,
    str_id: &crate::minisyn::Ident,
    rest: &TokenStream,
) -> TokenStream {
    quote! {
        match autocxx::StringParam::string_form(&#param) {
            autocxx::StringForm::Cxx(#param) => cxxbridge::#id(self, #param #rest),
            autocxx::StringForm::Str(#param) => cxxbridge::#str_id(self, #param #rest),
        }
    }
}

/// What a method changing a standard container says of `param`, a
/// `std::string` it takes as any `autocxx::StringParam` and which becomes the
/// `built`.
fn container_string_doc(param: &str, built: &str) -> String {
    let cxx = &param[..1];
    format!(
        "`{param}` is an [`autocxx::StringParam`]. A C++ string (`&CxxString`, or \
         `&{cxx}` for `{cxx}` from `cxx::let_cxx_string!`) is copied into the container \
         and left as it was. From a Rust string (`&str`, `&String`) the {built} \
         is built from its bytes, NUL bytes included."
    )
}

/// Panics, naming `method` and `class`, where the `UniquePtr` `value` a
/// method moves a `class` out of `into` its container is null: the shim
/// dereferences the pointer it moves from.
fn moved_value_null_check(method: &str, class: &str, into: &str) -> TokenStream {
    let message = format!(
        "{method} was handed a null UniquePtr<{class}>, so there is no value to move into {into}"
    );
    quote! {
        ::core::assert!(!value.is_null(), "{}", #message);
    }
}

/// `value`, a `UniquePtr`, released to a shim: in its argument list, so that
/// any argument converted before it, which may panic, leaves it owned.
fn released_value() -> TokenStream {
    quote! { ::cxx::UniquePtr::into_raw(value) }
}

/// `call`, which hands a shim the pointer [`released_value`] released.
fn moved_value_call(call: &TokenStream) -> TokenStream {
    // SAFETY: the shim gets the non-null pointer `into_raw` released, owned
    // by nothing else; its first act is to own it in a `std::unique_ptr`,
    // which destroys it moved-from or not.
    quote! { unsafe { #call } }
}

/// The bound a method moving a `value` out of a `UniquePtr` takes where
/// `exclude_impls!` withholds this bridge's `UniquePtr` support for the
/// class. Higher-ranked, it is checked where the method is called rather
/// than where it is defined.
fn unique_ptr_bound(value: &Type) -> TokenStream {
    quote! { where for<'a> #value: ::cxx::memory::UniquePtrTarget }
}

fn container_moved_doc() -> String {
    "`value` is a `UniquePtr` to a class `movable!` names. C++ moves its \
     pointee into the container and destroys the moved-from `value` before \
     this returns. Panics if `value` is null, before anything reaches C++."
        .to_string()
}

/// What every method changing a standard container says of borrows and
/// exceptions.
fn container_mutation_doc(method: &str) -> String {
    format!(
        "Needs the container pinned: `container.as_mut().{method}(..)` on a \
         `Pin<&mut>`, or `container.pin_mut().{method}(..)` through a \
         `UniquePtr`. No reference Rust handed out into the container - an \
         item of `iter` or `get_all`, a pair's member - can be live across the \
         call. C++ references and raw pointers into the container are yours to \
         keep from use after it changes, as for every reference autocxx hands \
         out. The shim is `noexcept`: if allocating or anything else C++ runs \
         throws, the process terminates."
    )
}

fn map_string_key_doc() -> String {
    "`key` is an [`autocxx::StringParam`]. A C++ string (`&CxxString`, or \
     `&k` for `k` from `cxx::let_cxx_string!`) is looked up as it is. A Rust \
     string (`&str`, `&String`) has one C++ `std::string` built from its \
     bytes on every call, NUL bytes included, which allocates when it is \
     longer than the small-string buffer (15 bytes on libstdc++, 22 on \
     libc++); if that allocation fails the process aborts. In a loop, build \
     the key once with `cxx::let_cxx_string!`. Keys stored in C++ which are \
     not UTF-8 are reachable only through a C++ string."
        .to_string()
}

fn map_string_value_doc() -> String {
    "`value` is an [`autocxx::StringParam`]. A C++ string (`&CxxString`, or \
     `&v` for `v` from `cxx::let_cxx_string!`) is copied into the map and left \
     as it was. From a Rust string (`&str`, `&String`) the stored value is \
     constructed, or a present key's value assigned, directly from its bytes, \
     NUL bytes included, with no `std::string` in between; if allocating \
     fails the process aborts."
        .to_string()
}

fn map_index_mut_doc(container: MapContainer) -> String {
    format!(
        "The value stored under `key`, for changing in place, or `None` if \
         absent: nothing is inserted. One `{}`.\n\n\
         Needs the map pinned: `map.pin_mut().index_mut(&k)`. Named like \
         `CxxVector::index_mut` because `Pin::get_mut` takes `get_mut`. While \
         the result lives C++ must not mutate or destroy the map.",
        container_member(container.cpp_name(), "find")
    )
}

fn map_try_insert_doc() -> String {
    "Inserts `value` under `key` if no entry has that key, and answers \
     whether it did. An entry already there keeps its value: unlike Rust's \
     `insert`, nothing is overwritten.\n\n\
     C++ copies `key` and `value` into a new node; if that allocation fails \
     the process aborts. Needs the map pinned: \
     `map.pin_mut().try_insert(&k, v)`."
        .to_string()
}

fn map_insert_or_assign_doc() -> String {
    "Stores `value` under `key`, assigning it over the value of an entry \
     already there, and answers whether a new entry was inserted.\n\n\
     C++ copies `value` into the map, and `key` into a new entry; if an \
     allocation fails the process aborts. Needs the map pinned: \
     `map.pin_mut().insert_or_assign(&k, v)`."
        .to_string()
}

fn map_try_insert_moved_doc() -> String {
    "Moves `value`'s pointee into a new entry under `key` if no entry has \
     that key, and answers whether it did. An entry already there keeps its \
     value: unlike Rust's `insert`, nothing is overwritten, and nothing is \
     moved out of `value`.\n\n\
     Either way C++ destroys `value` before this returns, moved-from or not. \
     Panics if `value` is null. C++ copies `key` into a new entry; if an \
     allocation fails the process aborts. Needs the map pinned: \
     `map.pin_mut().try_insert(&k, v)`."
        .to_string()
}

fn map_insert_or_assign_moved_doc() -> String {
    "Moves `value`'s pointee into the map under `key`, move-assigning it \
     over the value of an entry already there, and answers whether a new \
     entry was inserted.\n\n\
     C++ destroys the moved-from `value` before this returns. Panics if \
     `value` is null. C++ copies `key` into a new entry; if an allocation \
     fails the process aborts. Needs the map pinned: `map.pin_mut().insert_or_assign(&k, v)`."
        .to_string()
}

fn map_moved_without_impls_doc() -> String {
    "`exclude_impls!` leaves this `include_cpp!` without `UniquePtr` support \
     for the value type, so this can be called only once that support comes \
     from elsewhere."
        .to_string()
}

fn map_erase_doc() -> String {
    "Removes the entry under `key`, and answers whether there was one.\n\n\
     Needs the map pinned: `map.pin_mut().erase(&k)`."
        .to_string()
}

/// `ExactSizeIterator` for `iterator` where `exact`, then `FusedIterator`.
fn iterator_trait_impls(iterator: &Ident, exact: bool) -> Vec<Item> {
    let mut impls: Vec<Item> = Vec::new();
    if exact {
        impls.push(parse_quote! {
            impl ::core::iter::ExactSizeIterator for #iterator<'_> {}
        });
    }
    impls.push(parse_quote! {
        impl ::core::iter::FusedIterator for #iterator<'_> {}
    });
    impls
}

/// `IntoIterator` for `&'a container`, through its `iter` returning an
/// `iterator` over `item`.
fn into_iterator_impl(container: &Ident, item: &Type, iterator: &Ident) -> Item {
    parse_quote! {
        impl<'a> ::core::iter::IntoIterator for &'a #container {
            type Item = #item;
            type IntoIter = #iterator<'a>;

            fn into_iter(self) -> Self::IntoIter {
                self.iter()
            }
        }
    }
}

fn map_iter_doc(container: MapContainer) -> String {
    let order = match container {
        MapContainer::Ordered => "in the map's own order (its comparator's)",
        MapContainer::Unordered => {
            "in an unspecified order (the hash table's, which inserting may change)"
        }
    };
    format!(
        "Every entry, {order}, as references \
         into the map itself; `for (key, value) in &map` does the same.\n\n\
         One C++ allocation per call, for the cursor; each item is one call into \
         C++ and copies nothing. Items borrow the map, not the iterator, so they \
         may outlive it; while any is live C++ must not mutate or destroy the map."
    )
}

fn map_iter_copied_doc(container: MapContainer, copied: &str, checked: bool) -> String {
    let order = match container {
        MapContainer::Ordered => "in the map's own order (its comparator's)",
        MapContainer::Unordered => {
            "in an unspecified order (the hash table's, which inserting may change)"
        }
    };
    let copied_out = if checked {
        "copied out of the map and checked"
    } else {
        "copied out of the map"
    };
    let (items, lifetime) = if copied == "key and mapped value" {
        (
            copied_out.to_string(),
            "Items are copies, so they may outlive the iterator and the map.",
        )
    } else {
        (
            format!("{copied_out}, and the other as a reference into the map itself"),
            "Items borrow the map, not the iterator, so they may outlive it; while \
             any reference is live C++ must not mutate or destroy the map.",
        )
    };
    let panics = if checked {
        "\n\n# Panics\n\n\
         The iterator panics on reaching an entry where C++ stored a value which \
         is not one of the enum's enumerators."
    } else {
        ""
    };
    format!(
        "Every entry, {order}, with the enum {copied} {items}; \
         `for (key, value) in &map` does the same.\n\n\
         One C++ allocation per call, for the cursor; each item is one call into \
         C++. {lifetime}{panics}"
    )
}

/// The `ExceptionType` impl of an enum `exception!` registers, kept in entry
/// `index` of the holders `classes_static` describes. The holder keeps the
/// value C++ threw. Where `copied` is checked, the value is matched against
/// each enumerator before it is read as the enum: a value which is none of
/// them is not handed over.
fn exception_enum_impl(
    id: &Ident,
    copied: &CopiedEnum,
    index: usize,
    classes_static: &Ident,
) -> Item {
    let repr = Ident::new(copied.repr.rust_name(), Span::call_site());
    let read_raw = quote! {
        let raw = unsafe {
            copy.as_ptr().cast::<::core::primitive::#repr>().read_unaligned()
        };
    };
    let (holds, take) = if copied.construction.is_checked() {
        let values: Vec<Expr> = copied
            .variants
            .iter()
            .map(|variant| {
                enumerator_integer(&parse_quote! { Self::#variant }, copied.construction, &repr)
            })
            .collect();
        let arms = copied.variants.iter().zip(&values).map(|(variant, value)| {
            quote! {
                raw if raw == #value => {
                    ::core::option::Option::Some(Self::#variant)
                }
            }
        });
        (
            quote! {
                // SAFETY: `copy` points at the thrown value, which the holder
                // need not align as Rust would. Reading it changes nothing.
                #read_raw
                false #(|| raw == #values)*
            },
            quote! {
                // SAFETY: `copy` points at the thrown value, which the holder
                // need not align as Rust would.
                #read_raw
                match raw {
                    #(#arms)*
                    _ => ::core::option::Option::None,
                }
            },
        )
    } else {
        (
            quote! {
                let _ = copy;
                true
            },
            quote! {
                // SAFETY: `copy` points at the thrown value, which the holder
                // need not align as Rust would.
                #read_raw
                ::core::option::Option::Some(Self { 0: ::core::convert::From::from(raw) })
            },
        )
    };
    parse_quote! {
        // SAFETY: entry `#index` of this block's holder is null or points at
        // the thrown value, kept in the holder as the C++ enum, whose size is
        // that of `#repr`. A checked enum is only read as the enum after it is
        // matched to an enumerator; an unchecked one holds any value of `#repr`.
        // Neither needs destroying.
        unsafe impl autocxx::ExceptionType for cxxbridge::#id {
            type Taken = Self;
            fn __autocxx_exception_entry(
                classes: &'static autocxx::ExceptionClasses,
                index: usize,
            ) -> bool {
                ::core::ptr::eq(classes, &#classes_static) && index == #index
            }
            unsafe fn __autocxx_exception_holds(
                copy: ::core::ptr::NonNull<::core::ffi::c_void>,
            ) -> bool {
                #holds
            }
            unsafe fn __autocxx_exception_take(
                copy: ::core::ptr::NonNull<::core::ffi::c_void>,
            ) -> ::core::option::Option<Self> {
                #take
            }
        }
    }
}

/// `raw`, an integer C++ wrote an enum `ty` as, as that enum, or a panic
/// naming the value where `copied` is checked. A checked value is matched
/// against each enumerator cast back, so nothing reads the integer as the enum
/// unchecked.
fn checked_enum(ty: &Type, copied: &CopiedEnum, raw: &Ident) -> Expr {
    let repr = Ident::new(copied.repr.rust_name(), Span::call_site());
    let ty_path: Option<&syn::Path> = match ty {
        Type::Path(typ) if typ.qself.is_none() => Some(&typ.path),
        _ => None,
    };
    if copied.construction == EnumConstruction::Unchecked {
        // A struct expression, unlike a call, also reaches through an alias.
        return match ty_path {
            Some(path) => parse_quote! { #path { 0: ::core::convert::From::from(#raw) } },
            None => parse_quote! {{
                type Enum = #ty;
                Enum { 0: ::core::convert::From::from(#raw) }
            }},
        };
    }
    let arms = copied.variants.iter().map(|variant| {
        let path: Expr = match ty_path {
            Some(path) => {
                let mut path = path.clone();
                path.segments.push(variant.clone().into());
                parse_quote! { #path }
            }
            None => parse_quote! { <#ty>::#variant },
        };
        let value = enumerator_integer(&path, copied.construction, &repr);
        quote! { #raw if #raw == #value => #path, }
    });
    let message = format!(
        "C++ stored {{}} in a `{}`, which is not one of its enumerators",
        copied.cpp.replace('{', "{{").replace('}', "}}")
    );
    parse_quote! {
        match #raw {
            #(#arms)*
            #raw => ::core::panic!(#message, #raw),
        }
    }
}

/// The field type of each newtype enum: see
/// [`bindgen_sanitizer::normalise_newtype_enums`].
fn newtype_enum_fields(
    newtype_enums: &HashMap<QualifiedName, EnumUnderlying>,
) -> HashMap<QualifiedName, bindgen_sanitizer::NewtypeEnumField> {
    newtype_enums
        .iter()
        .map(|(name, underlying)| {
            let (ty, wrapped) = underlying.rust_field();
            (
                name.clone(),
                bindgen_sanitizer::NewtypeEnumField { ty, wrapped },
            )
        })
        .collect()
}

/// The enumerator `path` names as the integer `repr`: a Rust enum's variant
/// cast, a newtype's field converted, which a character type's newtype field
/// cannot be cast from.
fn enumerator_integer(path: &Expr, construction: EnumConstruction, repr: &Ident) -> Expr {
    match construction {
        EnumConstruction::Variants => parse_quote! { #path as ::core::primitive::#repr },
        EnumConstruction::CheckedConstants | EnumConstruction::Unchecked => parse_quote! {
            <::core::primitive::#repr as ::core::convert::From<_>>::from(#path.0)
        },
    }
}

fn map_iter_type_doc(container: MapContainer) -> String {
    format!(
        "The iterator a C++ `{}`'s `iter` returns. Neither Send nor Sync.",
        container.cpp_name()
    )
}

fn vector_new_doc() -> String {
    "An empty `std::vector`, made on the C++ heap, which C++ may fill through \
     a reference; if that allocation fails the process aborts."
        .to_string()
}

fn vector_len_doc() -> String {
    "The number of elements - `std::vector::size`.\n\n\
     Read from C++ on every call, so it reflects any mutation C++ has made \
     since the last one."
        .to_string()
}

fn vector_is_empty_doc() -> String {
    "Whether the vector has no elements. As `len() == 0`, and read afresh in \
     the same way."
        .to_string()
}

fn vector_get_doc() -> String {
    "The element at `pos`, or `None` if there is no such element.\n\n\
     The bound is read from C++ immediately before the element is, so this \
     cannot read past the end.\n\n\
     `Some` carries a raw pointer which may itself be null: an element of a \
     `std::vector<T*>` is whatever C++ put there, and a present element and a \
     non-null one are different questions. See the type's own documentation for \
     what the pointer does and does not promise."
        .to_string()
}

fn vector_get_unchecked_doc() -> String {
    "The element at `pos`, without checking that there is one - \
     `std::vector::operator[]`.\n\n\
     [`Self::get`] is this with the bound checked, and costs one extra call \
     into C++ to read the length.\n\n\
     # Safety\n\n\
     `pos` must be less than the length of the vector at the moment of the \
     call. Indexing a `std::vector` out of range is undefined behaviour in C++, \
     and nothing here or in the generated C++ checks. Note that C++ may have \
     shortened the vector since any length you read earlier."
        .to_string()
}

fn vector_iter_doc() -> String {
    "The elements, in order.\n\n\
     Each step asks the vector for its length and then for one element, so a \
     C++ mutation part-way through changes what the iterator goes on to yield \
     rather than taking it past the end. That is also why this is not an \
     `ExactSizeIterator`: the length is not fixed when iteration starts.\n\n\
     The items are raw pointers, with everything the type's own documentation \
     says about them."
        .to_string()
}

/// The items of the module of the bindgen mod which holds `name`'s struct:
/// `root`, then one module per namespace.
fn bindgen_namespace_items<'m>(
    bindgen_mod: &'m mut ItemMod,
    name: &QualifiedName,
) -> Option<&'m mut Vec<Item>> {
    let mut items = &mut bindgen_mod.content.as_mut()?.1;
    for segment in std::iter::once("root").chain(name.ns_segment_iter()) {
        items = items.iter_mut().find_map(|item| match item {
            Item::Mod(m) if m.ident == segment => m.content.as_mut().map(|(_, items)| items),
            _ => None,
        })?;
    }
    Some(items)
}

/// Snippets of code generated from a particular API.
/// These are then concatenated together into the final generated code.
#[derive(Default)]
struct RsCodegenResult {
    extern_c_mod_items: Vec<ForeignItem>,
    extern_rust_mod_items: Vec<ForeignItem>,
    bridge_items: Vec<Item>,
    /// Items that go in the top level.
    global_items: Vec<Item>,
    impl_entry: Option<Box<ImplBlockDetails>>,
    trait_impl_entry: Option<Box<TraitImplBlockDetails>>,
    /// Items that go into a per-namespace mod exposed to the user.
    output_mod_items: Vec<Item>,
}

/// An [`Item`] that always needs to be in an unsafe block.
#[derive(Clone)]
enum MaybeUnsafeStmt {
    // This could almost be a syn::Stmt, but that doesn't quite work
    // because the last stmt in a function is actually an expression
    // thus lacking a semicolon.
    Normal(TokenStream),
    NeedsUnsafe(TokenStream),
    Binary {
        in_safe_context: TokenStream,
        in_unsafe_context: TokenStream,
    },
}

impl MaybeUnsafeStmt {
    const fn new(stmt: TokenStream) -> Self {
        Self::Normal(stmt)
    }

    const fn needs_unsafe(stmt: TokenStream) -> Self {
        Self::NeedsUnsafe(stmt)
    }

    const fn maybe_unsafe(stmt: TokenStream, needs_unsafe: bool) -> Self {
        if needs_unsafe {
            Self::NeedsUnsafe(stmt)
        } else {
            Self::Normal(stmt)
        }
    }

    const fn binary(in_safe_context: TokenStream, in_unsafe_context: TokenStream) -> Self {
        Self::Binary {
            in_safe_context,
            in_unsafe_context,
        }
    }
}

fn maybe_unsafes_to_tokens(
    items: Vec<MaybeUnsafeStmt>,
    context_is_already_unsafe: bool,
) -> TokenStream {
    if context_is_already_unsafe {
        let items = items.into_iter().map(|item| match item {
            MaybeUnsafeStmt::Normal(stmt)
            | MaybeUnsafeStmt::NeedsUnsafe(stmt)
            | MaybeUnsafeStmt::Binary {
                in_unsafe_context: stmt,
                ..
            } => stmt,
        });
        quote! {
            #(#items)*
        }
    } else {
        let mut currently_unsafe_list = None;
        let mut output = Vec::new();
        for item in items {
            match item {
                MaybeUnsafeStmt::NeedsUnsafe(stmt) => {
                    if currently_unsafe_list.is_none() {
                        currently_unsafe_list = Some(Vec::new());
                    }
                    currently_unsafe_list.as_mut().unwrap().push(stmt);
                }
                MaybeUnsafeStmt::Normal(stmt)
                | MaybeUnsafeStmt::Binary {
                    in_safe_context: stmt,
                    ..
                } => {
                    if let Some(currently_unsafe_list) = currently_unsafe_list.take() {
                        output.push(quote! {
                            unsafe {
                                #(#currently_unsafe_list)*
                            }
                        });
                    }
                    output.push(stmt);
                }
            }
        }
        if let Some(currently_unsafe_list) = currently_unsafe_list.take() {
            output.push(quote! {
                unsafe {
                    #(#currently_unsafe_list)*
                }
            });
        }
        quote! {
            #(#output)*
        }
    }
}

#[test]
fn test_maybe_unsafes_to_tokens() {
    let items = vec![
        MaybeUnsafeStmt::new(quote! { use A; }),
        MaybeUnsafeStmt::new(quote! { use B; }),
        MaybeUnsafeStmt::needs_unsafe(quote! { use C; }),
        MaybeUnsafeStmt::needs_unsafe(quote! { use D; }),
        MaybeUnsafeStmt::new(quote! { use E; }),
        MaybeUnsafeStmt::needs_unsafe(quote! { use F; }),
    ];
    assert_eq!(
        maybe_unsafes_to_tokens(items.clone(), false).to_string(),
        quote! {
            use A;
            use B;
            unsafe {
                use C;
                use D;
            }
            use E;
            unsafe {
                use F;
            }
        }
        .to_string()
    );
    assert_eq!(
        maybe_unsafes_to_tokens(items, true).to_string(),
        quote! {
            use A;
            use B;
            use C;
            use D;
            use E;
            use F;
        }
        .to_string()
    );
}

/// What the `instantiable!` directives naming a class's instantiation bases
/// did for it, for the class's documentation.
fn describe_instantiation_base_uses(uses: &InstantiationBaseUses) -> String {
    let mut sentences: Vec<String> = uses
        .uses
        .iter()
        .map(|base| {
            let spelled = &base.base;
            base.members.refusal().map_or_else(
                || {
                    format!(
                        "The member functions this class inherits from `{spelled}` are bound, \
                         because an `instantiable!` directive names that instantiation: each is \
                         called through a pointer to member typed with the class template's \
                         declaration of it, so the C++ build fails if the instantiation declares \
                         it differently. A member left out says why in its place."
                    )
                },
                |why| {
                    format!(
                        "The member functions this class inherits from `{spelled}` are not \
                         bound, although an `instantiable!` directive names that instantiation: \
                         {why}."
                    )
                },
            )
        })
        .collect();
    if !uses.covers_every_unnamed_base {
        sentences.push(
            "Nor are the members it inherits from its other class template instantiations: \
             autocxx binds those only for one an `instantiable!` directive names."
                .to_owned(),
        );
    }
    sentences.join(" ")
}

#[cfg(test)]
mod map_surface_tests {
    use super::{RsCodeGenerator, RsCodegenResult};
    use crate::conversion::api::{
        CopiedEnum, EnumConstruction, EnumRepr, MapConstruction, MapContainer, MapLookup,
        MapLookupRefusal, MappedClass, MutableValue,
    };
    use crate::conversion::apivec::ApiVec;
    use crate::conversion::codegen_cpp::type_to_cpp::CppNameMap;
    use crate::conversion::name_index::NameIndex;
    use crate::conversion::{
        analysis::bridge_type_names::BridgeTypeNames,
        derives::DeriveRequests,
        exception_classes::{ExceptionClasses, ExceptionEntry},
        iterables::Iterables,
    };
    use crate::types::{make_ident, Namespace, QualifiedName};
    use autocxx_parser::{IncludeCppConfig, UnsafePolicy};
    use indexmap::set::IndexSet as HashSet;
    use quote::ToTokens;
    use syn::parse_quote;

    fn int_lookup(enum_key: Option<Result<CopiedEnum, MapLookupRefusal>>) -> MapLookup {
        let int: syn::Type = parse_quote! { autocxx::c_int };
        MapLookup::Typed {
            key: Box::new(crate::minisyn::Type(int.clone())),
            value: Box::new(crate::minisyn::Type(int)),
            value_class: None,
            value_is_map: false,
            value_cpp: "int".to_string(),
            deps: HashSet::default(),
            get_withheld: None,
            string_key: false,
            value_mut: MutableValue::Plain,
            enum_key: enum_key.map(Box::new),
            value_enum: None,
            mapped_class: Box::new(MappedClass::Unstated),
            allocator_refusal: None,
        }
    }

    /// The Rust items generated for a map `IntMap` with `lookup`.
    fn surface(lookup: &MapLookup, policy: &UnsafePolicy) -> Vec<String> {
        let config = IncludeCppConfig::default();
        let apis = ApiVec::new();
        let (bridge_type_names, _) = BridgeTypeNames::new(&apis, &mut NameIndex::default());
        let derive_requests = DeriveRequests::new();
        let duplicated = HashSet::new();
        let newtype_enums = indexmap::IndexMap::new();
        let carried = crate::attributes::CarriedAttributes::default();
        let generator = RsCodeGenerator {
            unsafe_policy: policy,
            include_list: &[],
            bindgen_mod: parse_quote! { mod bindgen {} },
            original_name_map: CppNameMap::new_from_apis(
                &apis,
                &indexmap::IndexMap::new(),
                &HashSet::new(),
                &HashSet::new(),
            ),
            config: &config,
            header_name: None,
            names_duplicated_by_bindgen: &duplicated,
            newtype_enums: &newtype_enums,
            carried: &carried,
            bridge_type_names: &bridge_type_names,
            derive_requests: &derive_requests,
            exception_classes: &ExceptionClasses::default(),
            iterables: &Iterables::default(),
            memberless_instantiations: &indexmap::IndexMap::new(),
            layout_assertions: &indexmap::IndexMap::new(),
            named_per_bridge: HashSet::new(),
            function_value_types: HashSet::new(),
            modules: HashSet::new(),
            constructed_into_rust_storage: HashSet::new(),
            unseen_ancestry: &Default::default(),
            using_reexports: &[],
        };
        let name = QualifiedName::new(&Namespace::new(), make_ident("IntMap"));
        let mut result = RsCodegenResult::default();
        generator.generate_map_surface(
            &name,
            &make_ident("IntMap"),
            lookup,
            MapContainer::Ordered,
            &MapConstruction::Generated,
            &mut result,
        );
        result
            .output_mod_items
            .iter()
            .map(|item| item.to_token_stream().to_string())
            .collect()
    }

    fn into_iterator(items: &[String]) -> Vec<&String> {
        items
            .iter()
            .filter(|item| item.contains("IntoIterator"))
            .collect()
    }

    #[test]
    fn into_iterator_only_beside_a_generated_iter() {
        let items = surface(&int_lookup(None), &UnsafePolicy::AllFunctionsSafe);
        let impls = into_iterator(&items);
        assert_eq!(impls.len(), 1, "{items:#?}");
        let expected: syn::Item = parse_quote! {
            impl<'a> ::core::iter::IntoIterator for &'a IntMap {
                type Item = (&'a autocxx::c_int, &'a autocxx::c_int);
                type IntoIter = IntMap_autocxx_iterator<'a>;

                fn into_iter(self) -> Self::IntoIter {
                    self.iter()
                }
            }
        };
        assert_eq!(*impls[0], expected.to_token_stream().to_string());
        assert!(items
            .iter()
            .any(|item| item.contains("pub fn iter (& self)")));

        // `iter` withheld under the wrapped-references policy.
        let items = surface(
            &int_lookup(None),
            &UnsafePolicy::ReferencesWrappedAllFunctionsSafe,
        );
        assert!(into_iterator(&items).is_empty(), "{items:#?}");
        assert!(!items.iter().any(|item| item.contains("pub fn iter")));

        // `iter` a stub: an enum key it cannot copy out.
        let refused = int_lookup(Some(Err(MapLookupRefusal::UnknownEnumOrdering(
            "E".to_string(),
        ))));
        let items = surface(&refused, &UnsafePolicy::AllFunctionsSafe);
        assert!(into_iterator(&items).is_empty(), "{items:#?}");
        assert!(items
            .iter()
            .any(|item| item.contains("fn iter (_uhoh : autocxx :: BindingGenerationFailure)")));

        // A copied enum key: the impl's item is `iter`'s.
        let copied = int_lookup(Some(Ok(CopiedEnum {
            cpp: "E".to_string(),
            repr: EnumRepr::from_rust("u32").unwrap(),
            variants: Vec::new(),
            construction: EnumConstruction::Variants,
            by_reference: false,
        })));
        let items = surface(&copied, &UnsafePolicy::AllFunctionsSafe);
        let impls = into_iterator(&items);
        assert_eq!(impls.len(), 1, "{items:#?}");
        assert!(
            impls[0].contains("type Item = (autocxx :: c_int , & 'a autocxx :: c_int)"),
            "{impls:#?}"
        );
    }

    /// Under the wrapped-references policy a map copying out both its enum
    /// key and its enum mapped value gets `iter`, whose items are values, on
    /// `&self` as `len` is; the methods taking a key stay stubs.
    #[test]
    fn wrapped_references_keep_an_iter_copying_both_sides() {
        let colour = CopiedEnum {
            cpp: "E".to_string(),
            repr: EnumRepr::from_rust("u32").unwrap(),
            variants: Vec::new(),
            construction: EnumConstruction::Variants,
            by_reference: false,
        };
        let mut copied = int_lookup(Some(Ok(colour.clone())));
        if let MapLookup::Typed { value_enum, .. } = &mut copied {
            *value_enum = Some(Box::new(colour));
        }
        let items = surface(&copied, &UnsafePolicy::ReferencesWrappedAllFunctionsSafe);
        let impls = into_iterator(&items);
        assert_eq!(impls.len(), 1, "{items:#?}");
        assert!(
            impls[0].contains("type Item = (autocxx :: c_int , autocxx :: c_int)"),
            "{impls:#?}"
        );
        let holder = items
            .iter()
            .find(|item| item.contains("pub fn len (& self)"))
            .unwrap();
        assert!(holder.contains("pub fn iter (& self)"), "{holder}");
        for stub in ["get_copied", "index_mut", "try_insert", "erase"] {
            assert!(
                holder.contains(&format!(
                    "fn {stub} (_uhoh : autocxx :: BindingGenerationFailure)"
                )),
                "{holder}"
            );
        }
        assert!(!holder.contains("& 'a autocxx"), "{holder}");
    }

    /// The bridge declarations and items `exception!` classes get: nothing
    /// without one. With two, one static and an impl per class naming its
    /// entry in order.
    #[test]
    fn test_exception_class_items() {
        let config = IncludeCppConfig::default();
        let apis = ApiVec::new();
        let (bridge_type_names, _) = BridgeTypeNames::new(&apis, &mut NameIndex::default());
        let derive_requests = DeriveRequests::new();
        let duplicated = HashSet::new();
        let newtype_enums = indexmap::IndexMap::new();
        let carried = crate::attributes::CarriedAttributes::default();
        let policy = UnsafePolicy::AllFunctionsUnsafe;
        let no_iterables = Iterables::default();
        let memberless = indexmap::IndexMap::new();
        let no_layout_assertions = indexmap::IndexMap::new();
        let no_unseen_ancestry = indexmap::IndexMap::new();
        let generator = |exception_classes| RsCodeGenerator {
            unsafe_policy: &policy,
            include_list: &[],
            bindgen_mod: parse_quote! { mod bindgen {} },
            original_name_map: CppNameMap::new_from_apis(
                &apis,
                &indexmap::IndexMap::new(),
                &HashSet::new(),
                &HashSet::new(),
            ),
            config: &config,
            header_name: None,
            names_duplicated_by_bindgen: &duplicated,
            newtype_enums: &newtype_enums,
            carried: &carried,
            bridge_type_names: &bridge_type_names,
            derive_requests: &derive_requests,
            exception_classes,
            iterables: &no_iterables,
            memberless_instantiations: &memberless,
            layout_assertions: &no_layout_assertions,
            named_per_bridge: HashSet::new(),
            function_value_types: HashSet::new(),
            modules: HashSet::new(),
            constructed_into_rust_storage: HashSet::new(),
            unseen_ancestry: &no_unseen_ancestry,
            using_reexports: &[],
        };
        let none = ExceptionClasses::default();
        let (bridge, items) = generator(&none).generate_exception_classes();
        assert!(bridge.is_empty() && items.is_empty());

        let two = ExceptionClasses::for_test(vec![
            ExceptionEntry::Class(QualifiedName::new_from_cpp_name("ParseError")),
            ExceptionEntry::Class(QualifiedName::new_from_cpp_name("ns::IoError")),
        ]);
        let (bridge, items) = generator(&two).generate_exception_classes();
        let bridge: Vec<String> = bridge
            .iter()
            .map(|item| item.to_token_stream().to_string())
            .collect();
        let copies = crate::conversion::generated_names::exception_copies(&config);
        let destroy = crate::conversion::generated_names::exception_destroy(&config);
        assert!(
            bridge[0].contains(&format!("pub type {copies}")),
            "{bridge:#?}"
        );
        assert!(
            bridge[1].contains(&format!(
                "pub unsafe fn {destroy} (copies : * mut {copies})"
            )),
            "{bridge:#?}"
        );
        let items: Vec<String> = items
            .iter()
            .map(|item| item.to_token_stream().to_string())
            .collect();
        assert_eq!(items.len(), 3, "{items:#?}");
        assert!(
            items[0].contains("static __AUTOCXX_EXCEPTION_CLASSES : autocxx :: ExceptionClasses")
                && items[0].contains("ExceptionClasses :: new (2usize , destroy)"),
            "{items:#?}"
        );
        for (item, (class, index)) in items[1..]
            .iter()
            .zip([("ParseError", "0usize"), ("IoError", "1usize")])
        {
            assert!(
                item.contains(&format!(
                    "unsafe impl autocxx :: ExceptionClass for cxxbridge :: {class}"
                )) && item.contains(&format!("{{ {index} }}")),
                "{item}"
            );
        }
    }

    /// Strings and scalars are listed in the block's static with the Rust
    /// type each is taken as, and get no impl of their own; an enum gets an
    /// `ExceptionType` impl checking each variant; a class keeps its impl.
    #[test]
    fn test_exception_value_items() {
        let config = IncludeCppConfig::default();
        let apis = ApiVec::new();
        let (bridge_type_names, _) = BridgeTypeNames::new(&apis, &mut NameIndex::default());
        let derive_requests = DeriveRequests::new();
        let duplicated = HashSet::new();
        let newtype_enums = indexmap::IndexMap::new();
        let carried = crate::attributes::CarriedAttributes::default();
        let policy = UnsafePolicy::AllFunctionsUnsafe;
        let entries = ExceptionClasses::for_test(vec![
            ExceptionEntry::Text(vec![
                autocxx_parser::ThrownText::StdString,
                autocxx_parser::ThrownText::ConstCharPointer,
            ]),
            ExceptionEntry::Scalar {
                cpp: "int",
                rust: parse_quote! { autocxx::c_int },
            },
            ExceptionEntry::Enum(
                QualifiedName::new_from_cpp_name("Kind"),
                CopiedEnum {
                    cpp: "Kind".into(),
                    repr: EnumRepr::I16,
                    variants: vec![parse_quote! { first }, parse_quote! { second }],
                    construction: EnumConstruction::Variants,
                    by_reference: false,
                },
            ),
            ExceptionEntry::Class(QualifiedName::new_from_cpp_name("ParseError")),
        ]);
        let generator = RsCodeGenerator {
            unsafe_policy: &policy,
            include_list: &[],
            bindgen_mod: parse_quote! { mod bindgen {} },
            original_name_map: CppNameMap::new_from_apis(
                &apis,
                &indexmap::IndexMap::new(),
                &HashSet::new(),
                &HashSet::new(),
            ),
            config: &config,
            header_name: None,
            names_duplicated_by_bindgen: &duplicated,
            newtype_enums: &newtype_enums,
            carried: &carried,
            bridge_type_names: &bridge_type_names,
            derive_requests: &derive_requests,
            exception_classes: &entries,
            iterables: &Iterables::default(),
            memberless_instantiations: &indexmap::IndexMap::new(),
            layout_assertions: &indexmap::IndexMap::new(),
            named_per_bridge: HashSet::new(),
            function_value_types: HashSet::new(),
            modules: HashSet::new(),
            constructed_into_rust_storage: HashSet::new(),
            unseen_ancestry: &Default::default(),
            using_reexports: &[],
        };
        let (_, items) = generator.generate_exception_classes();
        let items: Vec<String> = items
            .iter()
            .map(|item| item.to_token_stream().to_string())
            .collect();
        assert_eq!(items.len(), 3, "{items:#?}");
        assert!(
            items[0].contains(
                "ExceptionClasses :: with_values (4usize , destroy , & \
                 [autocxx :: ExceptionValue :: new :: < cxx :: CxxString > (0usize) , \
                 autocxx :: ExceptionValue :: new :: < autocxx :: c_int > (1usize)])"
            ),
            "{items:#?}"
        );
        assert!(
            items[1].contains("unsafe impl autocxx :: ExceptionType for cxxbridge :: Kind")
                && items[1].contains("index == 2usize")
                && items[1].contains("raw if raw == Self :: first as :: core :: primitive :: i16")
                && items[1].contains("raw if raw == Self :: second as :: core :: primitive :: i16")
                && items[1].contains("_ => :: core :: option :: Option :: None")
                && items[1].contains(
                    "false || raw == Self :: first as :: core :: primitive :: i16 \
                     || raw == Self :: second as :: core :: primitive :: i16"
                ),
            "{items:#?}"
        );
        assert!(
            items[2].contains("unsafe impl autocxx :: ExceptionClass for cxxbridge :: ParseError")
                && items[2].contains("{ 3usize }"),
            "{items:#?}"
        );
    }
}
