// Copyright 2020 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use crate::conversion::refusal::{Note, Quiet};
use crate::conversion::{CppName, ScopeKind};
use indexmap::map::IndexMap as HashMap;
use indexmap::set::IndexSet as HashSet;
use std::rc::Rc;

use crate::{
    conversion::{
        api::{
            Api, ApiName, ConcreteProvenance, DeclaredAssignmentOperator, EnumCharacter,
            EnumDefinition, EnumRepr, EnumShape, EnumUnderlying, ImportedDefinition,
            NestedCppNames, NullPhase, StructDetails, SubclassName, TypedefKind, UnanalyzedApi,
        },
        apivec::ApiVec,
        check_for_fatal_attrs,
        concrete_probe::ConcreteNames,
        convert_error::LocatedConvertErrorFromRust,
        name_index::{Because, NameIndex, Scope},
        type_helpers::type_is_reference,
        using_index::UsingBehindName,
        utilities::generate_utilities,
        ConvertError, ConvertErrorFromCpp, CppOriginalName,
    },
    known_types, minisyn,
    types::{make_ident, strip_bindgen_original_suffix_from_ident, Namespace, QualifiedName},
    vendored_bindgen::callbacks::{EnumCharacterType, EnumRepresentation, NamespaceTemplateKind},
    ParseCallbackResults,
};
use crate::{
    conversion::{
        convert_error::{ConvertErrorWithContext, ErrorContext},
        error_reporter::report_any_error,
        inner_type_traits::INNER_TYPE_TRAIT_PREFIX,
        refusal::item_ident,
    },
    types::validate_ident_ok_for_cxx,
};
use autocxx_parser::{DirectiveSpelling, IncludeCppConfig, RustPath};
use syn::{
    parse_quote, Fields, ForeignItem, Ident, ImplItem, Item, ItemUnion, Type, TypePath, UseTree,
};

use super::opaque_constants::OpaqueTypedConstants;
use super::parse_foreign_mod::ParseForeignMod;
use super::static_members::static_member_apis;

/// Parses a bindgen mod in order to understand the APIs within it.
pub struct ParseBindgen<'a> {
    config: &'a IncludeCppConfig,
    apis: ApiVec<NullPhase>,
    parse_callback_results: &'a ParseCallbackResults,
    /// The constants taken out of the bindgen mod for having an opaque type.
    opaque_constants: &'a OpaqueTypedConstants,
    blocked_enums: HashSet<QualifiedName>,
    newtype_enums: HashMap<QualifiedName, EnumUnderlying>,
    assignment_operators: HashMap<QualifiedName, Vec<DeclaredAssignmentOperator>>,
    /// The C++ name of each variable at namespace scope, by its Rust name.
    variable_cpp_names: HashMap<QualifiedName, String>,
    /// What the hoist of anonymous namespaces left out, which a directive
    /// may name: it is noted as not bound.
    left_out_by_hoist: HashSet<String>,
    /// What bindgen declares in each namespace.
    declared: Rc<DeclaredNames>,
}

/// What [`ParseBindgen::parse_items`] found.
pub struct ParsedItems {
    pub(crate) apis: ApiVec<NullPhase>,
    /// The enums `block!` kept out of the `Api`s.
    pub(crate) blocked_enums: HashSet<QualifiedName>,
    /// Every enum bindgen wrote as a newtype, by the name bindgen gave it,
    /// anonymous ones and ones no `Api` is made for included.
    pub(crate) newtype_enums: HashMap<QualifiedName, EnumUnderlying>,
}

/// The name of the type bindgen generated as `id` in `ns`, with its C++ name.
fn api_name(ns: &Namespace, id: Ident, callback_results: &ParseCallbackResults) -> ApiName {
    let qn = QualifiedName::new(ns, minisyn::Ident(id));
    let cpp_name = callback_results.get_original_name(&qn);
    ApiName::new_from_qualified_name_and_cpp_name(qn, cpp_name)
}

