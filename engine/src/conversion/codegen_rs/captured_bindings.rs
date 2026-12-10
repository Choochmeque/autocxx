// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Renames the bindings of generated functions which an item of their module
//! would capture.
//!
//! A bare identifier in a pattern binds only where no constant, static, unit
//! struct or tuple struct of that name is in scope; otherwise it names that
//! item, and a parameter or `let` written so fails to compile. C++ fills the
//! generated modules with such items under its own names: constants,
//! enumerators of anonymous enums, variables, enums (tuple structs), the
//! notes on refused functions (unit structs). Parameters are named after
//! C++ parameters, and autocxx's own locals are plain words, so either can
//! meet one.
//!
//! Every bare identifier pattern in generated code is meant as a binding:
//! enumerators, `None` among them, are spelled with a path.

use std::collections::{HashMap, HashSet};

use proc_macro2::{TokenStream, TokenTree};
use quote::ToTokens;
use syn::{
    visit_mut::VisitMut, Expr, FieldPat, FieldValue, Fields, ForeignItem, Ident, ImplItem, Item,
    Member, PatIdent, TraitItem, UseTree,
};

use super::tidy::is_cxx_bridge;

/// How many imports a name is followed through before it is taken to
/// capture: generated imports chain two or three deep.
const IMPORT_DEPTH: u8 = 8;

/// Renames, in each function, method and default trait method of `items`
/// (the content of the module `ffi_mod_name`) and of the modules among them,
/// every binding named like a constant, static, unit or tuple struct declared
/// in or imported into the same module, along with each use of it. The new
/// name is `autocxx_<name>`, with `_` appended while that is taken too.
///
/// An import is followed to what it names; one leaving `ffi_mod_name`, other
/// than for that module itself, or one it cannot follow, is taken to
/// capture. Macro arguments are not rewritten: generated bodies pass no local
/// to a macro. A glob import's names are unknown, and generated modules make
/// none.
pub(super) fn rename_captured_bindings(items: &mut [Item], ffi_mod_name: &str) {
    let mut capturing = HashMap::new();
    let tree = Tree {
        root: items,
        ffi: ffi_mod_name,
    };
    tree.collect(&mut Vec::new(), tree.root, &mut capturing);
    rename_in_module(items, &mut Vec::new(), &capturing);
}

fn rename_in_module(
    items: &mut [Item],
    path: &mut Vec<String>,
    capturing: &HashMap<Vec<String>, HashSet<String>>,
) {
    let empty = HashSet::new();
    let names = capturing.get(path.as_slice()).unwrap_or(&empty);
    for item in items {
        match item {
            Item::Mod(m) if !is_cxx_bridge(m) => {
                if let Some((_, content)) = &mut m.content {
                    path.push(m.ident.to_string());
                    rename_in_module(content, path, capturing);
                    path.pop();
                }
            }
            Item::Fn(f) => rename_in(names, f, |v, f| v.visit_item_fn_mut(f)),
            Item::Impl(imp) => {
                for impl_item in &mut imp.items {
                    if let ImplItem::Fn(f) = impl_item {
                        rename_in(names, f, |v, f| v.visit_impl_item_fn_mut(f));
                    }
                }
            }
            Item::Trait(t) => {
                for trait_item in &mut t.items {
                    if let TraitItem::Fn(f) = trait_item {
                        rename_in(names, f, |v, f| v.visit_trait_item_fn_mut(f));
                    }
                }
            }
            _ => {}
        }
    }
}

/// Where an import's path leads.
enum Place {
    /// The module at this path from the root.
    Inside(Vec<String>),
    /// Beyond the root, which is reached again through its own name.
    Outside,
}

/// The generated modules, for following imports.
struct Tree<'a> {
    root: &'a [Item],
    ffi: &'a str,
}

