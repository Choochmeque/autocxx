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
//!
//! The output depends only on the input: replacement names are handed out
//! in the order the bindings first appear, and the hash maps here are only
//! looked up, never iterated into the output.

use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
};

use proc_macro2::{Group, Spacing, TokenStream, TokenTree};
use quote::ToTokens;
use syn::{
    visit_mut::VisitMut, Expr, FieldPat, FieldValue, Fields, ForeignItem, Ident, ImplItem, Item,
    LitStr, Macro, Member, PatIdent, TraitItem, UseTree,
};

use super::tidy::is_cxx_bridge;
use crate::conversion::{
    generated_names,
    name_index::{LocalNames, OuterCandidates},
};
use counted::Counted;

/// How many imports a module name is followed through: generated imports
/// chain two or three deep.
const IMPORT_DEPTH: u8 = 8;

/// The macros whose string literals are format strings, which may name a
/// local in a placeholder.
const FORMAT_MACROS: &[&str] = &[
    "assert",
    "assert_eq",
    "assert_ne",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "eprint",
    "eprintln",
    "format",
    "format_args",
    "panic",
    "print",
    "println",
    "todo",
    "unimplemented",
    "unreachable",
    "write",
    "writeln",
];

/// Renames, in each function, method and default trait method of `items`
/// (the content of the module `ffi_mod_name`) and of the modules among them,
/// every binding named like a constant, static, unit or tuple struct declared
/// in or imported into the same module, along with each use of it, inside
/// macro invocations too: see [`rewrite_macro_tokens`]. The new name is
/// `autocxx_<name>`, with `_` appended while that is taken too.
///
/// An import is followed to what it names; one leaving `ffi_mod_name`, other
/// than for that module itself, or one it cannot follow, is taken to
/// capture. A glob import's names are unknown, and generated modules make
/// none. A binding made only inside a macro invocation is not seen.
pub(super) fn rename_captured_bindings(items: &mut [Item], ffi_mod_name: &str) {
    rename_counting(items, ffi_mod_name);
}

/// [`rename_captured_bindings`], giving the work done on its [`Counted`]
/// collections.
fn rename_counting(items: &mut [Item], ffi_mod_name: &str) -> usize {
    let examined = Cell::new(0);
    let mut tree = Tree::new(items, ffi_mod_name, &examined);
    let capturing = tree.capturing_names();
    rename_in_module(items, &mut Vec::new(), &capturing, &examined);
    examined.get()
}

