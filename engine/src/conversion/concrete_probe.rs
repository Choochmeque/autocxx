// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! How a `concrete!` directive, or an `extern_cpp_type!` one naming an
//! instantiation, learns which C++ type its text names: an alias per
//! directive appended to the header bindgen parses, read back as the
//! analysis reads a signature, then removed.

use indexmap::map::IndexMap as HashMap;
use indexmap::set::IndexSet as HashSet;
use quote::ToTokens;
use std::fmt::Write as _;
use syn::{ForeignItem, Item, ItemMod, PathArguments, Type, TypePath};

use super::{
    analysis::{fun::FnPhase, tdef::TypedefPhase},
    api::{Api, HolderSurface},
    apivec::ApiVec,
    convert_error::ConvertErrorFromCpp,
    generated_names,
    parse::{
        identity_of, FunctionSignature, FunctionSignatures, IdentityFacts, InstantiationIdentity,
        WrittenIdentities,
    },
    std_containers::StdContainer,
    std_kinds::StdKind,
};
use crate::known_types::known_types;
use crate::types::{strip_bindgen_original_suffix, Namespace, QualifiedName};
use autocxx_parser::{DirectiveSpelling, IncludeCppConfig};

/// One `concrete!` directive, or `extern_cpp_type!` one naming an
/// instantiation, and the alias which asks about it.
#[derive(Debug, Clone)]
struct Probe {
    alias: String,
    /// The C++ the directive names, as autocxx matches it.
    text: String,
    /// The directive's text as written, for messages.
    written: String,
    /// The chosen name, or the name an import declares the type by: the
    /// final segment of its Rust path.
    name: String,
    imported_from: Option<Import>,
}

impl Probe {
    fn directive(&self) -> DirectiveName {
        DirectiveName {
            text: self.written.clone(),
            name: self.name.clone(),
            imported_from: self.imported_from.clone(),
        }
    }

    const fn is_import(&self) -> bool {
        self.imported_from.is_some()
    }
}

/// The aliases for one block's `concrete!` directives, in the order of
/// their chosen names, then for its `extern_cpp_type!` directives naming an
/// instantiation, in the order of their names, each made per-bridge so that
/// a header is unlikely to declare one too. An import naming anything else,
/// a typedef included, is the import it always was.
pub struct ConcreteProbes(Vec<Probe>);

/// What the probe found a directive's text to name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeOutcome {
    /// An instantiation bindgen marked, every argument read: the directive
    /// names that type, however a signature spells it.
    Resolved,
    /// Anything else the text names: the directive names its text, as it
    /// always has.
    Text,
    /// An alias template's instantiation, which bindgen kept as the alias.
    AliasTemplate,
}

/// Which directive clang refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConcreteProbeFailure {
    /// The headers already declare one of the probe's names.
    NameTaken,
    /// The `index`th directive's text names no type.
    Directive(usize),
}