/// The doc line for a nested type bindgen numbered because another type of
/// its namespace has the name its classes' names joined to its own make,
/// `A_B1` for `A::B` beside a class `A_B`.
pub(crate) fn flattened_name_note(name: &ApiName) -> Option<syn::Attribute> {
    let cpp_name = name.cpp_name_if_present()?.for_validation();
    let flattened = cpp_name.replace("::", "_");
    let numbered = name
        .name
        .get_final_item()
        .strip_prefix(&flattened)
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()));
    if !cpp_name.contains("::") || !numbered {
        return None;
    }
    let note = Because::Flattened.rename_note(cpp_name, &flattened)?;
    Some(syn::parse_quote! { #[doc = #note] })
}

pub fn api_name_qualified(
    ns: &Namespace,
    id: Ident,
    callback_results: &ParseCallbackResults,
) -> Result<ApiName, ConvertErrorWithContext> {
    match validate_ident_ok_for_cxx(&id.to_string()) {
        Err(e) => {
            let ctx = ErrorContext::new_for_item(id.into());
            Err(ConvertErrorWithContext(
                ConvertErrorFromCpp::InvalidIdent(e),
                Some(ctx),
            ))
        }
        Ok(..) => Ok(api_name(ns, id, callback_results)),
    }
}

impl<'a> ParseBindgen<'a> {
    pub(crate) fn new(
        config: &'a IncludeCppConfig,
        parse_callback_results: &'a ParseCallbackResults,
        opaque_constants: &'a OpaqueTypedConstants,
    ) -> Self {
        Self {
            config,
            apis: ApiVec::new(),
            parse_callback_results,
            opaque_constants,
            blocked_enums: HashSet::new(),
            newtype_enums: HashMap::new(),
            assignment_operators: HashMap::new(),
            variable_cpp_names: HashMap::new(),
            left_out_by_hoist: HashSet::new(),
            declared: Rc::default(),
        }
    }

    /// Takes the C++ names the hoist of anonymous namespaces left out.
    #[must_use]
    pub(crate) fn leaving_out(mut self, names: HashSet<String>) -> Self {
        self.left_out_by_hoist = names;
        self
    }

    /// Parses items found in the `bindgen` output and returns a set of
    /// `Api`s, with the names of the enums `block!` kept out of them.
    /// `text_directives` are the `concrete!` directives which name their
    /// text rather than a type the analysis reaches; `concrete_names` says
    /// which types `extern_cpp_type!` imports as instantiations.
    pub(crate) fn parse_items(
        mut self,
        items: &[Item],
        source_file_contents: &str,
        text_directives: &HashSet<String>,
        concrete_names: &ConcreteNames,
        names: &NameIndex,
    ) -> Result<ParsedItems, ConvertError> {
        let items = Self::find_items_in_root(items);
        if !self.config.exclude_utilities() {
            generate_utilities(&mut self.apis, self.config);
        }
        self.add_apis_from_config(source_file_contents, text_directives)
            .map_err(ConvertError::Rust)?;
        self.variable_cpp_names = names
            .variables()
            .map(|(ns, name, cpp_name)| {
                (
                    QualifiedName::new(ns, make_ident(name)),
                    cpp_name.to_string(),
                )
            })
            .collect();
        let root_ns = Namespace::new();
        self.declared = Rc::new(DeclaredNames::of(items.map_or(&[], Vec::as_slice)));
        self.parse_mod_items(items, &root_ns);
        self.note_namespace_templates();
        self.note_variables_cpp_names(names);
        self.confirm_all_generate_directives_obeyed()
            .map_err(ConvertError::Cpp)?;
        self.replace_extern_cpp_types(concrete_names)
            .map_err(ConvertError::Cpp)?;
        // A `subclass!` directive may spell a nested superclass as C++ does,
        // `Outer::Inner`, which is not the name bindgen gave it.
        let superclasses_by_spelling: HashMap<String, QualifiedName> = {
            let spellings = NestedCppNames::new(self.config, self.apis.iter().map(Api::name_info));
            self.config
                .subclasses
                .iter()
                .filter_map(|sc| {
                    let superclass = sc.superclass.cpp();
                    spellings
                        .nested_name_for_spelling(superclass)
                        .map(|name| (superclass.to_string(), name.clone()))
                })
                .collect()
        };
        let mut assignment_operators = self.assignment_operators;
        let apis = self
            .apis
            .into_iter()
            .map(|mut api| {
                match &mut api {
                    Api::Struct { name, details, .. } => {
                        if let Some(operators) = assignment_operators.swap_remove(&name.name) {
                            details.assignment_operators = operators;
                        }
                    }
                    Api::Subclass { superclass, .. } => {
                        if let Some(name) = superclasses_by_spelling.get(&superclass.to_cpp_name())
                        {
                            superclass.clone_from(name);
                        }
                    }
                    _ => {}
                }
                api
            })
            .collect();
        Ok(ParsedItems {
            apis,
            blocked_enums: self.blocked_enums,
            newtype_enums: self.newtype_enums,
        })
    }

    /// Some API items are not populated from bindgen output, but instead
    /// directly from items in the config.
    fn add_apis_from_config(
        &mut self,
        source_file_contents: &str,
        text_directives: &HashSet<String>,
    ) -> Result<(), LocatedConvertErrorFromRust> {
        self.apis
            .extend(self.config.subclasses.iter().map(|sc| Api::Subclass {
                name: SubclassName::new(sc.subclass.clone().into()),
                superclass: QualifiedName::new_from_cpp_name(sc.superclass.cpp()),
                analysis: (),
            }));
        for fun in &self.config.extern_rust_funs {
            let id = fun.sig.ident.clone();
            self.apis.push(Api::RustFn {
                name: ApiName::new_in_root_namespace(id.into()),
                details: fun.clone(),
                deps: super::extern_fun_signatures::assemble_extern_fun_deps(
                    &fun.sig,
                    source_file_contents,
                )?,
            });
        }
        let unique_rust_types: HashSet<&RustPath> = self.config.rust_types.iter().collect();
        self.apis.extend(unique_rust_types.into_iter().map(|path| {
            let id = path.get_final_ident();
            Api::RustType {
                name: ApiName::new_in_root_namespace(id.clone().into()),
                path: path.clone(),
            }
        }));
        self.apis.extend(
            self.config
                .concretes
                .iter()
                .map(|(cpp_definition, rust_id)| (cpp_definition.cpp(), rust_id))
                .filter(|(cpp_definition, _)| text_directives.contains(*cpp_definition))
                .map(|(cpp_definition, rust_id)| {
                    let name = ApiName::new_in_root_namespace(rust_id.clone().into());
                    Api::ConcreteType {
                        name,
                        cpp_definition: cpp_definition.to_string(),
                        function_value: None,
                        rs_definition: None,
                        holder_surface: None,
                        constructor_and_allocator_deps: Vec::new(),
                        // A `concrete!` directive names the C++ type itself,
                        // as a string, so its arguments are whatever the user
                        // wrote and autocxx never parses them. Naming an
                        // instantiation this way is therefore also how to
                        // assert that it may be owned, whatever its arguments
                        // are - which is the same thing `instantiable!` says
                        // about a typedef whose target autocxx could not see.
                        incomplete_argument: None,
                        provenance: ConcreteProvenance::Directive,
                        std_container: None,
                    }
                }),
        );
        Ok(())
    }

    /// We do this last, _after_ we've parsed all the APIs, because we might want to actually
    /// replace some of the existing APIs (structs/enums/etc.) with replacements.
    fn replace_extern_cpp_types(
        &mut self,
        concrete_names: &ConcreteNames,
    ) -> Result<(), ConvertErrorFromCpp> {
        let pod_requests: HashSet<_> = self.config.get_pod_requests().collect();
        let spellings = NestedCppNames::new(self.config, self.apis.iter().map(Api::name_info));
        let names: HashMap<&QualifiedName, &ApiName> = self
            .apis
            .iter()
            .map(|api| (api.name(), api.name_info()))
            .collect();
        let api_name_for = |cpp_name: &str| {
            let name = spellings.name_for_spelling(cpp_name);
            names.get(&name).map_or_else(
                || ApiName::new_from_qualified_name(name),
                |&api| api.clone(),
            )
        };
        // A type with internal linkage is another type in each C++ file, so
        // the one another bridge binds is not this one, nor is a
        // specialization of such a template or with such an argument.
        if let Some(internal) = self
            .config
            .externs
            .iter()
            .flat_map(|(cpp_definition, _)| written_names(cpp_definition.cpp()))
            .map(|cpp_name| api_name_for(cpp_name).name)
            .find(|name| {
                self.parse_callback_results
                    .declares_type_in_anonymous_namespace(name)
            })
        {
            return Err(ConvertErrorFromCpp::ExternCppTypeInAnonymousNamespace(
                internal,
            ));
        }
        let replacements: HashMap<_, _> = self
            .config
            .externs
            .iter()
            .map(|(cpp_definition, details)| {
                let cpp_definition = cpp_definition.cpp();
                // Keep the name of whatever we're replacing, so that the C++
                // we go on to generate spells the type the way C++ can find
                // it: for a nested type the flat `Outer_Inner` which bindgen
                // gave it names nothing at all. See google/autocxx#1422.
                // An instantiation is declared by the name of its Rust type,
                // which is the C++ name the defining block gave it.
                let instantiation_typedef = cpp_definition
                    .contains('<')
                    .then(|| cpp_definition.to_string());
                let name = match &instantiation_typedef {
                    Some(_) => ApiName::new_in_root_namespace(
                        details
                            .rust_path
                            .path
                            .segments
                            .last()
                            .expect("a path has a segment")
                            .ident
                            .clone()
                            .into(),
                    ),
                    None => api_name_for(cpp_definition),
                };
                let pod = name
                    .cpp_spellings()
                    .any(|spelling| pod_requests.contains(spelling.as_str()));
                let definition = if concrete_names.is_imported(&name.name) {
                    ImportedDefinition::Instantiation
                } else {
                    self.apis
                        .iter()
                        .filter(|api| api.name() == &name.name)
                        .find_map(|api| match api {
                            Api::Struct { .. } => Some(ImportedDefinition::Class),
                            Api::Enum { item, .. } => {
                                Some(ImportedDefinition::Enum(Box::new(item.clone())))
                            }
                            _ => None,
                        })
                        .unwrap_or(ImportedDefinition::Other)
                };
                (
                    name.name.clone(),
                    Api::ExternCppType {
                        name,
                        details: details.clone(),
                        pod,
                        definition,
                        instantiation_typedef,
                    },
                )
            })
            .collect();
        self.apis.remove_quietly(|api| {
            replacements
                .contains_key(api.name())
                .then_some(Quiet::ReplacedByExternCppType)
        });
        self.apis.extend(replacements.into_iter().map(|(_, v)| v));
        Ok(())
    }

    fn find_items_in_root(items: &[Item]) -> Option<&Vec<Item>> {
        for item in items {
            if let Item::Mod(root_mod) = item {
                // With namespaces enabled, bindgen always puts everything
                // in a mod called 'root'. We don't want to pass that
                // onto cxx, so jump right into it.
                assert_eq!(root_mod.ident, "root");
                if let Some((_, items)) = &root_mod.content {
                    return Some(items);
                }
            }
        }
        None
    }

    /// Interpret the bindgen-generated .rs for a particular
    /// mod, which corresponds to a C++ namespace.
    fn parse_mod_items(&mut self, items: Option<&Vec<Item>>, ns: &Namespace) {
        // This object maintains some state specific to this namespace, i.e.
        // this particular mod.
        let variable_cpp_names = self
            .variable_cpp_names
            .iter()
            .filter(|(name, _)| name.get_namespace() == ns)
            .map(|(name, cpp_name)| (name.get_final_item().to_string(), cpp_name.clone()))
            .collect();
        let empty_vec = vec![];
        let items = items.unwrap_or(&empty_vec);
        let impls = ImplFacts::of(items);
        let mut mod_converter = ParseForeignMod::new(
            ns.clone(),
            self.parse_callback_results,
            variable_cpp_names,
            Rc::clone(&self.declared),
        );
        let mut more_apis = ApiVec::new();
        for item in items {
            if let Item::Union(u) = item {
                self.refuse_union_with_bitfield(ns, u, &mut more_apis);
                continue;
            }
            report_any_error(ns, &mut more_apis, || {
                self.parse_item(item, &mut mod_converter, ns, &impls)
            });
        }
        self.apis.append(&mut more_apis);
        for (class, operator) in mod_converter.finished(&mut self.apis) {
            self.assignment_operators
                .entry(class)
                .or_default()
                .push(operator);
        }
    }

    /// Tell the config which directives name this type, before anything can
    /// remove or refuse it. See [`IncludeCppConfig::note_type_named`].
    fn note_directives_naming_type(&self, ns: &Namespace, id: &Ident) {
        // The types autocxx substitutes for bindgen's are noted along with
        // everything else. One left in the prelude's namespace has a name no
        // directive can spell, and one moved to the place of the type it
        // replaces answers to that type's name, as it should.
        self.config.note_type_named(
            &api_name(ns, id.clone(), self.parse_callback_results)
                .name
                .to_cpp_name(),
        );
    }

    /// As [`Self::note_directives_naming_type`], for an alias.
    fn note_directives_naming_alias(&self, ns: &Namespace, id: &Ident) {
        self.config.note_alias_named(
            &api_name(ns, id.clone(), self.parse_callback_results)
                .name
                .to_cpp_name(),
        );
    }

    /// What bindgen reported `name` to be represented as, which only an enum
    /// has, or why autocxx cannot bind it.
    fn enum_underlying(&self, name: &ApiName) -> Result<EnumUnderlying, ConvertErrorWithContext> {
        let why = match self.parse_callback_results.enum_representation(&name.name) {
            Some(EnumRepresentation::Bool) => return Ok(EnumUnderlying::Bool),
            Some(EnumRepresentation::Integer { size, signed }) => {
                match EnumRepr::from_size(size, signed) {
                    Some(repr) => return Ok(EnumUnderlying::Integer(repr)),
                    None => format!("its underlying type is {size} bytes wide"),
                }
            }
            Some(EnumRepresentation::Character { character, size }) => {
                let character = match character {
                    EnumCharacterType::Char { signed } => {
                        EnumRepr::from_size(size, signed).map(EnumCharacter::Char)
                    }
                    EnumCharacterType::WChar => Some(EnumCharacter::WChar),
                    EnumCharacterType::Char8 => Some(EnumCharacter::Char8),
                    EnumCharacterType::Char16 => Some(EnumCharacter::Char16),
                    EnumCharacterType::Char32 => Some(EnumCharacter::Char32),
                };
                match character {
                    Some(character) => return Ok(EnumUnderlying::Character(character)),
                    None => format!("its underlying type, char, is {size} bytes wide"),
                }
            }
            Some(EnumRepresentation::Unknown) | None => {
                "clang reported no underlying type of known width for it".to_string()
            }
        };
        Err(ConvertErrorWithContext(
            ConvertErrorFromCpp::UnsupportedEnumRepresentation(name.name.clone(), why),
            Some(ErrorContext::new_for_item(name.name.get_final_ident())),
        ))
    }

    /// `const_item`, an enumerator bindgen wrote for an anonymous newtype
    /// enum as `pub const X: _bindgen_ty_N = _bindgen_ty_N(value)`, as a
    /// constant of the enum's integer. An enum nested in a class `A` is
    /// `A__bindgen_ty_N` and its enumerators `A_X`: an enum is told by the
    /// marker, on a type whose name no `Api` can have.
    fn anonymous_enumerator(
        &self,
        ns: &Namespace,
        const_item: &syn::ItemConst,
    ) -> Option<syn::ItemConst> {
        let Type::Path(ty) = &*const_item.ty else {
            return None;
        };
        let enum_ident = &ty.path.segments.last()?.ident;
        let syn::Expr::Call(call) = &*const_item.expr else {
            return None;
        };
        let [value] = call.args.iter().collect::<Vec<_>>()[..] else {
            return None;
        };
        let enum_name = QualifiedName::new(ns, enum_ident.clone().into());
        self.parse_callback_results
            .enum_representation(&enum_name)?;
        let underlying = self
            .enum_underlying(&ApiName::new_from_qualified_name(enum_name))
            .ok()?;
        let (field, wrapped) = underlying.rust_field();
        let value: syn::Expr = if wrapped {
            parse_quote! { #field { 0: #value } }
        } else {
            value.clone()
        };
        let ident = &const_item.ident;
        let attrs = &const_item.attrs;
        Some(parse_quote! {
            #(#attrs)*
            pub const #ident: #field = #value;
        })
    }

    /// Record an enum, or keep a blocked one out.
    fn push_enum(&mut self, name: ApiName, item: EnumDefinition) {
        if self.config.is_on_blocklist(&name.name.to_cpp_name()) {
            self.blocked_enums.insert(name.name);
        } else {
            self.apis.push(UnanalyzedApi::Enum { name, item });
        }
    }

    /// Files a union as refused: autocxx binds a union through the struct
    /// bindgen usually renders one as, and a union with a bitfield member
    /// arrives as a Rust `union` instead. It goes among the mod's other
    /// refusals, under the name bindgen gave it with the C++ one beside, and
    /// still counts as a type a directive may name.
    fn refuse_union_with_bitfield(
        &mut self,
        ns: &Namespace,
        u: &ItemUnion,
        refused: &mut ApiVec<NullPhase>,
    ) {
        self.note_directives_naming_type(ns, &u.ident);
        let name = api_name(ns, u.ident.clone(), self.parse_callback_results);
        let cpp_name = name
            .nested_cpp_spelling()
            .unwrap_or_else(|| name.name.to_cpp_name());
        refused.push(UnanalyzedApi::IgnoredItem {
            name,
            err: ConvertErrorFromCpp::UnionWithBitfield(cpp_name),
            note: Note::Stub(ErrorContext::new_for_item(u.ident.clone().into())),
        });
    }

    fn parse_item(
        &mut self,
        item: &Item,
        mod_converter: &mut ParseForeignMod,
        ns: &Namespace,
        impls: &ImplFacts,
    ) -> Result<(), ConvertErrorWithContext> {
        match item {
            Item::ForeignMod(fm) => {
                mod_converter.convert_foreign_mod_items(&fm.items, &fm.abi);
                Ok(())
            }
            Item::Struct(s) => {
                self.note_directives_naming_type(ns, &s.ident);
                if s.ident.to_string().ends_with("__bindgen_vtable") {
                    return Ok(());
                }
                let bindgen_name = QualifiedName::new(ns, s.ident.clone().into());
                if self
                    .parse_callback_results
                    .enum_representation(&bindgen_name)
                    .is_some()
                {
                    if let Ok(underlying) = self
                        .enum_underlying(&ApiName::new_from_qualified_name(bindgen_name.clone()))
                    {
                        self.newtype_enums.insert(bindgen_name, underlying);
                    }
                }
                // cxx::bridge can't cope with type aliases to generic
                // types at the moment.
                let name = api_name_qualified(ns, s.ident.clone(), self.parse_callback_results)?;
                self.refuse_for_attributes(&name)?;
                if known_types().is_known_substitute_type(&name.name) {
                    // A stand-in from the prelude which replaced nothing
                    // the headers declare.
                    return Ok(());
                }
                // An enum bindgen wrote as a newtype.
                if self
                    .parse_callback_results
                    .enum_representation(&name.name)
                    .is_some()
                {
                    let underlying = self.enum_underlying(&name)?;
                    let item = EnumDefinition {
                        shape: EnumShape::Newtype {
                            item: s.clone().into(),
                            enumerators: impls
                                .constants
                                .get(&s.ident)
                                .map(|consts| consts.iter().cloned().map(Into::into).collect())
                                .unwrap_or_default(),
                            bitfield: impls.bitwise.contains(&s.ident),
                        },
                        underlying,
                        layout: self.parse_callback_results.get_layout(&name.name),
                        aliases: Vec::new(),
                    };
                    self.push_enum(name, item);
                    return Ok(());
                }
                if ns.is_empty() && self.config.is_subclass_holder(&s.ident.to_string()) {
                    // A C++ class of the name a subclass's holder needs, kept
                    // as a note for the subclass to be refused over.
                    return Err(ConvertErrorWithContext(
                        ConvertErrorFromCpp::SubclassNameTaken {
                            subclass: s
                                .ident
                                .to_string()
                                .strip_suffix("Holder")
                                .map_or_else(|| s.ident.to_string(), ToString::to_string),
                            role: "holder",
                            name: s.ident.to_string(),
                        },
                        Some(ErrorContext::new_for_item(s.ident.clone().into())),
                    ));
                }
                let mut err = check_for_fatal_attrs(self.parse_callback_results, &name.name).err();
                let api = if (ns.is_empty() && self.config.is_rust_type(&s.ident))
                    || known_types().is_known_type(&name.name)
                {
                    None
                } else if Self::spot_forward_declaration(&s.fields)
                    || (Self::spot_zero_length_struct(&s.fields) && err.is_some())
                {
                    // Forward declarations are recorded especially because we can't
                    // store them in UniquePtr or similar.
                    // Templated forward declarations don't appear with an _unused field (which is what
                    // we spot in the previous clause) but instead with an _address field.
                    // So, solely in the case where we're storing up an error about such
                    // a templated type, we'll also treat such cases as forward declarations.
                    //
                    // We'll also at this point check for one specific problem with
                    // forward declarations.
                    if err.is_none() && name.cpp_name().is_nested() {
                        err = Some(ConvertErrorWithContext(
                            ConvertErrorFromCpp::ForwardDeclaredNestedType,
                            Some(ErrorContext::new_for_item(s.ident.clone().into())),
                        ));
                    }
                    Some(UnanalyzedApi::ForwardDeclaration { name, err })
                } else {
                    let has_rvalue_reference_fields = Self::spot_rvalue_reference_fields(&s.fields);
                    let layout = self.parse_callback_results.get_layout(&name.name);
                    let mut s = s.clone();
                    s.attrs.extend(flattened_name_note(&name));
                    Some(UnanalyzedApi::Struct {
                        name,
                        details: Box::new(StructDetails {
                            item: s.into(),
                            has_rvalue_reference_fields,
                            layout,
                            assignment_operators: Vec::new(),
                        }),
                        analysis: (),
                    })
                };
                if let Some(api) = api {
                    if !self.config.is_on_blocklist(&api.name().to_cpp_name()) {
                        self.apis.push(api);
                    }
                }
                Ok(())
            }
            Item::Enum(e) => {
                self.note_directives_naming_type(ns, &e.ident);
                let name = api_name_qualified(ns, e.ident.clone(), self.parse_callback_results)?;
                self.refuse_for_attributes(&name)?;
                let item = EnumDefinition {
                    shape: EnumShape::Rust(e.clone().into()),
                    underlying: self.enum_underlying(&name)?,
                    layout: self.parse_callback_results.get_layout(&name.name),
                    aliases: impls.constants.get(&e.ident).cloned().unwrap_or_default(),
                };
                self.push_enum(name, item);
                Ok(())
            }
            // The bitwise operators bindgen implements for a bitfield enum:
            // their methods are not C++ functions.
            Item::Impl(imp) if imp.trait_.is_some() && impls.is_enum_trait_impl(imp) => Ok(()),
            Item::Impl(imp) => {
                // We *mostly* ignore all impl blocks generated by bindgen.
                // Methods also appear in 'extern "C"' blocks which
                // we will convert instead. At that time we'll also construct
                // synthetic impl blocks.
                // We do however record which methods were spotted, since
                // we have no other way of working out which functions are
                // static methods vs plain functions.
                mod_converter.convert_impl_items(imp.clone());
                Ok(())
            }
            Item::Mod(itm) => {
                // The prelude's stand-ins and the inner types they declare are
                // autocxx's own: nothing in their namespace is the user's.
                if ns.is_empty() && itm.ident == crate::known_types::PRELUDE_NAMESPACE {
                    return Ok(());
                }
                if let Some((_, items)) = &itm.content {
                    let new_ns = ns.push(itm.ident.to_string());
                    self.parse_mod_items(Some(items), &new_ns);
                }
                Ok(())
            }
            Item::Use(use_item) => {
                let mut segs = Vec::new();
                let mut tree = &use_item.tree;
                loop {
                    match tree {
                        UseTree::Path(up) => {
                            segs.push(up.ident.clone());
                            tree = &up.tree;
                        }
                        UseTree::Name(un) if un.ident == "root" => break, // we do not add this to any API since we generate equivalent
                        // use statements in our codegen phase.
                        UseTree::Rename(urn) => {
                            let old_id = &urn.ident;
                            let new_id = &urn.rename;
                            // An alias to an enum arrives as a `use` rather
                            // than a `type`, so it is noted here as well -
                            // ahead of the character-type test below, which
                            // goes by the identifier alone.
                            self.note_directives_naming_alias(ns, new_id);
                            // The `use` autocxx itself injects to bind a C++
                            // character type's bindgen-invented name; it is
                            // not a typedef the header declared.
                            if crate::known_types::CXX_CHARACTER_TYPES
                                .iter()
                                .any(|(_, bindgen_name, _)| new_id == bindgen_name)
                            {
                                return Ok(());
                            }
                            let new_tyname = QualifiedName::new(ns, new_id.clone().into());
                            assert!(segs.remove(0) == "self", "Path didn't start with self");
                            assert!(
                                segs.remove(0) == "super",
                                "Path didn't start with self::super"
                            );
                            // This is similar to the path encountered within 'tree'
                            // but without the self::super prefix which is unhelpful
                            // in our output mod, because we prefer relative paths
                            // (we're nested in another mod)
                            let old_path: TypePath = parse_quote! {
                                #(#segs)::* :: #old_id
                            };
                            let old_tyname = QualifiedName::from_type_path(&old_path);
                            if new_tyname == old_tyname {
                                return Err(ConvertErrorWithContext(
                                    ConvertErrorFromCpp::InfinitelyRecursiveTypedef(new_tyname),
                                    Some(ErrorContext::new_for_item(new_id.clone().into())),
                                ));
                            }
                            self.apis.push(UnanalyzedApi::Typedef {
                                name: api_name(ns, new_id.clone(), self.parse_callback_results),
                                item: TypedefKind::Use(Box::new(Type::Path(old_path).into())),
                                old_tyname: Some(old_tyname),
                                analysis: (),
                            });
                            break;
                        }
                        _ => return Ok(()),
                    }
                }
                Ok(())
            }
            Item::Const(const_item) => {
                // Bindgen generates const expressions for nested unnamed enums,
                // but autcxx will refuse to expand those enums, making these consts
                // invalid.
                let mut enum_type_name_valid = true;
                if let Type::Path(p) = &*const_item.ty {
                    if let Some(p) = &p.path.segments.last() {
                        if validate_ident_ok_for_cxx(&p.ident.to_string()).is_err() {
                            enum_type_name_valid = false;
                        }
                    }
                }
                // Not `api_name`, which answers for a type of the same name.
                let name = ApiName::new(ns, const_item.ident.clone().into());
                if let Some(refusal) = self
                    .parse_callback_results
                    .value_attributes(
                        &name.name,
                        self.variable_cpp_names.get(&name.name).map(String::as_str),
                    )
                    .refusal()
                {
                    return Err(ConvertErrorWithContext(
                        ConvertErrorFromCpp::RefusedByAttribute(refusal),
                        Some(ErrorContext::new_for_item(const_item.ident.clone().into())),
                    ));
                }
                let opaque = self.opaque_constants.contains(&name.name);
                for member in static_member_apis(
                    &name.name,
                    &const_item.ty,
                    Some(const_item),
                    opaque.then_some(&ConvertErrorFromCpp::ConstantOfOpaqueType),
                    self.parse_callback_results,
                    |key| self.declared.holds(key),
                ) {
                    self.apis.push(member);
                }
                if opaque {
                    return Err(ConvertErrorWithContext(
                        ConvertErrorFromCpp::ConstantOfOpaqueType,
                        Some(ErrorContext::new_for_item(const_item.ident.clone().into())),
                    ));
                }
                if enum_type_name_valid {
                    self.apis.push(UnanalyzedApi::Const {
                        name,
                        const_item: const_item.clone().into(),
                        written: false,
                        member: None,
                    });
                } else if let Some(const_item) = self.anonymous_enumerator(ns, const_item) {
                    self.apis.push(UnanalyzedApi::Const {
                        name,
                        const_item: const_item.into(),
                        written: true,
                        member: None,
                    });
                }
                Ok(())
            }
            Item::Type(ity) => {
                self.note_directives_naming_alias(ns, &ity.ident);
                // It's known that sometimes bindgen will give us duplicate typedefs with the
                // same name - see test_issue_264.
                self.apis.push(UnanalyzedApi::Typedef {
                    name: api_name(ns, ity.ident.clone(), self.parse_callback_results),
                    item: TypedefKind::Type(Box::new(ity.clone().into())),
                    old_tyname: None,
                    analysis: (),
                });
                Ok(())
            }
            // The trait through which bindgen renders a dependent qualified
            // name. Nothing here needs an `Api` for it: it is emitted with the
            // rest of the bindgen mod, which autocxx copies out verbatim, and
            // what a bound naming it requires of a template argument is read
            // off the bounded type instead - see
            // `conversion::inner_type_traits`. Any other trait is still
            // unexpected.
            Item::Trait(tr) if tr.ident.to_string().starts_with(INNER_TYPE_TRAIT_PREFIX) => Ok(()),
            _ => Err(ConvertErrorWithContext(
                ConvertErrorFromCpp::UnexpectedItemInMod,
                item_ident(item).map(|id| ErrorContext::new_for_item(id.clone().into())),
            )),
        }
    }

    fn spot_forward_declaration(s: &Fields) -> bool {
        Self::spot_field(s, "_unused")
    }

    fn spot_zero_length_struct(s: &Fields) -> bool {
        Self::spot_field(s, "_address")
    }

    fn spot_field(s: &Fields, desired_id: &str) -> bool {
        s.iter()
            .filter_map(|f| f.ident.as_ref())
            .any(|id| id == desired_id)
    }

    fn spot_rvalue_reference_fields(s: &Fields) -> bool {
        s.iter().any(|f| type_is_reference(&f.ty, true))
    }

    /// Notes each function or variable template allowlisted, which bindgen
    /// generates nothing for, under its name where nothing else has it or may
    /// yet be given it. One named other than by identifiers, an operator or a
    /// deduction guide, is not noted.
    fn note_namespace_templates(&mut self) {
        let taken: HashSet<String> = self
            .apis
            .iter()
            .map(|api| api.name().to_cpp_name())
            .collect();
        // An overload's Rust name is its stem and a number, given later.
        let overloaded_stems: HashSet<&str> = taken
            .iter()
            .filter_map(|name| crate::types::dedup_name_stem(name))
            .collect();
        for (cpp_name, kind) in self.parse_callback_results.namespace_templates() {
            if !self.config.is_on_allowlist(cpp_name)
                || taken.contains(cpp_name)
                || overloaded_stems
                    .contains(cpp_name.trim_end_matches(|c: char| c.is_ascii_digit()))
                || !cpp_name
                    .split("::")
                    .all(|segment| syn::parse_str::<Ident>(segment).is_ok())
            {
                continue;
            }
            let name = QualifiedName::new_from_cpp_name(cpp_name);
            if name.validate_ok_for_cxx().is_err() {
                continue;
            }
            let err = match kind {
                NamespaceTemplateKind::Function => ConvertErrorFromCpp::FunctionTemplate,
                NamespaceTemplateKind::Variable => ConvertErrorFromCpp::VariableTemplate,
            };
            self.apis.push(Api::IgnoredItem {
                note: Note::Stub(ErrorContext::new_for_item(name.get_final_ident())),
                name: ApiName::new_from_qualified_name(name),
                err,
            });
        }
    }

    /// Gives each variable or constant whose Rust name is not its C++ one that
    /// C++ name, which directives reach it by: the name the index has for it.
    fn note_variables_cpp_names(&mut self, names: &NameIndex) {
        let with_cpp_name = |name: ApiName| {
            let cpp_name = names
                .entry(
                    &Scope::Values(name.name.get_namespace().clone()),
                    name.name.get_final_item(),
                )
                .and_then(|entry| entry.cpp_name.as_deref())
                .filter(|cpp| *cpp != name.name.get_final_item());
            match cpp_name {
                Some(cpp_name) => ApiName::new_from_qualified_name_and_cpp_name(
                    name.name.clone(),
                    Some(CppOriginalName::of_variable(cpp_name)),
                ),
                None => name,
            }
        };
        let apis = std::mem::replace(&mut self.apis, ApiVec::new());
        self.apis = apis
            .into_iter()
            .map(|api| match api {
                Api::Static {
                    name,
                    cpp_ty,
                    name_is_cpp_name,
                    member: None,
                    reach,
                } => Api::Static {
                    name: with_cpp_name(name),
                    cpp_ty,
                    name_is_cpp_name,
                    member: None,
                    reach,
                },
                Api::Const {
                    name,
                    const_item,
                    written,
                    member: None,
                } => Api::Const {
                    name: with_cpp_name(name),
                    const_item,
                    written,
                    member: None,
                },
                api => api,
            })
            .collect();
    }

    /// Refuse a type an attribute says cannot be bound, as `C++` makes naming
    /// it an error.
    fn refuse_for_attributes(&self, name: &ApiName) -> Result<(), ConvertErrorWithContext> {
        match self
            .parse_callback_results
            .type_attributes(&name.name)
            .refusal()
        {
            Some(refusal) => Err(ConvertErrorWithContext(
                ConvertErrorFromCpp::RefusedByAttribute(refusal),
                Some(ErrorContext::new_for_item(name.name.get_final_ident())),
            )),
            None => Ok(()),
        }
    }

    fn confirm_all_generate_directives_obeyed(&self) -> Result<(), ConvertErrorFromCpp> {
        let mut api_names: HashSet<String> = HashSet::new();
        // Names shared by the overloads which bindgen had to rename apart.
        // An overload's user-visible name is `{stem}{N}`, but which `N` it
        // gets is not decided until function analysis runs the overload
        // tracker - which numbers within a scope and skips the names of
        // real functions, so it need not match bindgen's numbering at all.
        // We therefore can't check a directive naming an overload here;
        // note the stems and defer those directives to
        // `confirm_all_generate_directives_still_obeyed`, which runs once
        // the real names are known.
        let mut overloaded_stems: HashSet<String> = HashSet::new();
        for api in self.apis.iter() {
            let name = api.name().to_cpp_name();
            if let Some(stem) = crate::types::dedup_name_stem(&name) {
                overloaded_stems.insert(stem.to_string());
            }
            // Both spellings of a nested type, so that a directive naming one
            // the way C++ does isn't reported as having matched nothing.
            api_names.extend(api.name_info().cpp_spellings());
            // And an item named after a keyword by the name C++ gives it.
            if let Api::Static { name, .. } | Api::Const { name, .. } = api {
                api_names.extend(name.renamed_cpp_spelling());
            }
            api_names.extend(api.name_info().keyword_cpp_spelling());
        }
        for directive in self.config.must_generate_list() {
            let generate_directive = directive.cpp();
            // A name a namespace-scope `using` makes visible is re-exported
            // from what lookup finds through it, once that is generated.
            let reexported = || {
                self.parse_callback_results
                    .usings()
                    .generated_through_using(generate_directive)
                    .is_some_and(|targets| targets.iter().any(|target| api_names.contains(target)))
            };
            if !api_names.contains(generate_directive)
                && !self.left_out_by_hoist.contains(generate_directive)
                && !names_an_overload(generate_directive, &overloaded_stems)
                && !reexported()
            {
                return Err(match bindgen_spelling(generate_directive) {
                    Some(spelling) => ConvertErrorFromCpp::DidNotGenerateAnythingUnderKeywordName(
                        directive.written().to_string(),
                        spelling,
                    ),
                    None => self.using_behind_directive(directive),
                });
            }
        }
        Ok(())
    }

    /// Why a `generate!` directive which matched nothing did not, where a
    /// namespace-scope `using` brings its name in from elsewhere.
    fn using_behind_directive(&self, spelling: &DirectiveSpelling) -> ConvertErrorFromCpp {
        let (directive, written) = (spelling.cpp(), spelling.written().to_string());
        let quoted = |names: &[String]| {
            names
                .iter()
                .map(|name| format!("'{name}'"))
                .collect::<Vec<_>>()
                .join(" or ")
        };
        match self.parse_callback_results.usings().behind_name(directive) {
            Some(UsingBehindName::Declaration(targets)) => {
                let named = if targets.is_empty() {
                    "the declaration it names".to_string()
                } else {
                    quoted(&targets)
                };
                ConvertErrorFromCpp::DidNotGenerateUsingDeclared(written, named)
            }
            Some(UsingBehindName::Enum(enumeration)) => {
                ConvertErrorFromCpp::DidNotGenerateUsingEnumerator(written, enumeration)
            }
            Some(UsingBehindName::Directive(namespaces)) => {
                let name = directive.rsplit("::").next().unwrap_or_default();
                let instead: Vec<String> = namespaces
                    .iter()
                    .map(|namespace| {
                        CppName::from_text(namespace, ScopeKind::Namespace)
                            .member_of_namespace(name)
                            .written()
                    })
                    .collect();
                ConvertErrorFromCpp::DidNotGenerateThroughUsingDirective(written, quoted(&instead))
            }
            None => ConvertErrorFromCpp::DidNotGenerateAnything(written),
        }
    }
}

/// What the `impl` blocks of one bindgen mod say about the newtype enums in
/// it, keyed by the type's identifier.
#[derive(Default)]
struct ImplFacts {
    /// The associated constants of each type, in the order bindgen wrote them:
    /// a newtype enum's enumerators, aliases included, and a Rust enum's
    /// aliases.
    constants: HashMap<Ident, Vec<Ident>>,
    /// The types bindgen implements the bitwise operators for, which is what
    /// it writes for a bitfield enum.
    bitwise: HashSet<Ident>,
}

impl ImplFacts {
    fn of(items: &[Item]) -> Self {
        let mut facts = Self::default();
        for item in items {
            let Item::Impl(imp) = item else { continue };
            let Some(ty) = Self::self_ident(imp) else {
                continue;
            };
            match &imp.trait_ {
                None => facts.constants.entry(ty.clone()).or_default().extend(
                    imp.items.iter().filter_map(|item| match item {
                        ImplItem::Const(c) => Some(c.ident.clone()),
                        _ => None,
                    }),
                ),
                Some((path, _)) => {
                    if path.segments.last().is_some_and(|seg| seg.ident == "BitOr") {
                        facts.bitwise.insert(ty.clone());
                    }
                }
            }
        }
        facts
    }

    fn self_ident(imp: &syn::ItemImpl) -> Option<&Ident> {
        match &*imp.self_ty {
            Type::Path(typ) => typ.path.segments.last().map(|seg| &seg.ident),
            _ => None,
        }
    }

    /// Whether `imp` is one of the operator impls of a bitfield enum.
    fn is_enum_trait_impl(&self, imp: &syn::ItemImpl) -> bool {
        Self::self_ident(imp).is_some_and(|ty| self.bitwise.contains(ty))
    }
}

/// The identifier of every item bindgen declares, by namespace, which a key
/// made up for an item must not repeat in its namespace.
#[derive(Default)]
pub(crate) struct DeclaredNames(HashMap<Namespace, HashSet<String>>);

impl DeclaredNames {
    fn of(items: &[Item]) -> Self {
        let mut names = Self::default();
        names.add(&Namespace::new(), items);
        names
    }

    fn add(&mut self, ns: &Namespace, items: &[Item]) {
        self.0
            .entry(ns.clone())
            .or_default()
            .extend(declared_idents(items));
        for item in items {
            if let Item::Mod(m) = item {
                if let Some((_, inner)) = &m.content {
                    self.add(&ns.push(m.ident.to_string()), inner);
                }
            }
        }
    }

    /// Whether an item bindgen declares holds `key`.
    pub(crate) fn holds(&self, key: &QualifiedName) -> bool {
        self.0
            .get(key.get_namespace())
            .is_some_and(|names| names.contains(key.get_final_item()))
    }
}

/// The identifier of each item of a mod bindgen generated, functions both
/// as bindgen names them and without the suffix it adds to some.
fn declared_idents(items: &[Item]) -> HashSet<String> {
    let mut declared = HashSet::new();
    for item in items {
        let ident = match item {
            Item::Struct(s) => &s.ident,
            Item::Enum(e) => &e.ident,
            Item::Union(u) => &u.ident,
            Item::Type(t) => &t.ident,
            Item::Const(c) => &c.ident,
            Item::Mod(m) => &m.ident,
            Item::ForeignMod(fm) => {
                for foreign_item in &fm.items {
                    match foreign_item {
                        ForeignItem::Fn(f) => {
                            declared.insert(f.sig.ident.to_string());
                            declared.insert(
                                strip_bindgen_original_suffix_from_ident(&f.sig.ident).to_string(),
                            );
                        }
                        ForeignItem::Static(s) => {
                            declared.insert(s.ident.to_string());
                        }
                        _ => {}
                    }
                }
                continue;
            }
            _ => continue,
        };
        declared.insert(ident.to_string());
    }
    declared
}

/// The names a C++ type spelling writes, `n::Holder` and `Arg` in
/// `n::Holder<Arg>`, other than a member of a specialization.
fn written_names(spelling: &str) -> Vec<&str> {
    let is_name_char = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == ':';
    let mut names = Vec::new();
    let mut start = None;
    let mut previous = ' ';
    for (index, c) in spelling
        .char_indices()
        .chain(std::iter::once((spelling.len(), ' ')))
    {
        match start {
            None if is_name_char(c) => start = Some((index, previous == '>')),
            Some((from, member)) if !is_name_char(c) => {
                let name = &spelling[from..index];
                let first = name.trim_start_matches(':').chars().next();
                if !member && first.is_some_and(|c| c.is_ascii_alphabetic() || c == '_') {
                    names.push(name);
                }
                start = None;
            }
            _ => {}
        }
        if !c.is_whitespace() {
            previous = c;
        }
    }
    names
}

/// `directive` with each namespace bindgen renames written as bindgen names
/// it, where there is one. bindgen appends an underscore to a name which is a
/// Rust keyword or the name of a Rust primitive type, as
/// `BindgenContext::rust_mangle` does, and matches allowlist entries against
/// the renamed path. The last segment is left alone: autocxx refuses an item
/// of such a name whatever the directive says.
/// The names bindgen escapes with a trailing `_`: Rust's keywords, the
/// names of its primitive types and `_`, which C++ allows as an identifier
/// ([lex.name]) and Rust does not. The list is `BindgenContext::rust_mangle`'s.
const BINDGEN_ESCAPED: &[&str] = &[
    "abstract", "alignof", "as", "async", "await", "become", "box", "break", "const", "continue",
    "crate", "do", "dyn", "else", "enum", "extern", "false", "final", "fn", "for", "gen", "if",
    "impl", "in", "let", "loop", "macro", "match", "mod", "move", "mut", "offsetof", "override",
    "priv", "proc", "pub", "pure", "ref", "return", "Self", "self", "sizeof", "static", "struct",
    "super", "trait", "true", "try", "type", "typeof", "unsafe", "unsized", "use", "virtual",
    "where", "while", "yield", "str", "bool", "f32", "f64", "usize", "isize", "u128", "i128",
    "u64", "i64", "u32", "i32", "u16", "i16", "u8", "i8", "_",
];

/// The name C++ gave an identifier bindgen escaped: `type` for `type_`.
pub fn unescaped_keyword(ident: &str) -> Option<String> {
    ident
        .strip_suffix('_')
        .filter(|name| BINDGEN_ESCAPED.contains(name))
        .map(ToString::to_string)
}

/// The name bindgen gives the variable a directive names by its C++ name,
/// where that is a Rust keyword: bindgen allowlists a variable by the escape.
#[must_use]
pub fn escaped_variable_spelling(directive: &str) -> Option<String> {
    let item = directive.rsplit("::").next()?;
    BINDGEN_ESCAPED
        .contains(&item)
        .then(|| format!("{directive}_"))
}

pub(crate) fn bindgen_spelling(directive: &str) -> Option<String> {
    let (namespaces, item) = directive.rsplit_once("::")?;
    let segments: Vec<String> = namespaces
        .split("::")
        .map(|segment| {
            if BINDGEN_ESCAPED.contains(&segment) {
                format!("{segment}_")
            } else {
                segment.to_string()
            }
        })
        .collect();
    let spelling = CppName::in_scopes(ScopeKind::Namespace, segments, item).written();
    (spelling != directive).then_some(spelling)
}

/// Whether `directive` could name one of the overloads of a function whose
/// name is in `overloaded_stems` - that is, whether it's such a name plus a
/// numeric suffix.
///
/// Matched by growing each known stem rather than by trimming digits off
/// the directive, because the stem may itself end in a digit: the
/// overloads of a C++ `foo1` are named `foo11`, `foo12` and so on, and
/// trimming would look for a `foo` which needn't exist.
fn names_an_overload(directive: &str, overloaded_stems: &HashSet<String>) -> bool {
    overloaded_stems.iter().any(|stem| {
        directive
            .strip_prefix(stem.as_str())
            .is_some_and(|suffix| !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()))
    })
}

#[cfg(test)]
mod tests {
    use super::{
        bindgen_spelling, escaped_variable_spelling, names_an_overload, unescaped_keyword,
        written_names,
    };
    use indexmap::set::IndexSet as HashSet;

    #[test]
    fn test_bindgen_spelling_renames_keyword_namespaces() {
        assert_eq!(
            bindgen_spelling("type::Thing").as_deref(),
            Some("type_::Thing")
        );
        assert_eq!(
            bindgen_spelling("a::mod::b::Thing").as_deref(),
            Some("a::mod_::b::Thing")
        );
        assert_eq!(bindgen_spelling("ns::Thing"), None);
        assert_eq!(bindgen_spelling("ns::match"), None);
        assert_eq!(bindgen_spelling("type"), None);
        assert_eq!(bindgen_spelling("_::Thing").as_deref(), Some("__::Thing"));
    }

    /// `_` is escaped as `__`, as a keyword is with its trailing `_`.
    #[test]
    fn test_underscore_is_escaped_like_a_keyword() {
        assert_eq!(escaped_variable_spelling("n::_").as_deref(), Some("n::__"));
        assert_eq!(escaped_variable_spelling("_").as_deref(), Some("__"));
        assert_eq!(escaped_variable_spelling("n::x").as_deref(), None);
        assert_eq!(unescaped_keyword("__").as_deref(), Some("_"));
        assert_eq!(unescaped_keyword("type_").as_deref(), Some("type"));
        assert_eq!(unescaped_keyword("_"), None);
        assert_eq!(unescaped_keyword("x_"), None);
    }

    #[test]
    fn test_names_an_overload() {
        let stems: HashSet<String> = ["daft", "N::kk"]
            .iter()
            .map(std::string::ToString::to_string)
            .collect();
        assert!(names_an_overload("daft3", &stems));
        assert!(names_an_overload("daft42", &stems));
        assert!(names_an_overload("N::kk2", &stems));
        // The bare name of an overloaded function is a real API name, so
        // it never needs deferring.
        assert!(!names_an_overload("daft", &stems));
        // Nor does anything belonging to a function with no overloads.
        assert!(!names_an_overload("norma1", &stems));
        assert!(!names_an_overload("kk2", &stems));
        assert!(!names_an_overload("daft3x", &stems));
    }

    #[test]
    fn test_names_an_overload_of_a_name_ending_in_a_digit() {
        // The overloads of a C++ foo1 are called foo11, foo12... There is
        // no function called foo, so the stem can't be found by trimming
        // digits off the directive.
        let stems: HashSet<String> = std::iter::once(&"foo1")
            .map(std::string::ToString::to_string)
            .collect();
        assert!(names_an_overload("foo11", &stems));
        assert!(names_an_overload("foo12", &stems));
        assert!(!names_an_overload("foo1", &stems));
        assert!(!names_an_overload("foo1x", &stems));
        assert!(!names_an_overload("foo2", &stems));
    }

    #[test]
    fn test_written_names_are_a_template_and_its_arguments() {
        assert_eq!(written_names("n::Token"), ["n::Token"]);
        assert_eq!(
            written_names("n::Holder<const ::m::Arg*, 3>"),
            ["n::Holder", "const", "::m::Arg"]
        );
        assert_eq!(
            written_names("std::map<int, Arg>::value_type"),
            ["std::map", "int", "Arg"]
        );
    }
}
