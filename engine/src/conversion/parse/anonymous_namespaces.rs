// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! What anonymous namespaces declare, moved into the enclosing scope.
//!
//! bindgen emits an anonymous namespace as a module named after an internal
//! id, which no directive or C++ spelling can name. C++ finds what one
//! declares by the name of the enclosing scope, so its items are spliced into
//! the module of that scope, where the module was, and every path naming the
//! module drops it. This runs before anything else reads bindgen's output.
//!
//! An item is dropped instead where C++ cannot name it from the enclosing
//! scope: where that scope, or a second anonymous namespace hoisted into it,
//! declares the same name, and where it names an item dropped for that reason.

use crate::conversion::{CppName, ScopeKind};
use indexmap::IndexMap as HashMap;
use indexmap::IndexSet as HashSet;
use syn::{
    parse_quote,
    visit_mut::{self, VisitMut},
    Attribute, Expr, ExprLit, ForeignItem, GenericArgument, Item, ItemMod, ItemUse, Lit, LitStr,
    Meta, Path, Type, UseTree, Visibility,
};

use itertools::Itertools;

use crate::vendored_bindgen::callbacks::{DeclaredName, DeclaredNameKind};

use super::parse_bindgen::unescaped_keyword;

use crate::{
    conversion::ConvertErrorFromCpp,
    parse_callbacks::{BindgenBase, ParseCallbackResults},
    types::{
        make_ident, spelled_without_anonymous_namespaces, AnonymousNamespaces, Namespace,
        QualifiedName,
    },
};

/// Carries a constant's C++ name across the hoist; never left in the output.
const CPP_NAME_TAG: &str = "autocxx_hoisted_constant_cpp_name";

/// The C++ name of each constant bindgen emitted, by the scope and name it
/// has once anonymous namespaces are hoisted, in the order of the items.
#[derive(Default, Debug)]
pub struct ConstantCppNames(HashMap<(Namespace, String), Vec<Option<String>>>);

impl ConstantCppNames {
    /// The C++ name of the `nth` constant emitted as `ident` in `ns`.
    #[must_use]
    pub fn get(&self, ns: &Namespace, ident: &str, nth: usize) -> Option<&str> {
        self.0
            .get(&(ns.clone(), ident.to_string()))?
            .get(nth)?
            .as_deref()
    }
}

/// What the hoist found.
#[derive(Default)]
pub struct Hoisted {
    pub constant_cpp_names: ConstantCppNames,
    /// What it left out, each with its reason.
    pub unbound: Vec<Unbound>,
}

/// Hoists the items of every anonymous namespace module in `bindgen_mod`
/// into its enclosing module.
pub fn hoist_anonymous_namespaces(
    bindgen_mod: &mut ItemMod,
    results: &ParseCallbackResults,
) -> Hoisted {
    hoist_with(
        bindgen_mod,
        &Facts {
            anonymous: results.anonymous_namespaces(),
            constants: &|ns, ident| {
                results
                    .constant_cpp_names(ns, ident)
                    .into_iter()
                    .map(ToString::to_string)
                    .collect()
            },
            declared: &|ns| results.declared_names(ns).to_vec(),
            bases: &|path| results.bindgen_bases(path).to_vec(),
        },
    )
}

/// What bindgen reported which the hoist reads, each by bindgen's paths.
struct Facts<'a> {
    anonymous: &'a AnonymousNamespaces,
    /// The C++ names of the constants bindgen emitted in one module under one
    /// name, in the order it emitted them.
    constants: &'a dyn Fn(&Namespace, &str) -> Vec<String>,
    /// Every name a module holding an anonymous namespace declares.
    declared: &'a dyn Fn(&Namespace) -> Vec<DeclaredName>,
    /// The bases of a class.
    bases: &'a dyn Fn(&Namespace) -> Vec<BindgenBase>,
}

fn hoist_with(bindgen_mod: &mut ItemMod, facts: &Facts<'_>) -> Hoisted {
    let anonymous = facts.anonymous;
    let mut hoisted = Hoisted::default();
    let Some((_, items)) = &mut bindgen_mod.content else {
        return hoisted;
    };
    for root in items.iter_mut().filter_map(as_mod_items) {
        tag_constants(root, &Namespace::new(), facts.constants);
        let mut hiding = Hiding {
            facts,
            anonymous,
            reported_anonymous: HashSet::new(),
            hidden: HashSet::new(),
            hidden_spellings: HashSet::new(),
            unbound: Vec::new(),
        };
        hiding.hide_clashes(root, &Namespace::new());
        hiding.drop_naming_hidden(root);
        hoisted.unbound.extend(hiding.unbound);
        hoist(root, &Namespace::new(), anonymous);
        RootPaths { anonymous }.visit_items(root);
        take_constant_tags(root, &Namespace::new(), &mut hoisted.constant_cpp_names);
    }
    hoisted
}

fn as_mod_items(item: &mut Item) -> Option<&mut Vec<Item>> {
    match item {
        Item::Mod(ItemMod {
            content: Some((_, items)),
            ..
        }) => Some(items),
        _ => None,
    }
}

/// Which of Rust's namespaces an item's name is in, which is also which of
/// C++'s lookups finds it: types and namespaces, or values.
#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
enum Class {
    Type,
    Value,
}

/// The name a type or module is declared by.
fn type_key(item: &Item) -> Option<String> {
    let ident = match item {
        Item::Struct(item) => &item.ident,
        Item::Enum(item) => &item.ident,
        Item::Union(item) => &item.ident,
        Item::Type(item) => &item.ident,
        Item::Trait(item) => &item.ident,
        Item::Mod(item) => &item.ident,
        Item::Use(import) => return reexported_name(import),
        _ => return None,
    };
    Some(ident.to_string())
}

/// The name a `pub use` of one item declares: bindgen's enum typedef.
fn reexported_name(import: &ItemUse) -> Option<String> {
    if matches!(import.vis, Visibility::Inherited) {
        return None;
    }
    let mut tree = &import.tree;
    loop {
        match tree {
            UseTree::Path(path) => tree = &path.tree,
            UseTree::Name(name) => return Some(name.ident.to_string()),
            UseTree::Rename(rename) => return Some(rename.rename.to_string()),
            UseTree::Group(_) | UseTree::Glob(_) => return None,
        }
    }
}

fn foreign_key(item: &ForeignItem) -> Option<String> {
    match item {
        // Every overload of a name, whatever number bindgen gave it.
        ForeignItem::Fn(function) => {
            let ident = function.sig.ident.to_string();
            Some(
                ident
                    .split_once("_bindgen_original")
                    .map_or_else(|| ident.clone(), |(stem, _)| stem.to_string()),
            )
        }
        ForeignItem::Static(variable) => Some(variable.ident.to_string()),
        _ => None,
    }
}

/// Every name `item` declares, with its class.
fn keys(item: &Item) -> Vec<(Class, String)> {
    match item {
        Item::Const(constant) => vec![(
            Class::Value,
            tagged_cpp_name(&constant.attrs).unwrap_or_else(|| constant.ident.to_string()),
        )],
        Item::ForeignMod(foreign) => foreign
            .items
            .iter()
            .filter_map(foreign_key)
            .map(|key| (Class::Value, key))
            .collect(),
        item => type_key(item)
            .map(|key| vec![(Class::Type, key)])
            .unwrap_or_default(),
    }
}