impl ConcreteProbes {
    pub(crate) fn new(config: &IncludeCppConfig) -> Self {
        let mut directives: Vec<(&DirectiveSpelling, String)> = config
            .concretes
            .iter()
            .map(|(text, name)| (text, name.to_string()))
            .collect();
        directives.sort_by(|a, b| a.1.cmp(&b.1));
        let mut probes: Vec<Probe> = directives
            .into_iter()
            .enumerate()
            .map(|(index, (text, name))| Probe {
                alias: generated_names::per_bridge(
                    config,
                    &format!("autocxx_concrete_probe_{index}"),
                ),
                text: text.cpp().to_string(),
                written: text.written().to_string(),
                name,
                imported_from: None,
            })
            .collect();
        let mut imports: Vec<(&DirectiveSpelling, String, Import)> = config
            .externs
            .iter()
            .filter(|(text, _)| text.cpp().contains('<'))
            .filter_map(|(text, details)| {
                let name = details.rust_path.path.segments.last()?.ident.to_string();
                Some((text, name, Import::of(details)))
            })
            .collect();
        imports.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cpp().cmp(b.0.cpp())));
        probes.extend(
            imports
                .into_iter()
                .enumerate()
                .map(|(index, (text, name, import))| Probe {
                    alias: generated_names::per_bridge(
                        config,
                        &format!("autocxx_import_probe_{index}"),
                    ),
                    text: text.cpp().to_string(),
                    written: text.written().to_string(),
                    name,
                    imported_from: Some(import),
                }),
        );
        Self(probes)
    }

    pub(crate) fn all_aliases(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(|probe| probe.alias.as_str())
    }

    /// The name each directive chose for the `std::function` its text
    /// names, with the signature bindgen marked its alias with.
    pub(crate) fn function_types(
        &self,
        signatures: &FunctionSignatures,
    ) -> Vec<(QualifiedName, FunctionSignature)> {
        self.0
            .iter()
            .filter_map(|probe| {
                signatures
                    .at_typedef(&Namespace::new(), &probe.alias)
                    .map(|signature| {
                        (
                            QualifiedName::new_from_cpp_name(&probe.name),
                            signature.clone(),
                        )
                    })
            })
            .collect()
    }

    pub(crate) fn is_alias(&self, name: &str) -> bool {
        self.all_aliases().any(|alias| alias == name)
    }

    /// The `index`th directive.
    pub(crate) fn directive(&self, index: usize) -> DirectiveName {
        self.0[index].directive()
    }

    /// What to append to the header bindgen parses: one line per directive,
    /// so that a line clang reports an error on names the directive.
    pub(crate) fn probe_text(&self) -> String {
        self.0.iter().fold(String::new(), |mut out, probe| {
            let text = probe.text.replace(['\n', '\r'], " ");
            let _ = writeln!(out, "using {} = {text};", probe.alias);
            out
        })
    }

    /// The names a [`ConcreteProbeFailure::NameTaken`] is about.
    pub(crate) fn describe(&self) -> String {
        self.all_aliases().collect::<Vec<_>>().join(", ")
    }

    /// What a clang error in `diagnostics` on the probe says, given that the
    /// probe text starts on line `first_line` of `file`. The first directive
    /// with an error wins.
    pub(crate) fn failure(
        &self,
        diagnostics: &str,
        file: &str,
        first_line: usize,
    ) -> Option<ConcreteProbeFailure> {
        let mut found: Option<usize> = None;
        for (line, message) in super::iterable_probe::clang_errors_in(diagnostics, file) {
            if line < first_line || line >= first_line + self.0.len() {
                continue;
            }
            if message.contains("redefinition") {
                return Some(ConcreteProbeFailure::NameTaken);
            }
            let index = line - first_line;
            found = Some(found.map_or(index, |earlier| earlier.min(index)));
        }
        found.map(ConcreteProbeFailure::Directive)
    }

    /// What each directive's alias was, read from bindgen's mod before its
    /// markers are resolved.
    pub(crate) fn outcomes(
        &self,
        module: &ItemMod,
        config: &IncludeCppConfig,
    ) -> Vec<ProbeOutcome> {
        let items = root_items(module);
        self.0
            .iter()
            .map(|probe| {
                let Some(target) = items.iter().find_map(|item| match item {
                    Item::Type(alias) if alias.ident == probe.alias => Some(&*alias.ty),
                    _ => None,
                }) else {
                    return ProbeOutcome::Text;
                };
                outcome(target, items, config)
            })
            .collect()
    }

    /// Removes the probe from the bindgen mod, which is otherwise emitted
    /// verbatim.
    pub(crate) fn strip_from_bindgen_mod(&self, module: &mut ItemMod) {
        if self.0.is_empty() {
            return;
        }
        if let Some((_, items)) = module.content.as_mut() {
            for item in items.iter_mut() {
                if let Item::Mod(root) = item {
                    if root.ident == "root" {
                        if let Some((_, items)) = root.content.as_mut() {
                            items.retain(|item| {
                                !matches!(item, Item::Type(alias) if self.is_alias(&alias.ident.to_string()))
                            });
                        }
                    }
                }
            }
        }
    }

    /// The name each resolved directive gives the type it names, by that
    /// type's identity, read from the aliases as the analysis receives them:
    /// a `concrete!` directive's, then an import's, which is the name of the
    /// type the import declares.
    pub(crate) fn names(
        &self,
        outcomes: &[ProbeOutcome],
        analysis_items: &[Item],
        written: &WrittenIdentities,
    ) -> Result<ProbedNames, ConvertErrorFromCpp> {
        let items = root_items_of(analysis_items);
        let facts = ItemFacts {
            written,
            aliases: plain_aliases(items),
        };
        let mut names: HashMap<InstantiationIdentity, DirectiveName> = HashMap::new();
        let mut imports: HashMap<InstantiationIdentity, DirectiveName> = HashMap::new();
        let probed = self.0.iter().zip(outcomes).map(|(probe, outcome)| {
            let target = items.iter().find_map(|item| match item {
                Item::Type(alias) if alias.ident == probe.alias => Some((*alias.ty).clone()),
                _ => None,
            });
            (probe.directive(), outcome, target)
        });
        for (directive, outcome, target) in probed {
            match (outcome, directive.is_import()) {
                (ProbeOutcome::Resolved, _) => {}
                (ProbeOutcome::Text, false) => continue,
                (ProbeOutcome::AliasTemplate, false) => {
                    return Err(ConvertErrorFromCpp::ConcreteDirectiveForAliasTemplate {
                        text: directive.text,
                        name: directive.name,
                    })
                }
                (_, true) => {
                    return Err(ConvertErrorFromCpp::ImportedTypeUnidentified(
                        directive.describe(),
                    ))
                }
            }
            let Some(target) = target else {
                if directive.is_import() {
                    return Err(ConvertErrorFromCpp::ImportedTypeUnidentified(
                        directive.describe(),
                    ));
                }
                continue;
            };
            let identity = identity_of(&target, &facts);
            log::info!("{} names {identity:?}", directive.describe());
            if let Some(earlier) = names.get(&identity).or_else(|| imports.get(&identity)) {
                return Err(ConvertErrorFromCpp::ConcreteDirectivesForOneType {
                    first: earlier.describe(),
                    second: directive.describe(),
                });
            }
            if directive.is_import() {
                if let Some(other) = names
                    .values()
                    .chain(imports.values())
                    .find(|other| other.name == directive.name)
                {
                    return Err(ConvertErrorFromCpp::TwoTypesOneName {
                        first: other.describe(),
                        second: directive.describe(),
                        name: directive.name,
                    });
                }
                imports.insert(identity, directive);
            } else {
                names.insert(identity, directive);
            }
        }
        Ok(ProbedNames {
            names,
            imports,
            adopted: Vec::new(),
        })
    }

    /// The text of each `concrete!` directive which names its text.
    pub(crate) fn text_directives(&self, outcomes: &[ProbeOutcome]) -> HashSet<String> {
        self.0
            .iter()
            .zip(outcomes)
            .filter(|(probe, outcome)| **outcome == ProbeOutcome::Text && !probe.is_import())
            .map(|(probe, _)| probe.text.clone())
            .collect()
    }

    /// Takes out of `items` every alias but those of resolved `concrete!`
    /// directives, which the analysis converts as it would a signature. An
    /// import makes nothing of its own.
    pub(crate) fn keep_resolved_aliases(&self, outcomes: &[ProbeOutcome], items: &mut [Item]) {
        let unresolved: Vec<&str> = self
            .0
            .iter()
            .zip(outcomes)
            .filter(|(probe, outcome)| **outcome != ProbeOutcome::Resolved || probe.is_import())
            .map(|(probe, _)| probe.alias.as_str())
            .collect();
        if unresolved.is_empty() {
            return;
        }
        for item in items.iter_mut() {
            if let Item::Mod(root) = item {
                if root.ident == "root" {
                    if let Some((_, items)) = root.content.as_mut() {
                        items.retain(|item| {
                            !matches!(item, Item::Type(alias) if unresolved.contains(&alias.ident.to_string().as_str()))
                        });
                    }
                }
            }
        }
    }

    /// Refuses a chosen name the headers already use, unless for a typedef of
    /// the very type: the directive's type takes the typedef's place, under
    /// the same name. The name an import declares a type by may likewise be a
    /// typedef of it.
    pub(crate) fn confirm_names_free(
        &self,
        probed: &mut ProbedNames,
        analysis_items: &[Item],
        written: &WrittenIdentities,
    ) -> Result<(), ConvertErrorFromCpp> {
        let items = root_items_of(analysis_items);
        let facts = ItemFacts {
            written,
            aliases: plain_aliases(items),
        };
        for probe in self.0.iter().filter(|probe| probe.is_import()) {
            let Some(item) = header_item_named(items, &probe.name, self) else {
                continue;
            };
            let identity = probed
                .imports
                .iter()
                .find(|(_, imported)| imported.name == probe.name)
                .map(|(identity, _)| identity);
            if let (Item::Type(alias), Some(identity)) = (item, identity) {
                if identity_of(&alias.ty, &facts) == *identity {
                    continue;
                }
            }
            return Err(ConvertErrorFromCpp::ImportedNameTaken {
                directive: probe.directive().describe(),
                name: probe.name.clone(),
                what: HeaderItem::of(item).with_article(),
            });
        }
        for probe in self.0.iter().filter(|probe| !probe.is_import()) {
            let directive = probe.directive();
            if let Some(item) = header_item_named(items, &probe.name, self) {
                let identity = probed
                    .names
                    .iter()
                    .find(|(_, named)| named.name == probe.name)
                    .map(|(identity, _)| identity.clone());
                if let (Item::Type(alias), Some(identity)) = (item, identity) {
                    if identity_of(&alias.ty, &facts) == identity {
                        probed.adopted.push(probe.name.clone());
                        continue;
                    }
                }
                return Err(ConvertErrorFromCpp::ConcreteNameTaken {
                    directive: directive.describe(),
                    name: probe.name.clone(),
                    what: HeaderItem::of(item).with_article(),
                });
            }
        }
        Ok(())
    }

    /// Checks that each directive `names` holds made its type, and takes the
    /// aliases out of `apis`.
    pub(crate) fn settle(
        &self,
        apis: ApiVec<TypedefPhase>,
        names: &ConcreteNames,
    ) -> Result<ApiVec<TypedefPhase>, ConvertErrorFromCpp> {
        if self.0.is_empty() {
            return Ok(apis);
        }
        for probe in &self.0 {
            if !names.names.values().any(|named| named.name == probe.name) {
                continue;
            }
            let made = apis.iter().any(|api| {
                matches!(api, Api::ConcreteType { .. })
                    && api.name().get_namespace().is_empty()
                    && api.name().get_final_item() == probe.name
            });
            if made {
                continue;
            }
            let alias = QualifiedName::new_from_cpp_name(&probe.alias);
            let why = match apis.iter().find(|api| api.name() == &alias) {
                Some(Api::OpaqueTypedef {
                    reason: Some(reason),
                    ..
                }) => reason.reason.to_string(),
                Some(Api::IgnoredItem { err, .. }) => err.to_string(),
                _ => "it is not a type autocxx binds".into(),
            };
            return Err(ConvertErrorFromCpp::ConcreteDirectiveNotBound {
                text: probe.written.clone(),
                name: probe.name.clone(),
                why,
            });
        }
        Ok(apis
            .into_iter()
            .filter(|api| {
                let name = api.name();
                !(name.get_namespace().is_empty() && self.is_alias(name.get_final_item()))
            })
            .collect())
    }

    /// Refuses an iterator autocxx generates beside a type a directive names
    /// where something else has its name: an item the headers declare or
    /// another directive's type. `ranges` are what `iterable!` iterates.
    pub(crate) fn confirm_companions_free(
        &self,
        apis: &ApiVec<FnPhase>,
        ranges: &[QualifiedName],
    ) -> Result<(), ConvertErrorFromCpp> {
        for probe in &self.0 {
            let Some(api) = apis.iter().find(|api| {
                matches!(api, Api::ConcreteType { .. })
                    && api.name().get_namespace().is_empty()
                    && api.name().get_final_item() == probe.name
            }) else {
                continue;
            };
            let iterates = match api {
                Api::ConcreteType {
                    holder_surface: Some(HolderSurface::Map { .. }),
                    ..
                } => true,
                Api::ConcreteType {
                    std_container: Some(facts),
                    ..
                } => facts.container != StdContainer::Pair,
                _ => ranges.contains(api.name()),
            };
            if !iterates {
                continue;
            }
            for role in ["iterator", "get_all_iterator"] {
                let companion = generated_names::holder_companion(&probe.name, role);
                let Some(holder) = apis.iter().find(|other| {
                    other.name().get_namespace().is_empty()
                        && other.name().get_final_item() == companion
                }) else {
                    continue;
                };
                let by = self
                    .0
                    .iter()
                    .find(|other| other.name == companion)
                    .map_or_else(
                        || format!("the {} the headers declare", api_noun(holder)),
                        |other| other.directive().describe(),
                    );
                return Err(ConvertErrorFromCpp::ConcreteCompanionTaken {
                    directive: probe.directive().describe(),
                    name: probe.name.clone(),
                    companion,
                    by,
                });
            }
        }
        Ok(())
    }
}