impl<'a> Tree<'a> {
    /// Records, for the module at `path` holding `items` and each module
    /// within, the names a bare identifier pattern would resolve to.
    fn collect(
        &self,
        path: &mut Vec<String>,
        items: &[Item],
        capturing: &mut HashMap<Vec<String>, HashSet<String>>,
    ) {
        let mut names = HashSet::new();
        for item in items {
            match item {
                Item::Const(c) => {
                    names.insert(c.ident.to_string());
                }
                Item::Static(s) => {
                    names.insert(s.ident.to_string());
                }
                Item::Struct(s) if !matches!(s.fields, Fields::Named(_)) => {
                    names.insert(s.ident.to_string());
                }
                Item::ForeignMod(foreign) => {
                    for foreign_item in &foreign.items {
                        if let ForeignItem::Static(s) = foreign_item {
                            names.insert(s.ident.to_string());
                        }
                    }
                }
                Item::Use(u) => {
                    for (segments, bound) in use_leaves(&u.tree) {
                        if self.import_captures(path, &segments, IMPORT_DEPTH) {
                            names.insert(bound);
                        }
                    }
                }
                Item::Mod(m) if !is_cxx_bridge(m) => {
                    if let Some((_, content)) = &m.content {
                        path.push(m.ident.to_string());
                        self.collect(path, content, capturing);
                        path.pop();
                    }
                }
                _ => {}
            }
        }
        capturing.insert(path.clone(), names);
    }

    fn module(&self, path: &[String]) -> Option<&'a [Item]> {
        self.mod_item(path).map(|(items, _)| items)
    }

    /// The items of the module at `path`, and whether it is a
    /// `#[cxx::bridge]` module, which declares only functions and types.
    fn mod_item(&self, path: &[String]) -> Option<(&'a [Item], bool)> {
        let mut items = self.root;
        let mut bridge = false;
        for name in path {
            (items, bridge) = items.iter().find_map(|item| match item {
                Item::Mod(m) if m.ident == name => m
                    .content
                    .as_ref()
                    .map(|(_, c)| (c.as_slice(), is_cxx_bridge(m))),
                _ => None,
            })?;
        }
        Some((items, bridge))
    }

    /// Whether the item `segments` names, imported into the module at
    /// `from`, would capture a pattern of its name.
    fn import_captures(&self, from: &[String], segments: &[String], depth: u8) -> bool {
        let Some((leaf, prefix)) = segments.split_last() else {
            return true;
        };
        match self.resolve_module(from, prefix, depth) {
            Some(Place::Inside(module)) => self.name_captures(&module, leaf, depth),
            Some(Place::Outside) => leaf != self.ffi,
            None => true,
        }
    }

    /// The module `prefix` leads to from the module at `from`.
    fn resolve_module(&self, from: &[String], prefix: &[String], depth: u8) -> Option<Place> {
        let mut place = Place::Inside(from.to_vec());
        for segment in prefix {
            place = match (place, segment.as_str()) {
                (Place::Inside(mut path), "super") => {
                    if path.pop().is_some() {
                        Place::Inside(path)
                    } else {
                        Place::Outside
                    }
                }
                (place, "self") => place,
                (Place::Outside, name) if name == self.ffi => Place::Inside(Vec::new()),
                (Place::Outside, _) => return None,
                (Place::Inside(path), name) => self.child_module(&path, name, depth)?,
            };
        }
        Some(place)
    }

    /// The module `name` stands for in the module at `path`: one declared
    /// there, or one imported.
    fn child_module(&self, path: &[String], name: &str, depth: u8) -> Option<Place> {
        let items = self.module(path)?;
        let declared = items
            .iter()
            .any(|item| matches!(item, Item::Mod(m) if m.ident == name));
        if declared {
            let mut child = path.to_vec();
            child.push(name.to_string());
            return Some(Place::Inside(child));
        }
        let depth = depth.checked_sub(1)?;
        let segments = items.iter().find_map(|item| match item {
            Item::Use(u) => use_leaves(&u.tree)
                .into_iter()
                .find(|(_, bound)| bound == name)
                .map(|(segments, _)| segments),
            _ => None,
        })?;
        let (leaf, prefix) = segments.split_last()?;
        match self.resolve_module(path, prefix, depth)? {
            Place::Inside(module) => self.child_module(&module, leaf, depth),
            Place::Outside => (leaf == self.ffi).then_some(Place::Inside(Vec::new())),
        }
    }

    /// Whether `name` in the module at `path` would capture a pattern: a
    /// constant, a static, a unit or tuple struct, an import of one, or a
    /// name not declared there at all. Nothing in a `#[cxx::bridge]` module
    /// does.
    fn name_captures(&self, path: &[String], name: &str, depth: u8) -> bool {
        let Some((items, bridge)) = self.mod_item(path) else {
            return true;
        };
        if bridge {
            return false;
        }
        let mut declared = false;
        for item in items {
            match item {
                Item::Const(c) if c.ident == name => return true,
                Item::Static(s) if s.ident == name => return true,
                Item::Struct(s) if s.ident == name => {
                    if !matches!(s.fields, Fields::Named(_)) {
                        return true;
                    }
                    declared = true;
                }
                Item::ForeignMod(foreign) => {
                    for foreign_item in &foreign.items {
                        match foreign_item {
                            ForeignItem::Static(s) if s.ident == name => return true,
                            ForeignItem::Fn(f) if f.sig.ident == name => declared = true,
                            ForeignItem::Type(t) if t.ident == name => declared = true,
                            _ => {}
                        }
                    }
                }
                Item::Use(u) => {
                    for (segments, bound) in use_leaves(&u.tree) {
                        if bound == name {
                            declared = true;
                            let follows = depth
                                .checked_sub(1)
                                .is_some_and(|depth| !self.import_captures(path, &segments, depth));
                            if !follows {
                                return true;
                            }
                        }
                    }
                }
                Item::Mod(m) if m.ident == name => declared = true,
                Item::Fn(f) if f.sig.ident == name => declared = true,
                Item::Enum(e) if e.ident == name => declared = true,
                Item::Type(t) if t.ident == name => declared = true,
                Item::Trait(t) if t.ident == name => declared = true,
                Item::Union(u) if u.ident == name => declared = true,
                _ => {}
            }
        }
        !declared
    }
}