/// Tags each constant with the C++ name bindgen reported for it, which is
/// paired by the order of the constants of one name in one module.
fn tag_constants(
    items: &mut [Item],
    ns: &Namespace,
    reported: &dyn Fn(&Namespace, &str) -> Vec<String>,
) {
    let mut emitted: HashMap<String, usize> = HashMap::new();
    for item in items {
        match item {
            Item::Const(constant) => {
                let ident = constant.ident.to_string();
                let nth = emitted.entry(ident.clone()).or_default();
                if let Some(cpp_name) = reported(ns, &ident).get(*nth) {
                    constant
                        .attrs
                        .push(parse_quote!(#[autocxx_hoisted_constant_cpp_name = #cpp_name]));
                }
                *nth += 1;
            }
            Item::Mod(module) => {
                let inner = ns.push(module.ident.to_string());
                if let Some((_, items)) = &mut module.content {
                    tag_constants(items, &inner, reported);
                }
            }
            _ => {}
        }
    }
}

fn is_tag(attr: &Attribute) -> bool {
    attr.path().is_ident(CPP_NAME_TAG)
}

fn tagged_cpp_name(attrs: &[Attribute]) -> Option<String> {
    attrs.iter().find(|attr| is_tag(attr)).and_then(|attr| {
        let Meta::NameValue(name_value) = &attr.meta else {
            return None;
        };
        match &name_value.value {
            Expr::Lit(ExprLit {
                lit: Lit::Str(cpp_name),
                ..
            }) => Some(cpp_name.value()),
            _ => None,
        }
    })
}

/// Who declares a name in a scope: the scope itself, or the anonymous
/// namespace module at this bindgen path.
type Source = Option<Namespace>;

/// The names declared in one scope, by everything hoisted into it.
#[derive(Default)]
struct Declared {
    /// By C++ name.
    sources: HashMap<(Class, String), HashSet<Source>>,
    /// The names the scope itself declares which bindgen emitted.
    emitted_by_scope: HashSet<(Class, String)>,
    /// The C++ names each source declares, as bindgen reported them.
    reported: HashMap<Source, HashSet<String>>,
}

impl Declared {
    fn collect(
        &mut self,
        items: &[Item],
        ns: &Namespace,
        source: &Source,
        anonymous: &AnonymousNamespaces,
    ) {
        for item in items {
            if let Item::Mod(module) = item {
                let inner = ns.push(module.ident.to_string());
                if anonymous.is(&inner) {
                    if let Some((_, items)) = &module.content {
                        self.collect(items, &inner, &Some(inner.clone()), anonymous);
                    }
                    continue;
                }
            }
            if source.is_some() && is_self_alias(item, ns, anonymous) {
                continue;
            }
            for key in keys(item) {
                let key = self.cpp_key(source, key);
                if source.is_none() {
                    self.emitted_by_scope.insert(key.clone());
                }
                self.sources.entry(key).or_default().insert(source.clone());
            }
        }
    }

    /// Adds what bindgen reported the scope `ns` declares, whether or not it
    /// emitted it, and returns the anonymous namespace modules it names.
    fn add_reported(&mut self, ns: &Namespace, names: &[DeclaredName]) -> Vec<Namespace> {
        let mut modules = Vec::new();
        for declared in names {
            let source = (!declared.anonymous_namespaces.is_empty()).then(|| {
                declared
                    .anonymous_namespaces
                    .iter()
                    .fold(ns.clone(), |path, module| {
                        let path = path.push(module.clone());
                        modules.push(path.clone());
                        path
                    })
            });
            self.reported
                .entry(source.clone())
                .or_default()
                .insert(declared.name.clone());
            let classes: &[Class] = match declared.kind {
                DeclaredNameKind::Type => &[Class::Type],
                DeclaredNameKind::Value => &[Class::Value],
                DeclaredNameKind::Either => &[Class::Type, Class::Value],
            };
            for class in classes {
                self.sources
                    .entry((*class, declared.name.clone()))
                    .or_default()
                    .insert(source.clone());
            }
        }
        modules
    }

    /// The C++ name of what `source` emitted as `key`: bindgen escapes a
    /// Rust keyword, `type_` for `type`, which another name may already be.
    fn cpp_key(&self, source: &Source, key: (Class, String)) -> (Class, String) {
        let reported = self.reported.get(source);
        let declares = |name: &str| reported.is_some_and(|names| names.contains(name));
        match unescaped_keyword(&key.1) {
            Some(cpp_name) if declares(&cpp_name) && !declares(&key.1) => (key.0, cpp_name),
            _ => key,
        }
    }

    /// What becomes of an anonymous namespace's declaration of `key`.
    fn fate(&self, key: &(Class, String)) -> Fate {
        // A value C++ looks up by the scope's name finds whatever the scope
        // itself declares under it first, a type included.
        let scope_type = (Class::Type, key.1.clone());
        let hiding_type = key.0 == Class::Value && self.declared_by_scope(&scope_type);
        if self.declared_by_scope(key) {
            Fate::Hidden {
                noted_by_winner: self.emitted_by_scope.contains(key),
            }
        } else if hiding_type {
            Fate::Hidden {
                noted_by_winner: self.emitted_by_scope.contains(&scope_type),
            }
        } else if self
            .sources
            .get(key)
            .is_some_and(|sources| sources.len() > 1)
        {
            Fate::Ambiguous
        } else {
            Fate::Bound
        }
    }

    /// The anonymous namespace modules which declare `key`.
    fn anonymous_sources(&self, key: &(Class, String)) -> Vec<&Namespace> {
        self.sources
            .get(key)
            .into_iter()
            .flatten()
            .filter_map(Option::as_ref)
            .collect()
    }

    /// Whether the scope itself declares `key`.
    fn declared_by_scope(&self, key: &(Class, String)) -> bool {
        self.sources
            .get(key)
            .is_some_and(|sources| sources.contains(&None))
    }
}

/// What becomes of a declaration an anonymous namespace makes.
#[derive(Clone, Copy)]
enum Fate {
    Bound,
    /// Two anonymous namespaces hoisted into one scope declare the name.
    Ambiguous,
    /// The scope declares the name itself; its declaration carries the note
    /// if bindgen emitted it.
    Hidden {
        noted_by_winner: bool,
    },
}

/// An item the hoist leaves out, by the name it would have had, and why.
pub struct Unbound {
    pub name: QualifiedName,
    pub why: ConvertErrorFromCpp,
}

/// What the hoist leaves out, and why.
struct Hiding<'a> {
    facts: &'a Facts<'a>,
    anonymous: &'a AnonymousNamespaces,
    /// The paths of anonymous namespace modules bindgen reported names in,
    /// emitted or not.
    reported_anonymous: HashSet<Namespace>,
    /// The bindgen paths of the types and modules left out.
    hidden: HashSet<Namespace>,
    /// How clang spells each type of an anonymous namespace which C++ does not
    /// find by the enclosing scope's name, emitted or not.
    hidden_spellings: HashSet<String>,
    unbound: Vec<Unbound>,
}

impl Hiding<'_> {
    fn is_anonymous(&self, ns: &Namespace) -> bool {
        self.anonymous.is(ns) || self.reported_anonymous.contains(ns)
    }

    /// `ns` without its anonymous namespaces: the scope C++ finds it by.
    fn flattened(&self, ns: &Namespace) -> Namespace {
        let mut bindgen_path = Namespace::new();
        let mut flattened = Namespace::new();
        for segment in ns.iter() {
            bindgen_path = bindgen_path.push(segment.to_string());
            if !self.anonymous.is(&bindgen_path) {
                flattened = flattened.push(segment.to_string());
            }
        }
        flattened
    }

    /// How clang writes `name` declared in the bindgen module `ns`.
    fn display(&self, ns: &Namespace, name: &str) -> String {
        let mut bindgen_path = Namespace::new();
        let mut segments = Vec::new();
        for segment in ns.iter() {
            bindgen_path = bindgen_path.push(segment.to_string());
            segments.push(if self.is_anonymous(&bindgen_path) {
                "(anonymous namespace)".to_string()
            } else {
                segment.to_string()
            });
        }
        CppName::in_scopes(ScopeKind::Namespace, segments, name).written()
    }

    fn leave_out(&mut self, ns: &Namespace, name: &str, why: ConvertErrorFromCpp) {
        self.unbound.push(Unbound {
            name: QualifiedName::new(&self.flattened(ns), make_ident(name)),
            why,
        });
    }

    /// The declarations anonymous namespaces hoisted into `ns` make of `key`.
    fn anonymous_declarations(&self, declared: &Declared, key: &(Class, String)) -> String {
        declared
            .anonymous_sources(key)
            .into_iter()
            .map(|source| format!("`{}`", self.display(source, &key.1)))
            .join(", ")
    }

    /// Settles every clash in the scope `ns` and in the scopes inside it.
    fn hide_clashes(&mut self, items: &mut Vec<Item>, ns: &Namespace) {
        let mut declared = Declared::default();
        let reported = declared.add_reported(ns, &(self.facts.declared)(ns));
        self.reported_anonymous.extend(reported);
        declared.collect(items, ns, &None, self.anonymous);
        self.note_hidden_spellings(&declared);
        if ns.is_empty() {
            self.drop_global(items, &declared);
        }
        self.note_winners(items, ns, &declared);
        self.drop_declared(items, ns, ns, &declared);
    }

    /// Records how clang spells each type of an anonymous namespace which
    /// another declaration of the scope hides.
    fn note_hidden_spellings(&mut self, declared: &Declared) {
        for (key, sources) in &declared.sources {
            if key.0 != Class::Type || sources.len() < 2 {
                continue;
            }
            let spellings: Vec<String> = sources
                .iter()
                .flatten()
                .map(|source| self.display(source, &key.1))
                .collect();
            self.hidden_spellings.extend(spellings);
        }
    }

    /// Drops what the global scope declares under a name an anonymous
    /// namespace also declares, other than a constant: the C++ autocxx
    /// generates writes a global name unqualified, which finds both.
    fn drop_global(&mut self, items: &mut Vec<Item>, declared: &Declared) {
        let global = Namespace::new();
        let mut left_out = Vec::new();
        items.retain_mut(|item| {
            if matches!(item, Item::Const(_)) {
                return true;
            }
            if let Item::ForeignMod(foreign) = item {
                foreign.items.retain(|foreign_item| {
                    let Some(key) = foreign_key(foreign_item) else {
                        return true;
                    };
                    let key = (Class::Value, key);
                    let cpp_key = declared.cpp_key(&None, key.clone());
                    let clashes = !declared.anonymous_sources(&cpp_key).is_empty();
                    if clashes {
                        left_out.push((key, cpp_key));
                    }
                    !clashes
                });
                return true;
            }
            let Some(key) = keys(item).into_iter().find_map(|key| {
                let cpp_key = declared.cpp_key(&None, key.clone());
                (!declared.anonymous_sources(&cpp_key).is_empty()).then_some((key, cpp_key))
            }) else {
                return true;
            };
            if let Some(name) = type_key(item) {
                self.hidden.insert(global.push(name));
            }
            if let Item::Mod(module) = item {
                self.note_contents(module, &global);
            }
            left_out.push(key);
            false
        });
        for (key, cpp_key) in left_out {
            let declarations = self.anonymous_declarations(declared, &cpp_key);
            self.leave_out(
                &global,
                &key.1,
                ConvertErrorFromCpp::AlsoDeclaredInAnonymousNamespace(declarations),
            );
        }
    }

    /// Notes on each declaration of the scope what it hides.
    fn note_winners(&self, items: &mut [Item], ns: &Namespace, declared: &Declared) {
        let note = |key: &(Class, String)| -> Option<Attribute> {
            let mut declarations = self.anonymous_declarations(declared, key);
            if key.0 == Class::Type {
                let values = self.anonymous_declarations(declared, &(Class::Value, key.1.clone()));
                if declarations.is_empty() {
                    declarations = values;
                } else if !values.is_empty() {
                    declarations = format!("{declarations}, {values}");
                }
            }
            (!declarations.is_empty()).then(|| {
                let text = format!(
                    " An anonymous namespace of this scope declares the same name, {declarations}, which this declaration hides from C++ and which is not bound."
                );
                parse_quote!(#[doc = #text])
            })
        };
        for item in items {
            match item {
                Item::ForeignMod(foreign) => {
                    for foreign_item in &mut foreign.items {
                        let Some(note) = foreign_key(foreign_item)
                            .and_then(|key| note(&declared.cpp_key(&None, (Class::Value, key))))
                        else {
                            continue;
                        };
                        match foreign_item {
                            ForeignItem::Fn(function) => function.attrs.push(note),
                            ForeignItem::Static(variable) => variable.attrs.push(note),
                            _ => {}
                        }
                    }
                }
                Item::Mod(module) if self.anonymous.is(&ns.push(module.ident.to_string())) => {}
                item => {
                    let notes: Vec<Attribute> = keys(item)
                        .into_iter()
                        .filter_map(|key| note(&declared.cpp_key(&None, key)))
                        .collect();
                    if let Some(attrs) = attrs_mut(item) {
                        attrs.extend(notes);
                    }
                }
            }
        }
    }

    fn drop_declared(
        &mut self,
        items: &mut [Item],
        ns: &Namespace,
        scope: &Namespace,
        declared: &Declared,
    ) {
        for item in items.iter_mut() {
            let Item::Mod(module) = item else {
                continue;
            };
            let inner = ns.push(module.ident.to_string());
            let Some((_, inner_items)) = &mut module.content else {
                continue;
            };
            if self.anonymous.is(&inner) {
                self.retain_undeclared(inner_items, &inner, scope, declared);
                self.drop_declared(inner_items, &inner, scope, declared);
            } else {
                self.hide_clashes(inner_items, &inner);
            }
        }
    }

    /// Drops from the anonymous namespace module `ns` what another
    /// declaration hoisted into `scope` also declares.
    fn retain_undeclared(
        &mut self,
        items: &mut Vec<Item>,
        ns: &Namespace,
        scope: &Namespace,
        declared: &Declared,
    ) {
        let mut ambiguous = Vec::new();
        let mut hidden_by_scope = Vec::new();
        let source = Some(ns.clone());
        let mut fate_of = |key: (Class, String)| {
            let cpp_key = declared.cpp_key(&source, key.clone());
            let fate = declared.fate(&cpp_key);
            match fate {
                Fate::Bound => {}
                Fate::Ambiguous => ambiguous.push((key, cpp_key)),
                Fate::Hidden { noted_by_winner } => {
                    if !noted_by_winner {
                        hidden_by_scope.push((key, cpp_key));
                    }
                }
            }
            !matches!(fate, Fate::Bound)
        };
        items.retain_mut(|item| {
            if is_self_alias(item, ns, self.anonymous) {
                return true;
            }
            if let Item::ForeignMod(foreign) = item {
                foreign.items.retain(|foreign_item| {
                    foreign_key(foreign_item).is_none_or(|key| !fate_of((Class::Value, key)))
                });
                return true;
            }
            if !keys(item).into_iter().any(&mut fate_of) {
                return true;
            }
            if let Some(name) = type_key(item) {
                self.hidden.insert(ns.push(name));
            }
            if let Item::Mod(module) = item {
                self.note_contents(module, ns);
            }
            false
        });
        for (key, cpp_key) in hidden_by_scope {
            let own = format!("`{}`", self.display(scope, &cpp_key.1));
            self.leave_out(
                scope,
                &key.1,
                ConvertErrorFromCpp::HiddenByEnclosingScope(own),
            );
        }
        for (key, cpp_key) in ambiguous {
            let declarations = self.anonymous_declarations(declared, &cpp_key);
            self.leave_out(
                scope,
                &key.1,
                ConvertErrorFromCpp::DeclaredInSeveralAnonymousNamespaces(declarations),
            );
        }
    }

    /// Notes each item of `module`, a namespace declared in the bindgen
    /// module `ns` which C++ does not find by its name, as not bound.
    fn note_contents(&mut self, module: &ItemMod, ns: &Namespace) {
        let namespace = format!("`{}`", self.display(ns, &module.ident.to_string()));
        let mut notes = Vec::new();
        self.contents(module, &ns.push(module.ident.to_string()), &mut notes);
        self.unbound.extend(notes.into_iter().map(|name| Unbound {
            name,
            why: ConvertErrorFromCpp::DeclaredInHiddenNamespace(namespace.clone()),
        }));
    }

    /// The names C++ would give what `module`, at the bindgen path `ns`,
    /// declares, those of the namespaces it holds included.
    fn contents(&self, module: &ItemMod, ns: &Namespace, names: &mut Vec<QualifiedName>) {
        let Some((_, items)) = &module.content else {
            return;
        };
        for item in items {
            match item {
                Item::Mod(inner) => self.contents(inner, &ns.push(inner.ident.to_string()), names),
                Item::Const(constant) => names.push(QualifiedName::new(
                    &self.flattened(ns),
                    make_ident(constant.ident.to_string()),
                )),
                item => names.extend(
                    keys(item)
                        .into_iter()
                        .map(|(_, name)| QualifiedName::new(&self.flattened(ns), make_ident(name))),
                ),
            }
        }
    }

    /// Drops everything which names a dropped type or anything in a dropped
    /// module, until nothing more is dropped: after the hoist the name would
    /// find another declaration instead.
    fn drop_naming_hidden(&mut self, root: &mut Vec<Item>) {
        loop {
            let before = self.hidden.len();
            self.drop_naming(root, &Namespace::new());
            if self.hidden.len() == before {
                return;
            }
        }
    }

    fn drop_naming(&mut self, items: &mut Vec<Item>, ns: &Namespace) {
        let mut newly = Vec::new();
        let mut left_out = Vec::new();
        items.retain_mut(|item| {
            if let Item::Mod(module) = item {
                let inner = ns.push(module.ident.to_string());
                if let Some((_, inner_items)) = &mut module.content {
                    self.drop_naming(inner_items, &inner);
                }
                return true;
            }
            if let Item::ForeignMod(foreign) = item {
                foreign.items.retain_mut(|foreign_item| {
                    let named = Mentions::of(ns, &self.hidden).in_foreign_item(foreign_item);
                    if let (Some(named), Some(key)) = (&named, foreign_key(foreign_item)) {
                        left_out.push((key, self.display(&named.parent(), named.last())));
                    }
                    named.is_none()
                });
                return true;
            }
            let named = Mentions::of(ns, &self.hidden)
                .in_item(item)
                .map(|named| self.display(&named.parent(), named.last()))
                .or_else(|| self.hidden_base(item, ns));
            let Some(named) = named else {
                return true;
            };
            if let Some(name) = type_key(item) {
                newly.push(ns.push(name.clone()));
                left_out.push((name, named));
            }
            false
        });
        for (name, named) in left_out {
            self.leave_out(ns, &name, ConvertErrorFromCpp::NamesUnboundItem(named));
        }
        self.hidden.extend(newly);
    }

    /// How clang spells the left-out type a base of the class `item`,
    /// declared in the bindgen module `ns`, names, if one does. bindgen
    /// writes no field for an empty base, nor a path for an instantiation it
    /// left opaque.
    fn hidden_base(&self, item: &Item, ns: &Namespace) -> Option<String> {
        let Item::Struct(class) = item else {
            return None;
        };
        (self.facts.bases)(&ns.push(class.ident.to_string()))
            .into_iter()
            .find_map(|base| match base {
                BindgenBase::Emitted(path) => self
                    .hidden
                    .iter()
                    .any(|hidden| path.starts_with(hidden))
                    .then(|| self.display(&path.parent(), path.last())),
                BindgenBase::Spelled(spelling) => self
                    .hidden_spellings
                    .iter()
                    .find(|hidden| names_spelling(&spelling, hidden))
                    .cloned(),
            })
    }
}

/// Whether the C++ spelling `haystack` names the type clang spells `type_`,
/// or something declared in it.
fn names_spelling(haystack: &str, type_: &str) -> bool {
    let continues_name = |c: char| c.is_alphanumeric() || c == '_';
    haystack.match_indices(type_).any(|(start, _)| {
        let before = haystack[..start].chars().next_back();
        let after = haystack[start + type_.len()..].chars().next();
        !before.is_some_and(|c| continues_name(c) || c == ':') && !after.is_some_and(continues_name)
    })
}

fn attrs_mut(item: &mut Item) -> Option<&mut Vec<Attribute>> {
    match item {
        Item::Struct(item) => Some(&mut item.attrs),
        Item::Enum(item) => Some(&mut item.attrs),
        Item::Union(item) => Some(&mut item.attrs),
        Item::Type(item) => Some(&mut item.attrs),
        Item::Trait(item) => Some(&mut item.attrs),
        Item::Mod(item) => Some(&mut item.attrs),
        Item::Const(item) => Some(&mut item.attrs),
        _ => None,
    }
}

/// Finds a path, written in the module `ns`, to anything `hidden` holds.
struct Mentions<'a> {
    ns: &'a Namespace,
    hidden: &'a HashSet<Namespace>,
    found: Option<Namespace>,
}