/// What kind of thing `api` is, for a message.
const fn api_noun(api: &Api<FnPhase>) -> &'static str {
    match api {
        Api::Struct { .. } | Api::ForwardDeclaration { .. } => "class",
        Api::Enum { .. } => "enum",
        Api::Typedef { .. } | Api::OpaqueTypedef { .. } => "typedef",
        Api::Function { .. } => "function",
        Api::Const { .. } => "constant",
        Api::Static { .. } => "variable",
        _ => "item",
    }
}

/// The directives which resolved, by the identity of the type each names.
#[derive(Debug, Default)]
pub struct ProbedNames {
    names: HashMap<InstantiationIdentity, DirectiveName>,
    imports: HashMap<InstantiationIdentity, DirectiveName>,
    /// The chosen names the headers give the very type in a typedef.
    adopted: Vec<String>,
}

impl ProbedNames {
    /// Takes out of `items` each typedef a directive's type replaces.
    pub(crate) fn drop_adopted_typedefs(&self, items: &mut [Item]) {
        if self.adopted.is_empty() {
            return;
        }
        for item in items.iter_mut() {
            if let Item::Mod(root) = item {
                if root.ident == "root" {
                    if let Some((_, items)) = root.content.as_mut() {
                        items.retain(|item| {
                            !matches!(item, Item::Type(alias) if self.adopted.iter().any(|name| alias.ident == name))
                        });
                    }
                }
            }
        }
    }
}