fn rename_in_module(
    items: &mut [Item],
    path: &mut Vec<String>,
    capturing: &Counted<HashMap<Vec<String>, Counted<HashSet<String>>>>,
    examined: &Cell<usize>,
) {
    let empty = Counted::new(examined);
    let mut names = ModuleNames {
        capturing: capturing.get(path.as_slice()).unwrap_or(&empty),
        free: Counted::new(examined),
    };
    for item in items {
        match item {
            Item::Mod(m) if !is_cxx_bridge(m) => {
                if let Some((_, content)) = &mut m.content {
                    path.push(m.ident.to_string());
                    rename_in_module(content, path, capturing, examined);
                    path.pop();
                }
            }
            Item::Fn(f) => rename_in(&mut names, f, |v, f| v.visit_item_fn_mut(f)),
            Item::Impl(imp) => {
                for impl_item in &mut imp.items {
                    if let ImplItem::Fn(f) = impl_item {
                        rename_in(&mut names, f, |v, f| v.visit_impl_item_fn_mut(f));
                    }
                }
            }
            Item::Trait(t) => {
                for trait_item in &mut t.items {
                    if let TraitItem::Fn(f) = trait_item {
                        rename_in(&mut names, f, |v, f| v.visit_trait_item_fn_mut(f));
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

/// The collections the pass looks names up in, which count the work done on
/// them so that a test can bound it: each lookup, membership test and
/// insertion counts one, an iteration one per item. Their content is reached
/// only through these, so no scan goes uncounted.
mod counted {
    use std::{
        borrow::Borrow,
        cell::Cell,
        collections::{HashMap, HashSet},
        hash::Hash,
    };

    pub(super) struct Counted<'c, C> {
        inner: C,
        examined: &'c Cell<usize>,
    }

    impl<'c, C: Default> Counted<'c, C> {
        pub(super) fn new(examined: &'c Cell<usize>) -> Self {
            Self {
                inner: C::default(),
                examined,
            }
        }
    }

    impl<C> Counted<'_, C> {
        fn count(&self) {
            self.examined.set(self.examined.get() + 1);
        }

        pub(super) fn iter<'s>(&'s self) -> impl Iterator<Item = <&'s C as IntoIterator>::Item>
        where
            &'s C: IntoIterator,
        {
            let examined: &'s Cell<usize> = self.examined;
            self.inner
                .into_iter()
                .inspect(move |_| examined.set(examined.get() + 1))
        }
    }

    impl<K: Eq + Hash, V> Counted<'_, HashMap<K, V>> {
        pub(super) fn get<Q: Eq + Hash + ?Sized>(&self, key: &Q) -> Option<&V>
        where
            K: Borrow<Q>,
        {
            self.count();
            self.inner.get(key)
        }

        pub(super) fn contains_key<Q: Eq + Hash + ?Sized>(&self, key: &Q) -> bool
        where
            K: Borrow<Q>,
        {
            self.count();
            self.inner.contains_key(key)
        }

        pub(super) fn insert(&mut self, key: K, value: V) {
            self.count();
            self.inner.insert(key, value);
        }

        /// The value of `key`, inserting the default first if there is none.
        pub(super) fn value_mut(&mut self, key: K) -> &mut V
        where
            V: Default,
        {
            self.count();
            self.inner.entry(key).or_default()
        }
    }

    impl<T: Eq + Hash> Counted<'_, HashSet<T>> {
        pub(super) fn contains<Q: Eq + Hash + ?Sized>(&self, value: &Q) -> bool
        where
            T: Borrow<Q>,
        {
            self.count();
            self.inner.contains(value)
        }

        pub(super) fn insert(&mut self, value: T) {
            self.count();
            self.inner.insert(value);
        }
    }

    impl<T> Counted<'_, Vec<T>> {
        pub(super) fn push(&mut self, value: T) {
            self.count();
            self.inner.push(value);
        }
    }
}

/// What one module declares and imports, by name.
struct ModuleIndex<'c> {
    /// A `#[cxx::bridge]` module, which declares only functions and types.
    bridge: bool,
    /// Each declared name, and whether a declaration of it captures.
    declared: Counted<'c, HashMap<String, bool>>,
    /// The paths each imported name comes from.
    imports: Counted<'c, HashMap<String, Vec<Vec<String>>>>,
    /// Every declared or imported name, first appearance first.
    names: Counted<'c, Vec<String>>,
    /// The modules declared here, with their content.
    children: Counted<'c, HashSet<String>>,
}

impl<'c> ModuleIndex<'c> {
    fn of(items: &[Item], bridge: bool, examined: &'c Cell<usize>) -> Self {
        let mut index = Self {
            bridge,
            declared: Counted::new(examined),
            imports: Counted::new(examined),
            names: Counted::new(examined),
            children: Counted::new(examined),
        };
        for item in items {
            match item {
                Item::Const(c) => index.declare(&c.ident, true),
                Item::Static(s) => index.declare(&s.ident, true),
                Item::Struct(s) => index.declare(&s.ident, !matches!(s.fields, Fields::Named(_))),
                Item::ForeignMod(foreign) => {
                    for foreign_item in &foreign.items {
                        match foreign_item {
                            ForeignItem::Static(s) => index.declare(&s.ident, true),
                            ForeignItem::Fn(f) => index.declare(&f.sig.ident, false),
                            ForeignItem::Type(t) => index.declare(&t.ident, false),
                            _ => {}
                        }
                    }
                }
                Item::Use(u) => {
                    for (segments, bound) in use_leaves(&u.tree) {
                        if !index.declared.contains_key(&bound)
                            && !index.imports.contains_key(&bound)
                        {
                            index.names.push(bound.clone());
                        }
                        index.imports.value_mut(bound).push(segments);
                    }
                }
                Item::Mod(m) => {
                    index.declare(&m.ident, false);
                    if m.content.is_some() {
                        index.children.insert(m.ident.to_string());
                    }
                }
                Item::Fn(f) => index.declare(&f.sig.ident, false),
                Item::Enum(e) => index.declare(&e.ident, false),
                Item::Type(t) => index.declare(&t.ident, false),
                Item::Trait(t) => index.declare(&t.ident, false),
                Item::Union(u) => index.declare(&u.ident, false),
                _ => {}
            }
        }
        index
    }