impl<'a> Mentions<'a> {
    const fn of(ns: &'a Namespace, hidden: &'a HashSet<Namespace>) -> Self {
        Self {
            ns,
            hidden,
            found: None,
        }
    }

    /// The left-out item `item` names, if it names one.
    fn in_item(mut self, item: &mut Item) -> Option<Namespace> {
        self.visit_item_mut(item);
        self.found
    }

    fn in_foreign_item(mut self, item: &mut ForeignItem) -> Option<Namespace> {
        self.visit_foreign_item_mut(item);
        self.found
    }

    /// The bindgen path `segments` names: from `root`, or from this module
    /// for a path of one segment.
    fn resolve(&self, segments: &[String], leading_colon: bool) -> Option<Namespace> {
        match segments {
            [only] if !leading_colon => Some(self.ns.push(only.clone())),
            _ => {
                let from_root = segments
                    .iter()
                    .skip_while(|segment| *segment == "self" || *segment == "super")
                    .skip_while(|segment| *segment == "root")
                    .cloned();
                let root_written = segments.iter().any(|segment| segment == "root");
                root_written
                    .then(|| from_root.fold(Namespace::new(), |ns, segment| ns.push(segment)))
            }
        }
    }
}

impl Mentions<'_> {
    fn note(&mut self, segments: &[String], leading_colon: bool) {
        if self.found.is_none() {
            if let Some(named) = self.resolve(segments, leading_colon) {
                self.found = self
                    .hidden
                    .iter()
                    .find(|hidden| named.starts_with(hidden))
                    .cloned();
            }
        }
    }

    /// Notes each path `tree` imports, after the segments `prefix`.
    fn note_use_tree(&mut self, tree: &UseTree, prefix: &mut Vec<String>, leading_colon: bool) {
        match tree {
            UseTree::Path(path) => {
                prefix.push(path.ident.to_string());
                self.note_use_tree(&path.tree, prefix, leading_colon);
                prefix.pop();
            }
            UseTree::Name(name) => {
                prefix.push(name.ident.to_string());
                self.note(prefix, leading_colon);
                prefix.pop();
            }
            UseTree::Rename(rename) => {
                prefix.push(rename.ident.to_string());
                self.note(prefix, leading_colon);
                prefix.pop();
            }
            UseTree::Glob(_) => self.note(prefix, leading_colon),
            UseTree::Group(group) => {
                for item in &group.items {
                    self.note_use_tree(item, prefix, leading_colon);
                }
            }
        }
    }
}