/// What the type converter reads to give a type the name a `concrete!`
/// directive chose for it, or to reach the type an `extern_cpp_type!`
/// directive imports instead: the identity of each instantiation the analysis
/// receives written back, and the directive naming each identity.
#[derive(Debug, Default)]
pub struct ConcreteNames {
    written: WrittenIdentities,
    names: HashMap<InstantiationIdentity, DirectiveName>,
    imports: HashMap<InstantiationIdentity, QualifiedName>,
    /// Every name a directive chose or an import declares, which autocxx
    /// gives nothing else.
    chosen: Vec<String>,
}

impl ConcreteNames {
    pub(crate) fn new(
        written: WrittenIdentities,
        probed: ProbedNames,
        config: &IncludeCppConfig,
    ) -> Self {
        let imports: HashMap<InstantiationIdentity, QualifiedName> = probed
            .imports
            .into_iter()
            .map(|(identity, import)| (identity, QualifiedName::new_from_cpp_name(&import.name)))
            .collect();
        let chosen = config
            .concretes
            .values()
            .map(ToString::to_string)
            .chain(
                imports
                    .values()
                    .filter(|name| name.get_namespace().is_empty())
                    .map(|name| name.get_final_item().to_string()),
            )
            .collect();
        Self {
            written,
            names: probed.names,
            imports,
            chosen,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.names.is_empty() && self.imports.is_empty()
    }

    /// The type an import declares the instantiation `identity` as.
    pub(crate) fn import_of(&self, identity: &InstantiationIdentity) -> Option<&QualifiedName> {
        self.imports.get(identity)
    }

    /// Whether `name` is a type an import declares as an instantiation.
    pub(crate) fn is_imported(&self, name: &QualifiedName) -> bool {
        self.imports.values().any(|imported| imported == name)
    }

    pub(crate) const fn written(&self) -> &WrittenIdentities {
        &self.written
    }

    /// Whether `name` is one a directive chose, whichever type it names.
    pub(crate) fn is_chosen(&self, name: &str) -> bool {
        self.chosen.iter().any(|chosen| chosen == name)
    }

    pub(crate) fn directive_for(&self, identity: &InstantiationIdentity) -> Option<&DirectiveName> {
        self.names.get(identity)
    }
}

/// Where an `extern_cpp_type!` or `extern_cpp_opaque_type!` directive takes
/// its type from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    /// The Rust path, as a user writes it.
    pub(crate) path: String,
    pub(crate) opaque: bool,
}