/// Each name an import binds, with the path it imports, which for
/// `a::{self}` is `a`.
fn use_leaves(tree: &UseTree) -> Vec<(Vec<String>, String)> {
    fn walk(tree: &UseTree, prefix: &mut Vec<String>, out: &mut Vec<(Vec<String>, String)>) {
        match tree {
            UseTree::Path(path) => {
                prefix.push(path.ident.to_string());
                walk(&path.tree, prefix, out);
                prefix.pop();
            }
            UseTree::Name(name) if name.ident == "self" => {
                if let Some(last) = prefix.last() {
                    out.push((prefix.clone(), last.clone()));
                }
            }
            UseTree::Name(name) => {
                let mut segments = prefix.clone();
                segments.push(name.ident.to_string());
                out.push((segments, name.ident.to_string()));
            }
            UseTree::Rename(rename) => {
                let mut segments = prefix.clone();
                segments.push(rename.ident.to_string());
                out.push((segments, rename.rename.to_string()));
            }
            UseTree::Group(group) => {
                for tree in &group.items {
                    walk(tree, prefix, out);
                }
            }
            UseTree::Glob(_) => {}
        }
    }
    let mut out = Vec::new();
    walk(tree, &mut Vec::new(), &mut out);
    out
}

fn rename_in<T: ToTokens>(
    capturing: &HashSet<String>,
    node: &mut T,
    visit: impl Fn(&mut dyn VisitMut, &mut T),
) {
    let mut captured = Captured {
        capturing,
        names: HashSet::new(),
    };
    visit(&mut captured, node);
    if captured.names.is_empty() {
        return;
    }
    let mut taken = HashSet::new();
    idents_in(node.to_token_stream(), &mut taken);
    let mut renames = HashMap::new();
    for name in captured.names {
        let mut renamed = format!("autocxx_{name}");
        while capturing.contains(&renamed) || taken.contains(&renamed) {
            renamed.push('_');
        }
        taken.insert(renamed.clone());
        renames.insert(name, Ident::new(&renamed, proc_macro2::Span::call_site()));
    }
    visit(&mut Rename(&renames), node);
}