impl VisitMut for Mentions<'_> {
    fn visit_path_mut(&mut self, path: &mut Path) {
        let segments: Vec<String> = path
            .segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect();
        self.note(&segments, path.leading_colon.is_some());
        visit_mut::visit_path_mut(self, path);
    }

    fn visit_item_use_mut(&mut self, import: &mut ItemUse) {
        self.note_use_tree(
            &import.tree,
            &mut Vec::new(),
            import.leading_colon.is_some(),
        );
    }
}

/// Splices each anonymous namespace module's items into its parent, deepest
/// first, where the module was.
fn hoist(items: &mut Vec<Item>, ns: &Namespace, anonymous: &AnonymousNamespaces) {
    for module in items.iter_mut().filter_map(|item| match item {
        Item::Mod(module) => Some(module),
        _ => None,
    }) {
        let inner = ns.push(module.ident.to_string());
        if let Some((_, inner_items)) = &mut module.content {
            hoist(inner_items, &inner, anonymous);
        }
    }
    let mut hoisted = Vec::with_capacity(items.len());
    for item in std::mem::take(items) {
        match item {
            Item::Mod(module) if anonymous.is(&ns.push(module.ident.to_string())) => {
                let Some((_, inner_items)) = module.content else {
                    continue;
                };
                let module_ns = ns.push(module.ident.to_string());
                hoisted.extend(
                    inner_items
                        .into_iter()
                        .filter(|item| {
                            !is_relative_import(item) && !is_self_alias(item, &module_ns, anonymous)
                        })
                        .map(|mut item| {
                            OneSuperFewer { depth: 0 }.visit_item_mut(&mut item);
                            item
                        }),
                );
            }
            item => hoisted.push(item),
        }
    }
    *items = hoisted;
}