impl Import {
    fn of(details: &autocxx_parser::ExternCppType) -> Self {
        Self {
            path: details
                .rust_path
                .to_token_stream()
                .to_string()
                .replace(' ', ""),
            opaque: details.opaque,
        }
    }

    const fn directive(&self) -> &'static str {
        if self.opaque {
            "extern_cpp_opaque_type"
        } else {
            "extern_cpp_type"
        }
    }
}

/// A `concrete!`, `extern_cpp_type!` or `extern_cpp_opaque_type!` directive,
/// for messages and for the name it gives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectiveName {
    pub(crate) text: String,
    pub(crate) name: String,
    pub(crate) imported_from: Option<Import>,
}

impl DirectiveName {
    pub(crate) fn describe(&self) -> String {
        match &self.imported_from {
            Some(import) => format!(
                "{}!(\"{}\", {})",
                import.directive(),
                self.text,
                import.path
            ),
            None => format!("concrete!(\"{}\", {})", self.text, self.name),
        }
    }

    pub(crate) const fn is_import(&self) -> bool {
        self.imported_from.is_some()
    }
}

/// The item at the root of the bindgen mod named `name`, other than a probe's.
fn header_item_named<'a>(
    items: &'a [Item],
    name: &str,
    probes: &ConcreteProbes,
) -> Option<&'a Item> {
    items.iter().find(|item| match item {
        Item::Type(alias) => alias.ident == name && !probes.is_alias(&alias.ident.to_string()),
        Item::Struct(s) => s.ident == name,
        Item::Union(u) => u.ident == name,
        Item::Enum(e) => e.ident == name,
        Item::Mod(m) => m.ident == name,
        Item::Const(c) => c.ident == name,
        Item::Static(s) => s.ident == name,
        Item::Fn(f) => f.sig.ident == name,
        Item::ForeignMod(foreign) => foreign.items.iter().any(|item| match item {
            ForeignItem::Fn(f) => strip_bindgen_original_suffix(&f.sig.ident.to_string()) == name,
            ForeignItem::Static(s) => s.ident == name,
            _ => false,
        }),
        _ => false,
    })
}