fn idents_in(tokens: TokenStream, idents: &mut HashSet<String>) {
    for token in tokens {
        match token {
            TokenTree::Ident(ident) => {
                idents.insert(ident.to_string());
            }
            TokenTree::Group(group) => idents_in(group.stream(), idents),
            TokenTree::Punct(_) | TokenTree::Literal(_) => {}
        }
    }
}

/// Collects the bindings named in `capturing`.
struct Captured<'c> {
    capturing: &'c HashSet<String>,
    names: HashSet<String>,
}

impl VisitMut for Captured<'_> {
    fn visit_pat_ident_mut(&mut self, pat: &mut PatIdent) {
        let name = pat.ident.to_string();
        if self.capturing.contains(&name) {
            self.names.insert(name);
        }
        syn::visit_mut::visit_pat_ident_mut(self, pat);
    }
}

/// Renames bindings and the one-segment paths which read them.
struct Rename<'r>(&'r HashMap<String, Ident>);

impl Rename<'_> {
    fn renamed(&self, ident: &Ident) -> Option<&Ident> {
        self.0.get(&ident.to_string())
    }
}

impl VisitMut for Rename<'_> {
    fn visit_pat_ident_mut(&mut self, pat: &mut PatIdent) {
        if let Some(renamed) = self.renamed(&pat.ident) {
            pat.ident = renamed.clone();
        }
        syn::visit_mut::visit_pat_ident_mut(self, pat);
    }

    fn visit_expr_mut(&mut self, expr: &mut Expr) {
        if let Expr::Path(path) = expr {
            if path.qself.is_none() {
                if let Some(renamed) = path.path.get_ident().and_then(|id| self.renamed(id)) {
                    path.path = renamed.clone().into();
                    return;
                }
            }
        }
        syn::visit_mut::visit_expr_mut(self, expr);
    }

    // `S { x }` names the field after the binding: spelled out once renamed.
    fn visit_field_value_mut(&mut self, field: &mut FieldValue) {
        if let Member::Named(member) = &field.member {
            if field.colon_token.is_none() && self.renamed(member).is_some() {
                field.colon_token = Some(syn::token::Colon::default());
            }
        }
        syn::visit_mut::visit_field_value_mut(self, field);
    }

    fn visit_field_pat_mut(&mut self, field: &mut FieldPat) {
        if let Member::Named(member) = &field.member {
            if field.colon_token.is_none() && self.renamed(member).is_some() {
                field.colon_token = Some(syn::token::Colon::default());
            }
        }
        syn::visit_mut::visit_field_pat_mut(self, field);
    }
}

#[cfg(test)]
mod tests {
    use super::rename_captured_bindings;
    use quote::ToTokens;
    use syn::{parse_quote, Item};