/// A `use` of the parent's names, which the parent already has: the markers
/// bindgen imports into each module, and its import of `root`. A `pub use`
/// is an enum typedef, which moves with the other items.
fn is_relative_import(item: &Item) -> bool {
    let Item::Use(import) = item else {
        return false;
    };
    if !matches!(import.vis, Visibility::Inherited) {
        return false;
    }
    match &import.tree {
        UseTree::Path(path) => path.ident == "super" || path.ident == "self",
        _ => false,
    }
}

/// Takes one `super` off each path which leaves the hoisted module: one
/// whose leading `super`s outnumber the modules it is nested in below it.
struct OneSuperFewer {
    depth: usize,
}

impl VisitMut for OneSuperFewer {
    fn visit_item_mod_mut(&mut self, module: &mut ItemMod) {
        self.depth += 1;
        visit_mut::visit_item_mod_mut(self, module);
        self.depth -= 1;
    }

    fn visit_path_mut(&mut self, path: &mut Path) {
        let leading = path
            .segments
            .iter()
            .skip_while(|segment| segment.ident == "self")
            .take_while(|segment| segment.ident == "super")
            .count();
        if leading > self.depth {
            let at = path
                .segments
                .iter()
                .position(|segment| segment.ident == "super");
            if let Some(at) = at {
                path.segments = path
                    .segments
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| *index != at)
                    .map(|(_, segment)| segment.clone())
                    .collect();
            }
        }
        visit_mut::visit_path_mut(self, path);
    }

    fn visit_use_tree_mut(&mut self, tree: &mut UseTree) {
        let mut supers = 0;
        let mut cursor = &*tree;
        if let UseTree::Path(path) = cursor {
            if path.ident == "self" {
                cursor = &path.tree;
            }
        }
        while let UseTree::Path(path) = cursor {
            if path.ident != "super" {
                break;
            }
            supers += 1;
            cursor = &path.tree;
        }
        if supers > self.depth {
            *tree = remove_first_super(tree.clone());
        }
    }
}

fn remove_first_super(tree: UseTree) -> UseTree {
    match tree {
        UseTree::Path(path) if path.ident == "super" => *path.tree,
        UseTree::Path(mut path) => {
            *path.tree = remove_first_super(*path.tree);
            UseTree::Path(path)
        }
        tree => tree,
    }
}

/// Drops anonymous namespace modules from paths written from `root`, and the
/// anonymous namespaces clang writes from the C++ spellings markers carry.
struct RootPaths<'a> {
    anonymous: &'a AnonymousNamespaces,
}

impl RootPaths<'_> {
    fn visit_items(&mut self, items: &mut [Item]) {
        for item in items {
            self.visit_item_mut(item);
        }
    }
}

impl VisitMut for RootPaths<'_> {
    fn visit_use_tree_mut(&mut self, tree: &mut UseTree) {
        drop_anonymous_from_use_tree(tree, None, self.anonymous);
    }

    fn visit_path_mut(&mut self, path: &mut Path) {
        if let Some(root) = path
            .segments
            .iter()
            .position(|segment| segment.ident == "root")
        {
            let mut bindgen_path = Namespace::new();
            path.segments = path
                .segments
                .iter()
                .enumerate()
                .filter(|(index, segment)| {
                    if *index <= root {
                        return true;
                    }
                    bindgen_path = bindgen_path.push(segment.ident.to_string());
                    !self.anonymous.is(&bindgen_path)
                })
                .map(|(_, segment)| segment.clone())
                .collect();
        }
        visit_mut::visit_path_mut(self, path);
    }

    fn visit_generic_argument_mut(&mut self, argument: &mut GenericArgument) {
        if let GenericArgument::Const(Expr::Lit(ExprLit {
            lit: Lit::Str(spelling),
            ..
        })) = argument
        {
            *spelling = LitStr::new(
                &spelled_without_anonymous_namespaces(&spelling.value()),
                spelling.span(),
            );
        }
        visit_mut::visit_generic_argument_mut(self, argument);
    }
}

/// Whether `item`, in the bindgen module `ns`, is an alias under its own
/// name of what the scope C++ finds `ns`'s names through declares: `using E =
/// ::E;` in an anonymous namespace of the global scope.
fn is_self_alias(item: &Item, ns: &Namespace, anonymous: &AnonymousNamespaces) -> bool {
    let flattened = |path: &mut dyn Iterator<Item = String>| {
        let mut bindgen_path = Namespace::new();
        let mut flattened = Vec::new();
        for segment in path {
            bindgen_path = bindgen_path.push(segment.clone());
            if !anonymous.is(&bindgen_path) {
                flattened.push(segment);
            }
        }
        flattened
    };
    let (segments, name) = match item {
        Item::Use(import) => {
            let Some(target) = reexported_path(import) else {
                return false;
            };
            target
        }
        Item::Type(alias) => {
            let Type::Path(target) = &*alias.ty else {
                return false;
            };
            if target.qself.is_some()
                || target
                    .path
                    .segments
                    .iter()
                    .any(|segment| !segment.arguments.is_none())
            {
                return false;
            }
            let segments = target
                .path
                .segments
                .iter()
                .map(|segment| segment.ident.to_string())
                .collect();
            (segments, alias.ident.to_string())
        }
        _ => return false,
    };
    let Some(root) = segments.iter().position(|segment| segment == "root") else {
        return false;
    };
    let target = flattened(&mut segments.into_iter().skip(root + 1));
    let mut own = flattened(&mut ns.iter().map(ToString::to_string));
    own.push(name);
    target == own
}