/// What kind of thing a header item which has a name is, for a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeaderItem {
    Typedef,
    Class,
    Enum,
    /// bindgen writes an enum's constants in a module of their own as well.
    NamespaceOrEnum,
    Constant,
    Variable,
    FunctionOrVariable,
    Other,
}

impl HeaderItem {
    /// An enum bindgen wrote as a newtype struct reads as a class: this goes by
    /// the item's syntax alone.
    const fn of(item: &Item) -> Self {
        match item {
            Item::Type(_) => Self::Typedef,
            Item::Struct(_) | Item::Union(_) => Self::Class,
            Item::Enum(_) => Self::Enum,
            Item::Mod(_) => Self::NamespaceOrEnum,
            Item::Const(_) => Self::Constant,
            Item::Static(_) => Self::Variable,
            Item::ForeignMod(_) | Item::Fn(_) => Self::FunctionOrVariable,
            _ => Self::Other,
        }
    }

    const fn with_article(self) -> &'static str {
        match self {
            Self::Typedef => "a typedef",
            Self::Class => "a class",
            Self::Enum => "an enum",
            Self::NamespaceOrEnum => "a namespace or an enum",
            Self::Constant => "a constant",
            Self::Variable => "a variable",
            Self::FunctionOrVariable => "a function or a variable",
            Self::Other => "an item",
        }
    }
}

fn root_items(module: &ItemMod) -> &[Item] {
    module
        .content
        .as_ref()
        .map(|(_, items)| root_items_of(items))
        .unwrap_or_default()
}

fn root_items_of(items: &[Item]) -> &[Item] {
    items
        .iter()
        .find_map(|item| match item {
            Item::Mod(m) if m.ident == "root" => {
                m.content.as_ref().map(|(_, items)| items.as_slice())
            }
            _ => None,
        })
        .unwrap_or_default()
}

const MARKER: &str = "__bindgen_marker_Specialization";
const DIFFER: &str = "__bindgen_marker_WrittenArgumentsDiffer";

/// The single-segment marker `name` wrapping `typ`'s argument, if it is one.
fn marker_argument<'a>(typ: &'a TypePath, name: &str) -> Option<&'a Type> {
    let segment = (typ.qself.is_none() && typ.path.segments.len() == 1)
        .then(|| typ.path.segments.first())
        .flatten()?;
    if segment.ident != name {
        return None;
    }
    match &segment.arguments {
        PathArguments::AngleBracketed(args) => args.args.iter().find_map(|arg| match arg {
            syn::GenericArgument::Type(ty) => Some(ty),
            _ => None,
        }),
        _ => None,
    }
}

/// See [`ConcreteProbes::outcomes`]. A marked instantiation is resolved unless
/// another route binds its template: a type autocxx knows, such as
/// `std::vector`, or a `smart_pointer!` template's holder.
fn outcome(target: &Type, items: &[Item], config: &IncludeCppConfig) -> ProbeOutcome {
    let target = through_aliases(target, items);
    let Type::Path(typ) = target else {
        return ProbeOutcome::Text;
    };
    let typ = match marker_argument(typ, DIFFER) {
        Some(Type::Path(inner)) => inner,
        _ => typ,
    };
    let written = match marker_argument(typ, MARKER) {
        Some(Type::Path(written)) => written,
        Some(_) => return ProbeOutcome::Text,
        None => {
            let has_arguments = matches!(
                typ.path.segments.last().map(|s| &s.arguments),
                Some(PathArguments::AngleBracketed(_))
            );
            return if has_arguments && names_an_alias_template(typ, items) {
                ProbeOutcome::AliasTemplate
            } else {
                ProbeOutcome::Text
            };
        }
    };
    if written
        .path
        .segments
        .first()
        .is_none_or(|s| s.ident != "root")
    {
        return ProbeOutcome::Text;
    }
    let template = QualifiedName::from_type_path(written);
    let known = known_types();
    if known.is_known_type(&template)
        || matches!(
            StdKind::within_std(&template),
            Some(StdKind::BasicString | StdKind::BasicStringView)
        )
        || config.is_smart_pointer_template(&template.to_cpp_name())
    {
        return ProbeOutcome::Text;
    }
    ProbeOutcome::Resolved
}