    fn renamed(mut items: Vec<Item>) -> String {
        rename_captured_bindings(&mut items, "ffi");
        items
            .iter()
            .map(|item| item.to_token_stream().to_string())
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn a_parameter_named_like_a_constant_is_renamed_with_its_uses() {
        let out = renamed(vec![
            parse_quote! { pub const LIMIT: u32 = 3; },
            parse_quote! {
                pub fn g(LIMIT: i32) -> i32 { cxxbridge::g(LIMIT) }
            },
        ]);
        assert!(
            out.contains(
                "pub fn g (autocxx_LIMIT : i32) -> i32 { cxxbridge :: g (autocxx_LIMIT) }"
            ),
            "{out}"
        );
        assert!(out.contains("pub const LIMIT"), "{out}");
    }

    #[test]
    fn locals_named_like_unit_structs_statics_and_imports_are_renamed() {
        let out = renamed(vec![
            parse_quote! { pub struct f; },
            parse_quote! { pub struct E(pub u32); },
            parse_quote! { pub static G: i32 = 0; },
            parse_quote! { pub use bindgen::root::{a as r, space0}; },
            parse_quote! {
                impl S {
                    pub fn m(&self, f: &u8) -> u8 {
                        let E = *f;
                        let r = match Some(E) { Some(G) => G, _ => 0 };
                        let mut space0 = r;
                        space0
                    }
                }
            },
        ]);
        for name in ["f", "E", "G", "r", "space0"] {
            assert!(out.contains(&format!("autocxx_{name}")), "{name}: {out}");
        }
        assert!(!out.contains("(f)"), "{out}");
    }

    #[test]
    fn a_renamed_name_skips_names_already_taken() {
        let out = renamed(vec![
            parse_quote! { pub const f: u32 = 1; },
            parse_quote! { pub const autocxx_f: u32 = 2; },
            parse_quote! {
                fn g(f: u8, autocxx_f_: u8) -> u8 { f + autocxx_f_ }
            },
        ]);
        assert!(
            out.contains("fn g (autocxx_f__ : u8 , autocxx_f_ : u8)"),
            "{out}"
        );
    }

    #[test]
    fn field_shorthand_keeps_the_field_name() {
        let out = renamed(vec![
            parse_quote! { pub const x: u32 = 1; },
            parse_quote! {
                fn g(x: u32) -> P { let P { x } = P { x }; P { x } }
            },
        ]);
        assert!(
            out.contains("let P { x : autocxx_x } = P { x : autocxx_x }"),
            "{out}"
        );
    }

    #[test]
    fn modules_are_scopes_of_their_own() {
        let out = renamed(vec![
            parse_quote! { pub const f: u32 = 1; },
            parse_quote! {
                pub mod inner {
                    pub fn g(f: u32) -> u32 { f }
                }
            },
        ]);
        assert!(out.contains("pub fn g (f : u32) -> u32 { f }"), "{out}");
    }

    #[test]
    fn the_cxx_bridge_and_unrelated_names_are_left_alone() {
        let out = renamed(vec![
            parse_quote! { pub const f: u32 = 1; },
            parse_quote! {
                #[cxx::bridge]
                mod cxxbridge {
                    const f: u32 = 1;
                    fn h(f: u32) -> u32 { f }
                }
            },
            parse_quote! { fn k(g: u32) -> u32 { g + f } },
        ]);
        assert!(out.contains("fn h (f : u32) -> u32 { f }"), "{out}");
        assert!(out.contains("fn k (g : u32) -> u32 { g + f }"), "{out}");
    }

    #[test]
    fn imports_are_followed_to_what_they_name() {
        let out = renamed(vec![
            parse_quote! {
                mod bindgen {
                    pub mod root {
                        pub const LIMIT: u32 = 3;
                        pub struct Opaque { _p: u8 }
                        pub mod ns {
                            pub const STEP: u32 = 4;
                        }
                    }
                }
            },
            parse_quote! {
                #[cxx::bridge]
                mod cxxbridge {
                    unsafe extern "C++" {
                        fn size() -> usize;
                        type point = super::bindgen::root::point;
                    }
                }
            },
            parse_quote! { use bindgen::root; },
            parse_quote! { use super::ffi as output; },
            parse_quote! { pub use bindgen::root::{LIMIT, Opaque}; },
            parse_quote! { pub use cxxbridge::{point, size}; },
            parse_quote! {
                pub fn g(LIMIT: u32, Opaque: u32, size: u32, point: u32, output: u32, root: u32) -> u32 {
                    LIMIT + Opaque + size + point + output + root
                }
            },
            parse_quote! {
                pub mod ns {
                    use super::{cxxbridge, output};
                    pub use super::root::ns::STEP;
                    pub fn h(STEP: u32, output: u32, cxxbridge: u32) -> u32 {
                        STEP + output + cxxbridge
                    }
                }
            },
        ]);
        assert!(
            out.contains("pub fn g (autocxx_LIMIT : u32 , Opaque : u32 , size : u32 , point : u32 , output : u32 , root : u32)"),
            "{out}"
        );
        assert!(
            out.contains("pub fn h (autocxx_STEP : u32 , output : u32 , cxxbridge : u32)"),
            "{out}"
        );
    }

    #[test]
    fn an_import_from_outside_counts_as_capturing() {
        let out = renamed(vec![
            parse_quote! { pub use crate::Marker; },
            parse_quote! { fn g(Marker: u32) -> u32 { Marker } },
        ]);
        assert!(out.contains("fn g (autocxx_Marker : u32)"), "{out}");
    }
}