/// The path a `use` of one item imports, with the name it declares.
fn reexported_path(import: &ItemUse) -> Option<(Vec<String>, String)> {
    let mut segments = Vec::new();
    let mut tree = &import.tree;
    let name = loop {
        match tree {
            UseTree::Path(path) => {
                segments.push(path.ident.to_string());
                tree = &path.tree;
            }
            UseTree::Name(name) => {
                segments.push(name.ident.to_string());
                break name.ident.to_string();
            }
            UseTree::Rename(rename) => {
                segments.push(rename.ident.to_string());
                break rename.rename.to_string();
            }
            UseTree::Group(_) | UseTree::Glob(_) => return None,
        }
    };
    Some((segments, name))
}

/// Drops anonymous namespace modules from the part of `tree` written from
/// `root`; `from_root` is the bindgen path reached once `root` is passed.
fn drop_anonymous_from_use_tree(
    tree: &mut UseTree,
    from_root: Option<&Namespace>,
    anonymous: &AnonymousNamespaces,
) {
    match tree {
        UseTree::Path(path) => {
            let segment = path.ident.to_string();
            let reached = match from_root {
                Some(ns) => Some(ns.push(segment)),
                None => (segment == "root").then(Namespace::new),
            };
            let anonymous_module = match (from_root, reached.as_ref()) {
                (Some(_), Some(reached)) if anonymous.is(reached) => Some(reached.clone()),
                _ => None,
            };
            if let Some(reached) = anonymous_module {
                let inner = (*path.tree).clone();
                *tree = inner;
                drop_anonymous_from_use_tree(tree, Some(&reached), anonymous);
            } else {
                drop_anonymous_from_use_tree(&mut path.tree, reached.as_ref(), anonymous);
            }
        }
        UseTree::Group(group) => {
            for item in &mut group.items {
                drop_anonymous_from_use_tree(item, from_root, anonymous);
            }
        }
        UseTree::Name(_) | UseTree::Rename(_) | UseTree::Glob(_) => {}
    }
}