/// `ty` with every alias the bindgen mod declares followed to its target.
fn through_aliases<'a>(mut ty: &'a Type, items: &'a [Item]) -> &'a Type {
    let mut seen = HashSet::new();
    while let Type::Path(typ) = ty {
        let plain = !matches!(
            typ.path.segments.last().map(|s| &s.arguments),
            Some(PathArguments::AngleBracketed(_))
        );
        let Some(target) =
            plain
                .then(|| item_at(typ, items))
                .flatten()
                .and_then(|item| match item {
                    Item::Type(alias) if alias.generics.params.is_empty() => Some(&*alias.ty),
                    _ => None,
                })
        else {
            break;
        };
        if !seen.insert(QualifiedName::from_type_path(typ)) {
            break;
        }
        ty = target;
    }
    ty
}

/// The item of the bindgen mod the path `typ` names, a namespace at a time.
fn item_at<'a>(typ: &TypePath, items: &'a [Item]) -> Option<&'a Item> {
    if typ.qself.is_some() || typ.path.segments.first().is_none_or(|s| s.ident != "root") {
        return None;
    }
    let segments: Vec<String> = typ
        .path
        .segments
        .iter()
        .skip(1)
        .map(|s| s.ident.to_string())
        .collect();
    let (last, namespaces) = segments.split_last()?;
    let mut items = items;
    for namespace in namespaces {
        items = items.iter().find_map(|item| match item {
            Item::Mod(m) if m.ident == namespace => m.content.as_ref().map(|(_, i)| i.as_slice()),
            _ => None,
        })?;
    }
    items.iter().find(|item| match item {
        Item::Type(alias) => alias.ident == last,
        Item::Struct(s) => s.ident == last,
        _ => false,
    })
}