    fn declare(&mut self, ident: &Ident, captures: bool) {
        let name = ident.to_string();
        if !self.declared.contains_key(&name) && !self.imports.contains_key(&name) {
            self.names.push(name.clone());
        }
        *self.declared.value_mut(name) |= captures;
    }
}

/// The generated modules, indexed for following imports.
struct Tree<'a> {
    modules: Counted<'a, HashMap<Vec<String>, ModuleIndex<'a>>>,
    /// Every module's path, outermost first, in the order written.
    order: Vec<Vec<String>>,
    ffi: &'a str,
    /// Whether a name in a module captures, as found so far.
    known: Counted<'a, HashMap<(Vec<String>, String), bool>>,
    examined: &'a Cell<usize>,
}

impl<'a> Tree<'a> {
    fn new(items: &[Item], ffi: &'a str, examined: &'a Cell<usize>) -> Self {
        fn walk<'a>(
            items: &[Item],
            bridge: bool,
            path: &mut Vec<String>,
            modules: &mut Counted<'a, HashMap<Vec<String>, ModuleIndex<'a>>>,
            order: &mut Vec<Vec<String>>,
            examined: &'a Cell<usize>,
        ) {
            modules.insert(path.clone(), ModuleIndex::of(items, bridge, examined));
            order.push(path.clone());
            for item in items {
                if let Item::Mod(m) = item {
                    if let Some((_, content)) = &m.content {
                        path.push(m.ident.to_string());
                        walk(content, is_cxx_bridge(m), path, modules, order, examined);
                        path.pop();
                    }
                }
            }
        }
        let mut modules = Counted::new(examined);
        let mut order = Vec::new();
        walk(
            items,
            false,
            &mut Vec::new(),
            &mut modules,
            &mut order,
            examined,
        );
        Self {
            modules,
            order,
            ffi,
            known: Counted::new(examined),
            examined,
        }
    }

    /// For each module, the names a bare identifier pattern would resolve
    /// to.
    fn capturing_names(
        &mut self,
    ) -> Counted<'a, HashMap<Vec<String>, Counted<'a, HashSet<String>>>> {
        let mut capturing: Counted<HashMap<_, _>> = Counted::new(self.examined);
        for path in self.order.clone() {
            let names: Vec<String> = self
                .modules
                .get(&path)
                .filter(|index| !index.bridge)
                .map(|index| index.names.iter().cloned().collect())
                .unwrap_or_default();
            let mut found: Counted<HashSet<String>> = Counted::new(self.examined);
            for name in names {
                if self.name_captures(&path, &name) {
                    found.insert(name);
                }
            }
            capturing.insert(path, found);
        }
        capturing
    }

    /// Whether `name` in the module at `path` would capture a pattern: a
    /// constant, a static, a unit or tuple struct, an import of one, or a
    /// name not declared there at all. Nothing in a `#[cxx::bridge]` module
    /// does.
    fn name_captures(&mut self, path: &[String], name: &str) -> bool {
        let key = (path.to_vec(), name.to_string());
        if let Some(known) = self.known.get(&key) {
            return *known;
        }
        // An import leading back here, while it is being followed, captures.
        self.known.insert(key.clone(), true);
        let (declared, imports) = match self.modules.get(path) {
            None => (None, Vec::new()),
            Some(index) if index.bridge => (Some(false), Vec::new()),
            Some(index) => (
                index.declared.get(name).copied(),
                index.imports.get(name).cloned().unwrap_or_default(),
            ),
        };
        let captures = declared == Some(true)
            || imports
                .iter()
                .any(|segments| self.import_captures(path, segments))
            || (declared.is_none() && imports.is_empty());
        self.known.insert(key, captures);
        captures
    }

    /// Whether the item `segments` names, imported into the module at
    /// `from`, would capture a pattern of its name.
    fn import_captures(&mut self, from: &[String], segments: &[String]) -> bool {
        let Some((leaf, prefix)) = segments.split_last() else {
            return true;
        };
        match self.resolve_module(from, prefix, IMPORT_DEPTH) {
            Some(Place::Inside(module)) => self.name_captures(&module, leaf),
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
        let index = self.modules.get(path)?;
        if index.children.contains(name) {
            let mut child = path.to_vec();
            child.push(name.to_string());
            return Some(Place::Inside(child));
        }
        let depth = depth.checked_sub(1)?;
        let segments = index.imports.get(name)?.first()?;
        let (leaf, prefix) = segments.split_last()?;
        match self.resolve_module(path, prefix, depth)? {
            Place::Inside(module) => self.child_module(&module, leaf, depth),
            Place::Outside => (leaf == self.ffi).then_some(Place::Inside(Vec::new())),
        }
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

/// The capturing names of one module, shared by the functions in it.
struct ModuleNames<'m, 'c> {
    /// Borrowed for the whole walk of the module, so it cannot change under
    /// `free`.
    capturing: &'m Counted<'c, HashSet<String>>,
    /// For each stem, which fixes the sequence of candidates, the places in
    /// it `capturing` leaves free: see [`OuterCandidates`].
    free: Counted<'c, HashMap<String, OuterCandidates>>,
}

impl ModuleNames<'_, '_> {
    fn replacement(&mut self, locals: &mut LocalNames, name: &str) -> String {
        let stem = format!("autocxx_{name}");
        let capturing = self.capturing;
        let free = self.free.value_mut(stem.clone());
        locals.allocate_from(
            free,
            |n| generated_names::trailing_underscores(&stem, n),
            |candidate| capturing.contains(candidate),
        )
    }
}

fn rename_in<T: ToTokens>(
    names: &mut ModuleNames,
    node: &mut T,
    visit: impl Fn(&mut dyn VisitMut, &mut T),
) {
    let mut captured = Captured {
        capturing: names.capturing,
        seen: HashSet::new(),
        names: Vec::new(),
    };
    visit(&mut captured, node);
    if captured.names.is_empty() {
        return;
    }
    let mut taken = HashSet::new();
    idents_in(node.to_token_stream(), &mut taken);
    let mut locals = LocalNames::past(taken);
    let mut renames = HashMap::new();
    for name in captured.names {
        let fresh = names.replacement(&mut locals, &name);
        renames.insert(name, Ident::new(&fresh, proc_macro2::Span::call_site()));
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

/// Collects the bindings named in `capturing`, first appearance first.
struct Captured<'c> {
    capturing: &'c Counted<'c, HashSet<String>>,
    seen: HashSet<String>,
    names: Vec<String>,
}

impl VisitMut for Captured<'_> {
    fn visit_pat_ident_mut(&mut self, pat: &mut PatIdent) {
        let name = pat.ident.to_string();
        if self.capturing.contains(&name) && self.seen.insert(name.clone()) {
            self.names.push(name);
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

    fn visit_macro_mut(&mut self, mac: &mut Macro) {
        let format = mac
            .path
            .segments
            .last()
            .is_some_and(|segment| FORMAT_MACROS.iter().any(|name| segment.ident == name));
        mac.tokens = rewrite_macro_tokens(mac.tokens.clone(), self.0, format, true);
    }
}

/// Renames, in a macro invocation's tokens, each identifier which reads a
/// renamed binding, and in a format macro each placeholder naming one.
///
/// An identifier is taken to read a binding unless it
/// - follows `::`, a single `.` (a field or method, not the end of `..`) or
///   `'` (a lifetime or label);
/// - comes before `:` (a path, or a field or argument name) or `!` (a macro);
/// - in a format macro's own arguments, comes first in an argument and before
///   a lone `=`: a named argument.
///
/// A format macro's string literals have each `{name}` and `{name:..}`
/// naming a renamed binding renamed, unless a named argument of the
/// invocation has that name; `{{` is left alone. A struct literal's
/// shorthand field inside a macro would lose its field name: generated code
/// writes none.
fn rewrite_macro_tokens(
    tokens: TokenStream,
    renames: &HashMap<String, Ident>,
    format: bool,
    top_level: bool,
) -> TokenStream {
    let tokens: Vec<TokenTree> = tokens.into_iter().collect();
    let named_arguments = format && top_level;
    let named: HashSet<String> = if named_arguments {
        tokens
            .iter()
            .enumerate()
            .filter(|(i, _)| is_named_argument(&tokens, *i))
            .map(|(_, token)| token.to_string())
            .collect()
    } else {
        HashSet::new()
    };
    let mut out = Vec::with_capacity(tokens.len());
    for (i, token) in tokens.iter().enumerate() {
        out.push(match token {
            TokenTree::Ident(ident) => match renames.get(&ident.to_string()) {
                Some(replacement)
                    if reads_binding(&tokens, i)
                        && !(named_arguments && is_named_argument(&tokens, i)) =>
                {
                    let mut replacement = replacement.clone();
                    replacement.set_span(ident.span());
                    TokenTree::Ident(replacement)
                }
                _ => token.clone(),
            },
            TokenTree::Group(group) => {
                let mut rewritten = Group::new(
                    group.delimiter(),
                    rewrite_macro_tokens(group.stream(), renames, format, false),
                );
                rewritten.set_span(group.span());
                TokenTree::Group(rewritten)
            }
            TokenTree::Literal(literal) if format => {
                rewrite_format_string(literal, renames, &named).unwrap_or_else(|| token.clone())
            }
            TokenTree::Punct(_) | TokenTree::Literal(_) => token.clone(),
        });
    }
    out.into_iter().collect()
}

fn is_punct(token: Option<&TokenTree>, ch: char) -> bool {
    matches!(token, Some(TokenTree::Punct(punct)) if punct.as_char() == ch)
}

/// See [`rewrite_macro_tokens`].
fn reads_binding(tokens: &[TokenTree], i: usize) -> bool {
    let before = i.checked_sub(1).and_then(|j| tokens.get(j));
    let before_that = i.checked_sub(2).and_then(|j| tokens.get(j));
    let after = tokens.get(i + 1);
    let field = is_punct(before, '.')
        && !matches!(before_that, Some(TokenTree::Punct(punct))
            if punct.as_char() == '.' && punct.spacing() == Spacing::Joint);
    !(is_punct(before, ':')
        || is_punct(before, '\'')
        || field
        || is_punct(after, ':')
        || is_punct(after, '!'))
}

/// Whether the token at `i` names a format macro's argument: an identifier
/// starting an argument, before a lone `=`.
fn is_named_argument(tokens: &[TokenTree], i: usize) -> bool {
    let starts_argument = i
        .checked_sub(1)
        .and_then(|j| tokens.get(j))
        .is_none_or(|before| is_punct(Some(before), ','));
    matches!(tokens.get(i), Some(TokenTree::Ident(_)))
        && starts_argument
        && matches!(tokens.get(i + 1), Some(TokenTree::Punct(punct))
            if punct.as_char() == '=' && punct.spacing() == Spacing::Alone)
}

/// The string literal with its placeholders renamed, where one changes.
fn rewrite_format_string(
    literal: &proc_macro2::Literal,
    renames: &HashMap<String, Ident>,
    named: &HashSet<String>,
) -> Option<TokenTree> {
    let string: LitStr = syn::parse2(TokenTree::Literal(literal.clone()).into()).ok()?;
    let value = string.value();
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    let mut changed = false;
    while let Some(c) = chars.next() {
        out.push(c);
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                out.push('{');
            }
            '{' => {
                let mut argument = String::new();
                while let Some(&next) = chars.peek() {
                    if next == '}' || next == ':' {
                        break;
                    }
                    argument.push(next);
                    chars.next();
                }
                match renames.get(&argument) {
                    Some(replacement) if !named.contains(&argument) => {
                        out.push_str(&replacement.to_string());
                        changed = true;
                    }
                    _ => out.push_str(&argument),
                }
            }
            _ => {}
        }
    }
    changed.then(|| {
        let mut rewritten = LitStr::new(&out, string.span())
            .to_token_stream()
            .into_iter();
        rewritten
            .next()
            .unwrap_or_else(|| TokenTree::Literal(literal.clone()))
    })
}

#[cfg(test)]
mod tests {
    use super::{rename_captured_bindings, rename_counting};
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

    #[test]
    fn macro_arguments_are_renamed_where_they_read_the_binding() {
        let out = renamed(vec![
            parse_quote! { pub const value: u32 = 1; },
            parse_quote! { pub const x: u32 = 2; },
            parse_quote! {
                fn g(value: u8, x: u8) -> u8 {
                    ::core::assert!(value < 3, "{} {value} {value:?} {{value}}", value);
                    m!(self.value, a::value, value!(), value::B, 'value: loop {}, 0..value, x = value);
                    ::std::println!("{x} {value}", x = value);
                    value
                }
            },
        ]);
        assert!(
            out.contains(
                r#":: core :: assert ! (autocxx_value < 3 , "{} {autocxx_value} {autocxx_value:?} {{value}}" , autocxx_value)"#
            ),
            "{out}"
        );
        assert!(
            out.contains(
                "m ! (self . value , a :: value , value ! () , value :: B , 'value : loop { } , 0 .. autocxx_value , autocxx_x = autocxx_value)"
            ),
            "{out}"
        );
        assert!(
            out.contains(r#":: std :: println ! ("{x} {autocxx_value}" , x = autocxx_value)"#),
            "{out}"
        );
    }

    #[test]
    fn replacement_names_follow_the_order_bindings_appear_in() {
        let out = renamed(vec![
            parse_quote! { pub const f: u32 = 1; },
            parse_quote! { pub const f_: u32 = 2; },
            parse_quote! { pub const autocxx_f: u32 = 3; },
            parse_quote! { fn g(f: i32, f_: i32) -> i32 { f - f_ } },
            parse_quote! { fn h(f_: i32, f: i32) -> i32 { f - f_ } },
        ]);
        assert!(
            out.contains(
                "fn g (autocxx_f_ : i32 , autocxx_f__ : i32) -> i32 { autocxx_f_ - autocxx_f__ }"
            ),
            "{out}"
        );
        assert!(
            out.contains(
                "fn h (autocxx_f_ : i32 , autocxx_f__ : i32) -> i32 { autocxx_f__ - autocxx_f_ }"
            ),
            "{out}"
        );
    }

    /// The items of a module importing `count` constants from a nested one,
    /// with `functions` functions taking parameters named like some of them.
    fn many_imported_constants(count: usize, functions: usize) -> Vec<Item> {
        let consts = (0..count).map(|n| {
            let id = quote::format_ident!("C{}", n);
            quote::quote! { pub const #id: u32 = 0; }
        });
        let mut items: Vec<Item> = vec![parse_quote! {
            mod bindgen {
                pub mod root {
                    #(#consts)*
                }
            }
        }];
        items.extend((0..count).map(|n| {
            let id = quote::format_ident!("C{}", n);
            parse_quote! { pub use bindgen::root::#id; }
        }));
        items.extend((0..functions).map(|n| {
            let f = quote::format_ident!("f{}", n);
            let id = quote::format_ident!("C{}", n * (count / functions));
            parse_quote! { pub fn #f(#id: u32, other: u32) -> u32 { #id + other } }
        }));
        items
    }

    /// The renaming does a bounded amount of work on its collections per
    /// constant; a lookup scanning a module's names instead does work
    /// growing with the module.
    #[test]
    fn many_imported_constants_take_linear_work() {
        const PER_CONSTANT: usize = 50;
        let mut out = Vec::new();
        for count in [2_500, 10_000] {
            let mut items = many_imported_constants(count, 10);
            let examined = rename_counting(&mut items, "ffi");
            println!(
                "captured_bindings over {count} imported constants: {examined} entries examined"
            );
            assert!(
                examined <= PER_CONSTANT * count,
                "{count} imported constants: {examined} entries examined, over {PER_CONSTANT} per constant"
            );
            out = items;
        }
        let out = out
            .iter()
            .rev()
            .take(10)
            .map(|item| item.to_token_stream().to_string())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            out.contains("pub fn f9 (autocxx_C9000 : u32 , other : u32)"),
            "{out}"
        );
    }

    /// Each function naming a constant looks the module's capturing names
    /// up rather than copying them.
    #[test]
    fn many_capturing_functions_take_linear_work() {
        const PER_CONSTANT: usize = 50;
        for count in [2_500, 10_000] {
            let mut items = many_imported_constants(count, count);
            let examined = rename_counting(&mut items, "ffi");
            println!(
                "captured_bindings over {count} imported constants and functions: {examined} entries examined"
            );
            assert!(
                examined <= PER_CONSTANT * count,
                "{count} imported constants and functions: {examined} entries examined, over {PER_CONSTANT} per constant"
            );
            let last = items
                .last()
                .map(|item| item.to_token_stream().to_string())
                .expect("the fixture ends with a function");
            let expected = format!("pub fn f{0} (autocxx_C{0} : u32 , other : u32)", count - 1);
            assert!(last.contains(&expected), "{last}");
        }
    }

    /// Each function's replacement is the first candidate neither the module
    /// nor the function holds, wherever the function's own names fall around
    /// the first one the module leaves free.
    #[test]
    fn replacements_are_the_first_free_in_the_module_and_the_function() {
        let out = renamed(vec![
            parse_quote! { pub const x: u32 = 0; },
            parse_quote! { pub const autocxx_x: u32 = 0; },
            parse_quote! { pub const autocxx_x_: u32 = 0; },
            parse_quote! { pub const autocxx_x____: u32 = 0; },
            parse_quote! { fn h(x: u32) -> u32 { m::autocxx_x_(x) } },
            parse_quote! { fn g(x: u32) -> u32 { m::autocxx_x__(m::autocxx_x___(x)) } },
            parse_quote! { fn k(x: u32) -> u32 { m::autocxx_x__(x) } },
        ]);
        for expected in [
            "fn h (autocxx_x__ : u32)",
            "fn g (autocxx_x_____ : u32)",
            "fn k (autocxx_x___ : u32)",
        ] {
            assert!(out.contains(expected), "{expected}: {out}");
        }
    }

    /// The constant `x`, `count` constants `autocxx_x` with no to `count - 1`
    /// underscores, then `count` functions each taking a parameter `x`.
    fn many_colliding_replacements(count: usize) -> Vec<Item> {
        let mut items: Vec<Item> = vec![parse_quote! { pub const x: u32 = 0; }];
        items.extend((0..count).map(|n| {
            let id = quote::format_ident!("autocxx_x{}", "_".repeat(n));
            parse_quote! { pub const #id: u32 = 0; }
        }));
        items.extend((0..count).map(|n| {
            let f = quote::format_ident!("f{}", n);
            parse_quote! { pub fn #f(x: u32) -> u32 { x } }
        }));
        items
    }

    /// Functions renaming one name past many taken replacements ask the
    /// module about each candidate once between them.
    #[test]
    fn many_colliding_replacements_take_linear_work() {
        const PER_ITEM: usize = 50;
        for count in [500, 2_000] {
            let mut items = many_colliding_replacements(count);
            let examined = rename_counting(&mut items, "ffi");
            println!(
                "captured_bindings over {count} taken replacements and functions: {examined} entries examined"
            );
            assert!(
                examined <= PER_ITEM * 2 * count,
                "{count} taken replacements and functions: {examined} entries examined, over {PER_ITEM} per item"
            );
            let last = items
                .last()
                .map(|item| item.to_token_stream().to_string())
                .expect("the fixture ends with a function");
            let expected = format!(
                "pub fn f{} (autocxx_x{} : u32)",
                count - 1,
                "_".repeat(count)
            );
            assert!(last.contains(&expected), "{last}");
        }
    }

    /// The constant `x` and `count` constants `autocxx_x_` to `autocxx_x`
    /// with `count` underscores, then `count` functions each taking `x` and
    /// `autocxx_x`, which the module leaves free.
    fn many_replacements_past_a_gap(count: usize) -> Vec<Item> {
        let mut items: Vec<Item> = vec![parse_quote! { pub const x: u32 = 0; }];
        items.extend((1..=count).map(|n| {
            let id = quote::format_ident!("autocxx_x{}", "_".repeat(n));
            parse_quote! { pub const #id: u32 = 0; }
        }));
        items.extend((0..count).map(|n| {
            let f = quote::format_ident!("f{}", n);
            parse_quote! { pub fn #f(x: u32, autocxx_x: u32) -> u32 { x + autocxx_x } }
        }));
        items
    }

    /// Functions whose own names take the candidates the module leaves free
    /// ask the module about each candidate once between them.
    #[test]
    fn many_replacements_past_a_gap_take_linear_work() {
        const PER_ITEM: usize = 50;
        for count in [500, 2_000] {
            let mut items = many_replacements_past_a_gap(count);
            let examined = rename_counting(&mut items, "ffi");
            println!(
                "captured_bindings over {count} replacements past a gap and functions: {examined} entries examined"
            );
            assert!(
                examined <= PER_ITEM * 2 * count,
                "{count} replacements past a gap and functions: {examined} entries examined, over {PER_ITEM} per item"
            );
            let last = items
                .last()
                .map(|item| item.to_token_stream().to_string())
                .expect("the fixture ends with a function");
            let expected = format!(
                "pub fn f{} (autocxx_x{} : u32 , autocxx_x : u32)",
                count - 1,
                "_".repeat(count + 1)
            );
            assert!(last.contains(&expected), "{last}");
        }
    }
}