/// Moves each constant's tag into `names`, by the scope it is now in.
fn take_constant_tags(items: &mut [Item], ns: &Namespace, names: &mut ConstantCppNames) {
    for item in items {
        match item {
            Item::Const(constant) => {
                let cpp_name = tagged_cpp_name(&constant.attrs);
                constant.attrs.retain(|attr| !is_tag(attr));
                names
                    .0
                    .entry((ns.clone(), constant.ident.to_string()))
                    .or_default()
                    .push(cpp_name);
            }
            Item::Mod(module) => {
                let inner = ns.push(module.ident.to_string());
                if let Some((_, items)) = &mut module.content {
                    take_constant_tags(items, &inner, names);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use quote::ToTokens;
    use syn::{parse_quote, ItemMod};

    use super::{hoist_with, Facts, Hoisted};
    use crate::parse_callbacks::BindgenBase;
    use crate::types::{AnonymousNamespaces, Namespace};
    use crate::vendored_bindgen::callbacks::{DeclaredName, DeclaredNameKind};

    /// `bindgen` hoisted with the anonymous namespace modules `anonymous`
    /// and the constants `reported` names, by module, name and C++ names.
    fn hoisted(
        mut bindgen: ItemMod,
        anonymous: &[&str],
        reported: &[(&str, &str, &[&str])],
    ) -> (String, Hoisted) {
        let anonymous =
            AnonymousNamespaces::new(anonymous.iter().map(|ns| Namespace::from_user_input(ns)));
        let hoisted = hoist_with(
            &mut bindgen,
            &Facts {
                anonymous: &anonymous,
                constants: &|ns, ident| {
                    reported
                        .iter()
                        .filter(|(module, name, _)| ns.to_cpp_path() == *module && ident == *name)
                        .flat_map(|(_, _, cpp_names)| cpp_names.iter().map(ToString::to_string))
                        .collect()
                },
                declared: &|_| Vec::new(),
                bases: &|_| Vec::new(),
            },
        );
        (bindgen.into_token_stream().to_string(), hoisted)
    }

    /// `bindgen` hoisted with the anonymous namespace modules `anonymous`,
    /// the names `declared` reports, by module, and the class bases `bases`.
    fn hoisted_with_facts(
        mut bindgen: ItemMod,
        anonymous: &[&str],
        declared: &[(&str, DeclaredName)],
        bases: &[(&str, BindgenBase)],
    ) -> (String, Hoisted) {
        let anonymous =
            AnonymousNamespaces::new(anonymous.iter().map(|ns| Namespace::from_user_input(ns)));
        let hoisted = hoist_with(
            &mut bindgen,
            &Facts {
                anonymous: &anonymous,
                constants: &|_, _| Vec::new(),
                declared: &|ns| {
                    declared
                        .iter()
                        .filter(|(module, _)| ns.to_cpp_path() == *module)
                        .map(|(_, name)| name.clone())
                        .collect()
                },
                bases: &|path| {
                    bases
                        .iter()
                        .filter(|(class, _)| path.to_cpp_path() == *class)
                        .map(|(_, base)| base.clone())
                        .collect()
                },
            },
        );
        (bindgen.into_token_stream().to_string(), hoisted)
    }

    fn declared(name: &str, kind: DeclaredNameKind, through: &[&str]) -> DeclaredName {
        DeclaredName {
            name: name.to_string(),
            kind,
            anonymous_namespaces: through.iter().map(ToString::to_string).collect(),
        }
    }

    /// Each name left out, with its reason.
    fn left_out_with_reasons(hoisted: &Hoisted) -> Vec<(String, String)> {
        hoisted
            .unbound
            .iter()
            .map(|unbound| (unbound.name.to_cpp_name(), unbound.why.to_string()))
            .collect()
    }

    /// Each name left out, with the start of its reason.
    fn left_out(hoisted: &Hoisted) -> Vec<(String, String)> {
        hoisted
            .unbound
            .iter()
            .map(|unbound| {
                let why = unbound.why.to_string();
                (
                    unbound.name.to_cpp_name(),
                    why.split_once(':')
                        .map_or(why.as_str(), |(head, _)| head)
                        .to_string(),
                )
            })
            .collect()
    }

    fn tokens(module: &ItemMod) -> String {
        module.to_token_stream().to_string()
    }

    #[test]
    fn items_take_the_place_of_their_module() {
        let (hoisted, _) = hoisted(
            parse_quote! {
                mod bindgen {
                    pub mod root {
                        use self::super::root;
                        pub struct Before;
                        pub mod _bindgen_mod_id_1 {
                            use super::{__bindgen_marker_Const};
                            use self::super::super::root;
                            pub struct A;
                            pub mod inner {
                                use self::super::super::super::root;
                                pub struct D { pub a: root::_bindgen_mod_id_1::A }
                            }
                        }
                        pub struct After { pub a: root::_bindgen_mod_id_1::A }
                    }
                }
            },
            &["_bindgen_mod_id_1"],
            &[],
        );
        let expected: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    use self::super::root;
                    pub struct Before;
                    pub struct A;
                    pub mod inner {
                        use self::super::super::root;
                        pub struct D { pub a: root::A }
                    }
                    pub struct After { pub a: root::A }
                }
            }
        };
        assert_eq!(hoisted, tokens(&expected));
    }

    /// The C++ spellings a marker carries lose the anonymous namespaces
    /// clang writes in them, and its paths lose their modules.
    #[test]
    fn marker_spellings_name_the_type_through_the_enclosing_scope() {
        let (hoisted, _) = hoisted(
            parse_quote! {
                mod bindgen {
                    pub mod root {
                        pub mod outer {
                            pub mod _bindgen_mod_id_1 {
                                pub struct B;
                            }
                        }
                        pub type M = __bindgen_marker_Specialization<
                            root::std::map,
                            (__bindgen_marker_CppName<root::outer::_bindgen_mod_id_1::B, "outer::(anonymous namespace)::B">,),
                        >;
                    }
                }
            },
            &["outer::_bindgen_mod_id_1"],
            &[],
        );
        let expected: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    pub mod outer {
                        pub struct B;
                    }
                    pub type M = __bindgen_marker_Specialization<
                        root::std::map,
                        (__bindgen_marker_CppName<root::outer::B, "outer::B">,),
                    >;
                }
            }
        };
        assert_eq!(hoisted, tokens(&expected));
    }

    #[test]
    fn nested_anonymous_namespaces_reach_the_named_scope() {
        let (hoisted, _) = hoisted(
            parse_quote! {
                mod bindgen {
                    pub mod root {
                        pub mod outer {
                            pub mod _bindgen_mod_id_2 {
                                pub mod _bindgen_mod_id_3 {
                                    pub struct E {
                                        pub f: root::outer::_bindgen_mod_id_2::_bindgen_mod_id_3::F,
                                    }
                                    pub struct F;
                                }
                            }
                        }
                    }
                }
            },
            &[
                "outer::_bindgen_mod_id_2",
                "outer::_bindgen_mod_id_2::_bindgen_mod_id_3",
            ],
            &[],
        );
        let expected: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    pub mod outer {
                        pub struct E { pub f: root::outer::F, }
                        pub struct F;
                    }
                }
            }
        };
        assert_eq!(hoisted, tokens(&expected));
    }

    #[test]
    fn what_the_enclosing_scope_also_declares_is_dropped_with_what_names_it() {
        let (hoisted, left) = hoisted(
            parse_quote! {
                mod bindgen {
                    pub mod root {
                        pub mod outer {
                            pub mod _bindgen_mod_id_1 {
                                pub struct A { pub x: i32 }
                                impl Default for A { fn default() -> Self { unimplemented!() } }
                                pub struct Holder { pub a: root::outer::_bindgen_mod_id_1::A }
                                pub struct Kept;
                                unsafe extern "C" {
                                    pub fn f_bindgen_original();
                                    pub fn take_bindgen_original(a: *const root::outer::_bindgen_mod_id_1::A);
                                    pub fn g_bindgen_original();
                                }
                            }
                            pub struct A { pub y: i32 }
                            unsafe extern "C" {
                                pub fn f_bindgen_original1(x: i32);
                            }
                        }
                    }
                }
            },
            &["outer::_bindgen_mod_id_1"],
            &[],
        );
        let type_note = " An anonymous namespace of this scope declares the same name, `outer::(anonymous namespace)::A`, which this declaration hides from C++ and which is not bound.";
        let function_note = " An anonymous namespace of this scope declares the same name, `outer::(anonymous namespace)::f`, which this declaration hides from C++ and which is not bound.";
        let expected: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    pub mod outer {
                        pub struct Kept;
                        unsafe extern "C" {
                            pub fn g_bindgen_original();
                        }
                        #[doc = #type_note]
                        pub struct A { pub y: i32 }
                        unsafe extern "C" {
                            #[doc = #function_note]
                            pub fn f_bindgen_original1(x: i32);
                        }
                    }
                }
            }
        };
        assert_eq!(hoisted, tokens(&expected));
        assert_eq!(
            left_out(&left),
            [
                ("outer::Holder".to_string(), "This names outer".to_string()),
                ("outer::take".to_string(), "This names outer".to_string()),
            ]
        );
    }

    #[test]
    fn a_global_name_an_anonymous_namespace_declares_is_dropped_from_both() {
        let (hoisted, left) = hoisted(
            parse_quote! {
                mod bindgen {
                    pub mod root {
                        pub mod _bindgen_mod_id_1 {
                            pub struct A { pub x: i32 }
                            pub const LIMIT: i32 = 1;
                        }
                        pub struct A { pub y: i32 }
                        pub struct User { pub a: root::A }
                        pub const LIMIT: i32 = 2;
                    }
                }
            },
            &["_bindgen_mod_id_1"],
            &[],
        );
        let note = " An anonymous namespace of this scope declares the same name, `(anonymous namespace)::LIMIT`, which this declaration hides from C++ and which is not bound.";
        let expected: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    #[doc = #note]
                    pub const LIMIT: i32 = 2;
                }
            }
        };
        assert_eq!(hoisted, tokens(&expected));
        assert_eq!(
            left_out(&left),
            [
                (
                    "A".to_string(),
                    "This is declared at global scope, and an anonymous namespace declares the same name".to_string()
                ),
                ("User".to_string(), "This names A, which is not bound because another declaration of its scope has its name. See the note on that name.".to_string()),
            ]
        );
    }

    #[test]
    fn a_name_two_anonymous_namespaces_declare_is_dropped_from_both() {
        let (hoisted, left) = hoisted(
            parse_quote! {
                mod bindgen {
                    pub mod root {
                        pub mod _bindgen_mod_id_1 {
                            pub const LIMIT: i32 = 1;
                            pub mod inner { pub struct C; }
                        }
                        pub mod _bindgen_mod_id_2 {
                            pub const LIMIT: i32 = 2;
                            pub mod inner { pub struct C; }
                            pub const OTHER: i32 = 3;
                        }
                    }
                }
            },
            &["_bindgen_mod_id_1", "_bindgen_mod_id_2"],
            &[],
        );
        let expected: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    pub const OTHER: i32 = 3;
                }
            }
        };
        assert_eq!(hoisted, tokens(&expected));
        let several =
            "Anonymous namespaces hoisted into this scope declare this name more than once"
                .to_string();
        let in_hidden = "This is declared in the namespace `(anonymous namespace)".to_string();
        assert_eq!(
            left_out(&left),
            [
                ("inner::C".to_string(), in_hidden.clone()),
                ("LIMIT".to_string(), several.clone()),
                ("inner".to_string(), several.clone()),
                ("inner::C".to_string(), in_hidden),
                ("LIMIT".to_string(), several.clone()),
                ("inner".to_string(), several),
            ]
        );
    }

    /// A name the scope declares hides the anonymous namespace's, whether
    /// or not bindgen emitted the scope's declaration, and what names the
    /// hidden one is left out with it.
    #[test]
    fn what_the_scope_declares_without_emitting_it_hides_the_anonymous_declaration() {
        let (hoisted, left) = hoisted_with_facts(
            parse_quote! {
                mod bindgen {
                    pub mod root {
                        pub mod _bindgen_mod_id_1 {
                            pub struct A { pub v: i32 }
                        }
                        pub type Wanted = root::_bindgen_mod_id_1::A;
                        pub mod n {
                            pub mod _bindgen_mod_id_2 {
                                pub const C: i32 = 2;
                                pub const K: i32 = 3;
                            }
                        }
                    }
                }
            },
            &["_bindgen_mod_id_1", "n::_bindgen_mod_id_2"],
            &[
                ("", declared("A", DeclaredNameKind::Type, &[])),
                (
                    "",
                    declared("A", DeclaredNameKind::Type, &["_bindgen_mod_id_1"]),
                ),
                ("", declared("Wanted", DeclaredNameKind::Type, &[])),
                ("n", declared("E", DeclaredNameKind::Type, &[])),
                ("n", declared("C", DeclaredNameKind::Value, &[])),
                (
                    "n",
                    declared("C", DeclaredNameKind::Value, &["_bindgen_mod_id_2"]),
                ),
                (
                    "n",
                    declared("K", DeclaredNameKind::Value, &["_bindgen_mod_id_2"]),
                ),
            ],
            &[],
        );
        let expected: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    pub mod n {
                        pub const K: i32 = 3;
                    }
                }
            }
        };
        assert_eq!(hoisted, tokens(&expected));
        let hidden_by = |own: &str| {
            format!("This is declared in an anonymous namespace, and the enclosing scope declares the same name itself: `{own}`. C++ finds that declaration by the name of the scope, so this one is not bound.")
        };
        assert_eq!(
            left_out_with_reasons(&left),
            [
                ("A".to_string(), hidden_by("A")),
                ("n::C".to_string(), hidden_by("n::C")),
                (
                    "Wanted".to_string(),
                    "This names (anonymous namespace)::A, which is not bound because another declaration of its scope has its name. See the note on that name.".to_string()
                ),
            ]
        );
    }

    /// A class with a base which is left out is left out too, whether bindgen
    /// emitted the base or only spelled it.
    #[test]
    fn a_class_deriving_from_a_hidden_class_is_left_out() {
        let (hoisted, left) = hoisted_with_facts(
            parse_quote! {
                mod bindgen {
                    pub mod root {
                        pub mod n {
                            pub struct A { pub _address: u8 }
                            pub mod _bindgen_mod_id_1 {
                                pub struct A { pub _address: u8 }
                                pub struct D { pub value: i32 }
                                pub struct I { pub _bindgen_opaque_blob: u8 }
                                pub struct J { pub _bindgen_opaque_blob: u8 }
                            }
                        }
                    }
                }
            },
            &["n::_bindgen_mod_id_1"],
            &[
                ("n", declared("A", DeclaredNameKind::Type, &[])),
                (
                    "n",
                    declared("A", DeclaredNameKind::Type, &["_bindgen_mod_id_1"]),
                ),
                ("n", declared("S", DeclaredNameKind::Type, &[])),
                (
                    "n",
                    declared("S", DeclaredNameKind::Type, &["_bindgen_mod_id_1"]),
                ),
                (
                    "n",
                    declared("Sx", DeclaredNameKind::Type, &["_bindgen_mod_id_1"]),
                ),
            ],
            &[
                (
                    "n::_bindgen_mod_id_1::D",
                    BindgenBase::Emitted(Namespace::from_user_input("n::_bindgen_mod_id_1::A")),
                ),
                (
                    "n::_bindgen_mod_id_1::I",
                    BindgenBase::Spelled("Box<n::(anonymous namespace)::S, 1>".to_string()),
                ),
                (
                    "n::_bindgen_mod_id_1::J",
                    BindgenBase::Spelled("Box<n::(anonymous namespace)::Sx, 1>".to_string()),
                ),
            ],
        );
        let expected: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    pub mod n {
                        pub struct A { pub _address: u8 }
                        pub struct J { pub _bindgen_opaque_blob: u8 }
                    }
                }
            }
        };
        let hoisted = hoisted.replace(
            " # [doc = \" An anonymous namespace of this scope declares the same name, `n::(anonymous namespace)::A`, which this declaration hides from C++ and which is not bound.\"]",
            "",
        );
        assert_eq!(hoisted, tokens(&expected));
        let names_unbound = |name: &str| {
            format!("This names {name}, which is not bound because another declaration of its scope has its name. See the note on that name.")
        };
        assert_eq!(
            left_out_with_reasons(&left),
            [
                (
                    "n::D".to_string(),
                    names_unbound("n::(anonymous namespace)::A")
                ),
                (
                    "n::I".to_string(),
                    names_unbound("n::(anonymous namespace)::S")
                ),
            ]
        );
    }

    /// `using E = ::E;` in an anonymous namespace names the scope's own `E`:
    /// it is dropped and the enum binds.
    #[test]
    fn a_reexport_of_the_scopes_own_name_is_dropped() {
        let (hoisted, left) = hoisted(
            parse_quote! {
                mod bindgen {
                    pub mod root {
                        pub enum E { X }
                        pub mod _bindgen_mod_id_1 {
                            pub use self::super::super::root::E as E;
                            pub type E = root::E;
                            pub use self::super::super::root::E as F;
                        }
                    }
                }
            },
            &["_bindgen_mod_id_1"],
            &[],
        );
        let expected: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    pub enum E { X }
                    pub use self::super::root::E as F;
                }
            }
        };
        assert_eq!(hoisted, tokens(&expected));
        assert!(left.unbound.is_empty());
    }

    #[test]
    fn constants_keep_their_cpp_names_in_the_order_of_the_hoisted_items() {
        let (hoisted, left) = hoisted(
            parse_quote! {
                mod bindgen {
                    pub mod root {
                        pub mod _bindgen_mod_id_1 {
                            pub const type_: i32 = 5;
                            pub const LIMIT: i32 = 1;
                        }
                        pub const LIMIT: i32 = 2;
                        pub const type_: i32 = 6;
                    }
                }
            },
            &["_bindgen_mod_id_1"],
            &[
                ("_bindgen_mod_id_1", "type_", &["type"]),
                ("_bindgen_mod_id_1", "LIMIT", &["LIMIT"]),
                ("", "LIMIT", &["LIMIT"]),
                ("", "type_", &["type_"]),
            ],
        );
        let note = " An anonymous namespace of this scope declares the same name, `(anonymous namespace)::LIMIT`, which this declaration hides from C++ and which is not bound.";
        let expected: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    pub const type_: i32 = 5;
                    #[doc = #note]
                    pub const LIMIT: i32 = 2;
                    pub const type_: i32 = 6;
                }
            }
        };
        assert_eq!(hoisted, tokens(&expected));
        let names = &left.constant_cpp_names;
        let root = Namespace::new();
        assert_eq!(names.get(&root, "type_", 0), Some("type"));
        assert_eq!(names.get(&root, "type_", 1), Some("type_"));
        assert_eq!(names.get(&root, "LIMIT", 0), Some("LIMIT"));
        assert_eq!(names.get(&root, "LIMIT", 1), None);
    }

    #[test]
    fn a_keyword_is_compared_by_its_cpp_name() {
        let (hoisted, left) = hoisted_with_facts(
            parse_quote! {
                mod bindgen {
                    pub mod root {
                        pub mod n {
                            pub mod _bindgen_mod_id_1 {
                                pub struct type_ { pub x: i32 }
                            }
                        }
                    }
                }
            },
            &["n::_bindgen_mod_id_1"],
            &[
                ("n", declared("type_", DeclaredNameKind::Type, &[])),
                (
                    "n",
                    declared("type", DeclaredNameKind::Type, &["_bindgen_mod_id_1"]),
                ),
            ],
            &[],
        );
        let expected: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    pub mod n {
                        pub struct type_ { pub x: i32 }
                    }
                }
            }
        };
        assert_eq!(hoisted, tokens(&expected));
        assert!(left_out(&left).is_empty());
    }
}