/// Every alias the bindgen mod declares which takes no parameters, by name,
/// with its target.
fn plain_aliases(items: &[Item]) -> HashMap<QualifiedName, Type> {
    fn collect(items: &[Item], ns: &Namespace, out: &mut HashMap<QualifiedName, Type>) {
        for item in items {
            match item {
                Item::Type(alias) if alias.generics.params.is_empty() => {
                    out.insert(
                        QualifiedName::new(ns, alias.ident.clone().into()),
                        (*alias.ty).clone(),
                    );
                }
                Item::Mod(m) => {
                    if let Some((_, inner)) = &m.content {
                        collect(inner, &ns.push(m.ident.to_string()), out);
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = HashMap::new();
    collect(items, &Namespace::new(), &mut out);
    out
}

/// What [`identity_of`] reads of the analysis items: the recorded identities
/// and every alias.
struct ItemFacts<'a> {
    written: &'a WrittenIdentities,
    aliases: HashMap<QualifiedName, Type>,
}

impl IdentityFacts for ItemFacts<'_> {
    fn written(&self) -> &WrittenIdentities {
        self.written
    }
    fn alias_target(&self, name: &QualifiedName) -> Option<&Type> {
        self.aliases.get(name)
    }
}

/// Whether the template `typ` applies is a generic alias in the bindgen mod.
fn names_an_alias_template(typ: &TypePath, items: &[Item]) -> bool {
    let segments: Vec<String> = typ
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect();
    let Some((last, namespaces)) = segments.split_last() else {
        return false;
    };
    let mut items = items;
    for namespace in namespaces.iter().skip_while(|s| *s == "root") {
        let Some(inner) = items.iter().find_map(|item| match item {
            Item::Mod(m) if m.ident == namespace => m.content.as_ref().map(|(_, i)| i.as_slice()),
            _ => None,
        }) else {
            return false;
        };
        items = inner;
    }
    items.iter().any(|item| {
        matches!(item, Item::Type(alias) if alias.ident == last && !alias.generics.params.is_empty())
    })
}

#[cfg(test)]
mod tests {
    use super::{ConcreteProbeFailure, ConcreteProbes, ProbeOutcome};
    use autocxx_parser::IncludeCppConfig;
    use syn::{parse_quote, ItemMod};

    fn probes() -> (IncludeCppConfig, ConcreteProbes) {
        let config: IncludeCppConfig = parse_quote! {
            concrete!("std::set<Item>", B)
            concrete!("Interval<int>", A)
        };
        let probes = ConcreteProbes::new(&config);
        (config, probes)
    }

    #[test]
    fn one_line_per_directive_in_name_order() {
        let (_, probes) = probes();
        let text = probes.probe_text();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(
            lines[0].starts_with("using autocxx_concrete_probe_0_0x"),
            "{}",
            lines[0]
        );
        assert!(lines[0].ends_with(" = Interval<int>;"), "{}", lines[0]);
        assert!(lines[1].ends_with(" = std::set<Item>;"), "{}", lines[1]);
        assert_eq!(
            probes.directive(1).describe(),
            "concrete!(\"std::set<Item>\", B)"
        );
    }

    #[test]
    fn a_multiline_directive_is_one_line() {
        let config: IncludeCppConfig = parse_quote! {
            concrete!("Bin<\nint\r\n>", A)
            concrete!("Nowhere<int>", B)
        };
        let text = ConcreteProbes::new(&config).probe_text();
        assert_eq!(text.lines().count(), 2, "{text}");
    }

    #[test]
    fn errors_map_to_directives() {
        let (_, probes) = probes();
        let first = 40;
        let failed = |d: &str| probes.failure(d, "example.hpp", first);
        assert_eq!(failed("example.hpp:3:1: error: unrelated\n"), None);
        assert_eq!(
            failed("/a/example.hpp:41:30: error: unknown type name 'Nope'\nexample.hpp:40:9: warning: w\n"),
            Some(ConcreteProbeFailure::Directive(1))
        );
        assert_eq!(failed("example.hpp:42:1: error: x\n"), None);
        assert_eq!(
            failed("example.hpp:40:7: error: redefinition of 'autocxx_concrete_probe_0_0x1'\n"),
            Some(ConcreteProbeFailure::NameTaken)
        );
    }

    /// An import of an instantiation is probed after every `concrete!`
    /// directive, and describes itself by its Rust path.
    #[test]
    fn imports_are_probed_after_concrete_directives() {
        let config: IncludeCppConfig = parse_quote! {
            extern_cpp_type!("std::set<Item>", crate::ffi::ItemSet)
            extern_cpp_type!("Widget", crate::w::Widget)
            concrete!("Interval<int>", A)
        };
        let probes = ConcreteProbes::new(&config);
        let text = probes.probe_text();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        assert!(lines[0].ends_with(" = Interval<int>;"), "{}", lines[0]);
        assert!(
            lines[1].starts_with("using autocxx_import_probe_0_0x"),
            "{}",
            lines[1]
        );
        assert!(lines[1].ends_with(" = std::set<Item>;"), "{}", lines[1]);
        assert_eq!(
            probes.directive(1).describe(),
            "extern_cpp_type!(\"std::set<Item>\", crate::ffi::ItemSet)"
        );
        assert_eq!(
            probes.directive(0).describe(),
            "concrete!(\"Interval<int>\", A)"
        );
    }

    /// Only an import whose text names an instantiation is probed: one
    /// naming a class or a typedef is the import it always was.
    #[test]
    fn only_instantiation_imports_are_probed() {
        let config: IncludeCppConfig = parse_quote! {
            extern_cpp_type!("ns::IntInterval", crate::ffi::IntInterval)
            extern_cpp_opaque_type!("Interval<int>", crate::ffi::Other)
        };
        let probes = ConcreteProbes::new(&config);
        assert_eq!(probes.probe_text().lines().count(), 1);
        assert_eq!(
            probes.directive(0).describe(),
            "extern_cpp_opaque_type!(\"Interval<int>\", crate::ffi::Other)"
        );
    }

    #[test]
    fn outcomes_follow_the_marker() {
        let config: IncludeCppConfig = parse_quote! {
            concrete!("A<int>", A)
            concrete!("Outer<int>::Inner", B)
            concrete!("Fwd<Opaque>", C)
            concrete!("Vec<int>", D)
            concrete!("std::vector<int>", E)
            concrete!("ns::J", F)
        };
        let probes = ConcreteProbes::new(&config);
        let alias =
            |index: usize| syn::Ident::new(&probes.0[index].alias, proc_macro2::Span::call_site());
        let (a, b, c, d, e, f) = (alias(0), alias(1), alias(2), alias(3), alias(4), alias(5));
        let module: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    pub type Vec<T> = root::std::vector<T>;
                    pub type #a = __bindgen_marker_Specialization<root::A<::std::os::raw::c_int>, (__bindgen_marker_CppName<::std::os::raw::c_int, "int">,)>;
                    pub type #b = root::Outer_Inner;
                    pub type #c = root::Fwd<root::Opaque>;
                    pub type #d = root::Vec<::std::os::raw::c_int>;
                    pub type #e = __bindgen_marker_Specialization<root::std::vector<::std::os::raw::c_int>, (__bindgen_marker_CppName<::std::os::raw::c_int, "int">,)>;
                    pub type I = __bindgen_marker_Specialization<root::A<::std::os::raw::c_int>, (__bindgen_marker_CppName<::std::os::raw::c_int, "int">,)>;
                    pub mod ns { pub type J = root::I; }
                    pub type #f = root::ns::J;
                }
            }
        };
        assert_eq!(
            probes.outcomes(&module, &config),
            [
                ProbeOutcome::Resolved,
                ProbeOutcome::Text,
                ProbeOutcome::Text,
                ProbeOutcome::AliasTemplate,
                ProbeOutcome::Text,
                ProbeOutcome::Resolved,
            ]
        );
    }
}
