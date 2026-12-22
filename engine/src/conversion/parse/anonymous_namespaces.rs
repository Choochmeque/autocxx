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

use indexmap::IndexMap as HashMap;
use indexmap::IndexSet as HashSet;
use syn::{
    parse_quote,
    visit_mut::{self, VisitMut},
    Attribute, Expr, ExprLit, ForeignItem, GenericArgument, Item, ItemMod, ItemUse, Lit, LitStr,
    Meta, Path, UseTree, Visibility,
};

use itertools::Itertools;

use crate::{
    conversion::ConvertErrorFromCpp,
    parse_callbacks::ParseCallbackResults,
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
    hoist_with(bindgen_mod, results.anonymous_namespaces(), &|ns, ident| {
        results
            .constant_cpp_names(ns, ident)
            .into_iter()
            .map(ToString::to_string)
            .collect()
    })
}

/// The C++ names of the constants bindgen emitted in one module under one
/// name, in the order it emitted them.
type ReportedConstants<'a> = dyn Fn(&Namespace, &str) -> Vec<String> + 'a;

fn hoist_with(
    bindgen_mod: &mut ItemMod,
    anonymous: &AnonymousNamespaces,
    reported: &ReportedConstants<'_>,
) -> Hoisted {
    let mut hoisted = Hoisted::default();
    let Some((_, items)) = &mut bindgen_mod.content else {
        return hoisted;
    };
    for root in items.iter_mut().filter_map(as_mod_items) {
        tag_constants(root, &Namespace::new(), reported);
        let mut hiding = Hiding {
            anonymous,
            hidden: HashSet::new(),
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
fn tag_constants(items: &mut [Item], ns: &Namespace, reported: &ReportedConstants<'_>) {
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
struct Declared(HashMap<(Class, String), HashSet<Source>>);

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
            for key in keys(item) {
                self.0.entry(key).or_default().insert(source.clone());
            }
        }
    }

    /// The anonymous namespace modules which declare `key`.
    fn anonymous_sources(&self, key: &(Class, String)) -> Vec<&Namespace> {
        self.0
            .get(key)
            .into_iter()
            .flatten()
            .filter_map(Option::as_ref)
            .collect()
    }

    /// Whether the scope itself declares `key`.
    fn declared_by_scope(&self, key: &(Class, String)) -> bool {
        self.0
            .get(key)
            .is_some_and(|sources| sources.contains(&None))
    }
}

/// An item the hoist leaves out, by the name it would have had, and why.
pub struct Unbound {
    pub name: QualifiedName,
    pub why: ConvertErrorFromCpp,
}

/// What the hoist leaves out, and why.
struct Hiding<'a> {
    anonymous: &'a AnonymousNamespaces,
    /// The bindgen paths of the types and modules left out.
    hidden: HashSet<Namespace>,
    unbound: Vec<Unbound>,
}

impl Hiding<'_> {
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
            segments.push(if self.anonymous.is(&bindgen_path) {
                "(anonymous namespace)".to_string()
            } else {
                segment.to_string()
            });
        }
        segments.push(name.to_string());
        segments.join("::")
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
        declared.collect(items, ns, &None, self.anonymous);
        if ns.is_empty() {
            self.drop_global(items, &declared);
        }
        self.note_winners(items, ns, &declared);
        self.drop_declared(items, ns, ns, &declared);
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
                    let clashes = !declared.anonymous_sources(&key).is_empty();
                    if clashes {
                        left_out.push(key);
                    }
                    !clashes
                });
                return true;
            }
            let Some(key) = keys(item)
                .into_iter()
                .find(|key| !declared.anonymous_sources(key).is_empty())
            else {
                return true;
            };
            if let Some(name) = type_key(item) {
                self.hidden.insert(global.push(name));
            }
            left_out.push(key);
            false
        });
        for key in left_out {
            let declarations = self.anonymous_declarations(declared, &key);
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
            let declarations = self.anonymous_declarations(declared, key);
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
                        let Some(note) =
                            foreign_key(foreign_item).and_then(|key| note(&(Class::Value, key)))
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
                    let notes: Vec<Attribute> = keys(item).iter().filter_map(note).collect();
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
        let clashes =
            |key: &(Class, String)| declared.0.get(key).is_some_and(|sources| sources.len() > 1);
        items.retain_mut(|item| {
            if let Item::ForeignMod(foreign) = item {
                foreign.items.retain(|foreign_item| {
                    let Some(key) = foreign_key(foreign_item) else {
                        return true;
                    };
                    let key = (Class::Value, key);
                    let clash = clashes(&key);
                    if clash && !declared.declared_by_scope(&key) {
                        ambiguous.push(key);
                    }
                    !clash
                });
                return true;
            }
            let Some(key) = keys(item).into_iter().find(|key| clashes(key)) else {
                return true;
            };
            if let Some(name) = type_key(item) {
                self.hidden.insert(ns.push(name));
            }
            if !declared.declared_by_scope(&key) {
                ambiguous.push(key);
            }
            false
        });
        for key in ambiguous {
            let declarations = self.anonymous_declarations(declared, &key);
            self.leave_out(
                scope,
                &key.1,
                ConvertErrorFromCpp::DeclaredInSeveralAnonymousNamespaces(declarations),
            );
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
                        left_out.push((key, named.clone()));
                    }
                    named.is_none()
                });
                return true;
            }
            let Some(named) = Mentions::of(ns, &self.hidden).in_item(item) else {
                return true;
            };
            if let Some(name) = type_key(item) {
                newly.push(ns.push(name.clone()));
                left_out.push((name, named));
            }
            false
        });
        for (name, named) in left_out {
            let display = self.display(&named.parent(), named.last());
            self.leave_out(ns, &name, ConvertErrorFromCpp::NamesUnboundItem(display));
        }
        self.hidden.extend(newly);
    }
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
                hoisted.extend(
                    inner_items
                        .into_iter()
                        .filter(|item| !is_relative_import(item))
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

    use super::{hoist_with, Hoisted};
    use crate::types::{AnonymousNamespaces, Namespace};

    /// `bindgen` hoisted with the anonymous namespace modules `anonymous`
    /// and the constants `reported` names, by module, name and C++ names.
    fn hoisted(
        mut bindgen: ItemMod,
        anonymous: &[&str],
        reported: &[(&str, &str, &[&str])],
    ) -> (String, Hoisted) {
        let anonymous =
            AnonymousNamespaces::new(anonymous.iter().map(|ns| Namespace::from_user_input(ns)));
        let hoisted = hoist_with(&mut bindgen, &anonymous, &|ns, ident| {
            reported
                .iter()
                .filter(|(module, name, _)| ns.to_cpp_path() == *module && ident == *name)
                .flat_map(|(_, _, cpp_names)| cpp_names.iter().map(ToString::to_string))
                .collect()
        });
        (bindgen.into_token_stream().to_string(), hoisted)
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
        assert_eq!(
            left_out(&left),
            [
                ("LIMIT".to_string(), several.clone()),
                ("inner".to_string(), several.clone()),
                ("LIMIT".to_string(), several.clone()),
                ("inner".to_string(), several),
            ]
        );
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
}
