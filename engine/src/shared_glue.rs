// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! C++ types and functions whose cxx support several `include_cpp!` blocks
//! each define.
//!
//! cxx spells that support's symbols from names alone: `impl UniquePtr<T> {}`
//! from the C++ name of `T`, a function bound without a wrapper from its
//! namespace, its class and its Rust name. Two bridges which share one define
//! the same symbols, which GNU ld, lld and the MSVC linker reject. Read from
//! the generated bridge, so that only what is emitted counts: a type imported
//! with `extern_cpp_type!` has no such impls, and a holder each block names
//! for itself, or a function wrapper, has a name of its own.

use crate::conversion::{CppName, ScopeKind};
use indexmap::map::IndexMap;
use std::fmt::Write as _;
use syn::{
    Attribute, Expr, FnArg, ForeignItem, GenericArgument, Item, ItemMod, ItemType, Lit, Meta,
    PathArguments, ReceiverKind, Signature, Type, UseTree,
};

/// The bridge impls whose C++ support cxx names after the C++ type.
const GLUE_HOLDERS: [&str; 4] = ["UniquePtr", "SharedPtr", "WeakPtr", "CxxVector"];

/// The book section on importing a type a `concrete!` directive names.
const OPAQUE_SECTION: &str = "In several include_cpp! blocks";

/// The book page on importing a class.
const CLASS_SECTION: &str = "Structuring a large codebase";

/// A type whose cxx support one block's bridge defines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlueType {
    /// The C++ name cxx spells the symbols from: namespace and name.
    symbol_name: String,
    /// The C++ spelling a directive importing the type takes.
    cpp_name: String,
    /// The type's path inside the block's mod.
    rust_path: String,
    /// Declared to cxx as `type T;`, so importable only as an opaque type.
    opaque: bool,
    /// Generated only because a holder or a map of the block holds it.
    held_only: bool,
}

/// A function bound without a wrapper, whose cxx support one block's bridge
/// defines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlueFn {
    /// What cxx spells the symbol from: namespace, class and Rust name.
    symbol_name: String,
    /// The function's C++ name, for the diagnostic.
    cpp_name: String,
    /// The class of a member function.
    class: Option<GlueType>,
}

/// What one block's bridge defines under names another bridge could share.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Glue {
    pub types: Vec<GlueType>,
    pub functions: Vec<GlueFn>,
}

/// One generated block, as a diagnostic names it.
#[derive(Debug, Clone)]
pub struct BlockGlue {
    /// The block's mod name.
    pub mod_name: String,
    /// The file the block is written in, as the user named it.
    pub file: String,
    /// The `mod`s around the block within that file, `::`-separated.
    pub scope: String,
    /// What the block's bridge defines.
    pub glue: Glue,
}

impl BlockGlue {
    fn location(&self) -> String {
        if self.scope.is_empty() {
            self.file.clone()
        } else {
            format!("mod {} in {}", self.scope, self.file)
        }
    }

    /// `path` within this block's mod, as a path from the module of its file.
    fn path_to(&self, path: &str) -> String {
        let scope = if self.scope.is_empty() {
            String::new()
        } else {
            format!("{}::", self.scope)
        };
        format!(
            "<module of {}>::{scope}{}::{path}",
            self.file, self.mod_name
        )
    }
}

/// Support several blocks define: errors for what no linker of the three
/// accepts, warnings for a class some of them generate only because a holder
/// or a map holds it.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SharedGlue {
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

/// What the bridge in `item_mod` defines under names another bridge could
/// share. `concrete_spelling` gives the C++ spelling a `concrete!` name
/// stands for, and `held_only` says, from its bridge name, whether a type is
/// generated only because a holder or a map holds it.
pub fn glue_of(
    item_mod: &ItemMod,
    concrete_spelling: impl Fn(&str) -> Option<String>,
    held_only: impl Fn(&str) -> bool,
) -> Glue {
    let Some(bridge) = find_bridge(item_mod) else {
        return Glue::default();
    };
    let mut impld: Vec<String> = Vec::new();
    for item in bridge {
        if let Some(id) = glue_impl_target(item) {
            if !impld.contains(&id) {
                impld.push(id);
            }
        }
    }
    let mut reexported = Vec::new();
    if let Some((_, items)) = &item_mod.content {
        bridge_reexports(items, &[], &mut reexported);
    }
    let mut declared: Vec<(String, GlueType)> = Vec::new();
    let mut fns: Vec<(Vec<Attribute>, Signature, Option<String>)> = Vec::new();
    for item in bridge {
        let Item::ForeignMod(foreign_mod) = item else {
            continue;
        };
        if foreign_mod
            .abi
            .name
            .as_ref()
            .is_some_and(|abi| abi.value() != "C++")
        {
            continue;
        }
        let block_ns = string_attr(&foreign_mod.attrs, "namespace");
        for foreign in &foreign_mod.items {
            if let Some((attrs, sig)) = declared_fn(foreign) {
                fns.push((attrs, sig, block_ns.clone()));
                continue;
            }
            let Some((ident, attrs, alias)) = declared_type(foreign) else {
                continue;
            };
            let ns = string_attr(&attrs, "namespace").or_else(|| block_ns.clone());
            let name = string_attr(&attrs, "cxx_name").unwrap_or_else(|| ident.clone());
            let symbol_name = ns
                .as_ref()
                .map_or_else(|| name.clone(), |ns| attribute_scoped(ns, &name));
            let concrete = concrete_spelling(&ident);
            let glue = GlueType {
                cpp_name: concrete.clone().unwrap_or_else(|| symbol_name.clone()),
                symbol_name,
                opaque: concrete.is_some() || alias.is_none(),
                held_only: held_only(&ident),
                rust_path: alias
                    .or_else(|| {
                        reexported
                            .iter()
                            .find(|(bridge_id, _)| *bridge_id == ident)
                            .map(|(_, path)| path.clone())
                    })
                    .unwrap_or_else(|| ident.clone()),
            };
            declared.push((ident, glue));
        }
    }
    let functions = fns
        .into_iter()
        .map(|(attrs, sig, block_ns)| glue_fn(&attrs, &sig, block_ns, &declared))
        .collect();
    Glue {
        types: declared
            .into_iter()
            .filter(|(ident, _)| impld.contains(ident))
            .map(|(_, glue)| glue)
            .collect(),
        functions,
    }
}

/// A function declaration of the bridge, as cxx names its symbol.
fn glue_fn(
    attrs: &[Attribute],
    sig: &Signature,
    block_ns: Option<String>,
    declared: &[(String, GlueType)],
) -> GlueFn {
    let ns = string_attr(attrs, "namespace").or(block_ns);
    let self_type = string_attr(attrs, "Self").or_else(|| receiver_ident(sig));
    let class = self_type.as_ref().and_then(|ident| {
        declared
            .iter()
            .find(|(declared_ident, _)| declared_ident == ident)
            .map(|(_, glue)| glue.clone())
    });
    let class_cxx_name = class.as_ref().map_or_else(
        || self_type.clone().unwrap_or_default(),
        |class| {
            class
                .symbol_name
                .rsplit("::")
                .next()
                .unwrap_or_default()
                .to_string()
        },
    );
    let ident = sig.ident.to_string();
    let symbol_name = [
        ns.clone().unwrap_or_default(),
        class_cxx_name,
        ident.clone(),
    ]
    .join("$");
    let name = string_attr(attrs, "cxx_name").unwrap_or(ident);
    let cpp_name = match (&class, &self_type, &ns) {
        (Some(class), _, _) => attribute_scoped(&class.cpp_name, &name),
        (None, Some(self_type), _) => attribute_scoped(self_type, &name),
        (None, None, Some(ns)) => attribute_scoped(ns, &name),
        (None, None, None) => name,
    };
    GlueFn {
        symbol_name,
        cpp_name,
        class,
    }
}

/// The type a method's `self` names, behind a reference or a `Pin`.
/// `name` inside `scope`, a namespace or class as a cxx attribute or the
/// bridge writes it, kept as written.
fn attribute_scoped(scope: &str, name: &str) -> String {
    CppName::in_scopes(ScopeKind::Namespace, [scope], name).written()
}

fn receiver_ident(sig: &Signature) -> Option<String> {
    let FnArg::Receiver(receiver) = sig.inputs.first()? else {
        return None;
    };
    let ReceiverKind::Typed(_, ty) = &receiver.kind else {
        return None;
    };
    let mut ty = ty.as_ref();
    loop {
        match ty {
            Type::Reference(reference) => ty = &reference.elem,
            Type::Path(path) => {
                let segment = path.path.segments.last()?;
                match &segment.arguments {
                    PathArguments::None => return Some(segment.ident.to_string()),
                    PathArguments::AngleBracketed(args) => match args.args.first()? {
                        GenericArgument::Type(inner) => ty = inner,
                        _ => return None,
                    },
                    PathArguments::Parenthesized(_) => return None,
                }
            }
            _ => return None,
        }
    }
}

/// A block of `file` generating the class `name`, for other modules' tests.
#[cfg(test)]
pub fn block_generating(mod_name: &str, file: &str, name: &str, held_only: bool) -> BlockGlue {
    BlockGlue {
        mod_name: mod_name.to_string(),
        file: file.to_string(),
        scope: String::new(),
        glue: Glue {
            types: vec![GlueType {
                symbol_name: name.to_string(),
                cpp_name: name.to_string(),
                rust_path: name.to_string(),
                opaque: false,
                held_only,
            }],
            functions: Vec::new(),
        },
    }
}

/// One block's definition of a symbol another block defines too.
struct Owner<'a, T> {
    /// Where the block is in the list the caller gave.
    index: usize,
    block: &'a BlockGlue,
    glue: &'a T,
}

/// What several of `blocks` define alike, reported only where one of the
/// blocks from `first_new` on is among them. Errors and warnings are each in
/// order of the name cxx spells the symbols from.
pub fn shared_glue(blocks: &[BlockGlue], first_new: usize) -> SharedGlue {
    let mut types: IndexMap<&str, Vec<Owner<'_, GlueType>>> = IndexMap::new();
    let mut fns: IndexMap<&str, Vec<Owner<'_, GlueFn>>> = IndexMap::new();
    for (index, block) in blocks.iter().enumerate() {
        for glue in &block.glue.types {
            types
                .entry(glue.symbol_name.as_str())
                .or_default()
                .push(Owner { index, block, glue });
        }
        for glue in &block.glue.functions {
            fns.entry(glue.symbol_name.as_str())
                .or_default()
                .push(Owner { index, block, glue });
        }
    }
    types.sort_keys();
    fns.sort_keys();
    let mut found = SharedGlue::default();
    let mut refused_types = Vec::new();
    for (symbol, owners) in &types {
        if !owners.iter().any(|owner| owner.index >= first_new) {
            continue;
        }
        let generated = owners.iter().filter(|owner| !owner.glue.held_only).count();
        if generated > 1 {
            if let Some(error) = type_error(owners) {
                refused_types.push(*symbol);
                found.errors.push(single_line(&error));
            }
        } else if let Some(warning) = type_warning(owners) {
            found.warnings.push(single_line(&warning));
        }
    }
    for owners in fns.values() {
        let class_refused = owners.iter().any(|owner| {
            owner
                .glue
                .class
                .as_ref()
                .is_some_and(|class| refused_types.contains(&class.symbol_name.as_str()))
        });
        if class_refused || !owners.iter().any(|owner| owner.index >= first_new) {
            continue;
        }
        if let Some(error) = fn_error(owners) {
            found.errors.push(single_line(&error));
        }
    }
    found
}

/// `text` with each line break replaced by a space: a build script's
/// `cargo:warning=` directive ends at the first one, and the rest would be
/// read as a directive of its own.
fn single_line(text: &str) -> String {
    text.replace(['\r', '\n'], " ")
}

/// Several blocks defining one symbol, as a diagnostic names them.
struct Listed<'a, T> {
    /// Every block, with where it is.
    list: String,
    first: &'a BlockGlue,
    /// The first block's definition.
    glue: &'a T,
    /// How the blocks after the first are referred to.
    others: String,
}

/// `owners` as a diagnostic lists them, if they are several.
fn listed<'a, T>(owners: &[Owner<'a, T>]) -> Option<Listed<'a, T>> {
    let [first, second, ..] = owners else {
        return None;
    };
    let mut list = String::new();
    for (i, owner) in owners.iter().enumerate() {
        let separator = match i {
            0 => "",
            _ if i + 1 == owners.len() => " and ",
            _ => ", ",
        };
        // Writing to a `String` cannot fail.
        let _ = write!(
            list,
            "{separator}{} ({})",
            owner.block.mod_name,
            owner.block.location()
        );
    }
    Some(Listed {
        list,
        first: first.block,
        glue: first.glue,
        others: if owners.len() == 2 {
            second.block.mod_name.clone()
        } else {
            "the others".to_string()
        },
    })
}

/// The directive importing `glue` and the book section about it.
const fn import_of(glue: &GlueType) -> (&'static str, &'static str) {
    if glue.opaque {
        ("extern_cpp_opaque_type", OPAQUE_SECTION)
    } else {
        ("extern_cpp_type", CLASS_SECTION)
    }
}

/// The error for a type `owners` generate, more than one of them other than
/// for a holder or a map.
fn type_error(owners: &[Owner<'_, GlueType>]) -> Option<String> {
    let Listed {
        list,
        first,
        glue,
        others,
    } = listed(owners)?;
    let (directive, section) = import_of(glue);
    Some(format!(
        "autocxx: C++ type {cpp} is generated by include_cpp! blocks {list}, which each define its cxx smart-pointer support; GNU ld, lld and the MSVC linker reject the duplicate symbols. Generate it in {first_mod} only and import it into {others} with {directive}!(\"{cpp}\", {path}); see \"{section}\" in the autocxx book.",
        cpp = glue.cpp_name,
        first_mod = first.mod_name,
        path = first.path_to(&glue.rust_path),
    ))
}

/// The warning for a type `owners` generate, all but one of them only for a
/// holder or a map.
fn type_warning(owners: &[Owner<'_, GlueType>]) -> Option<String> {
    let Listed {
        list,
        first,
        glue,
        others,
    } = listed(owners)?;
    let (directive, section) = import_of(glue);
    Some(format!(
        "autocxx: C++ type {cpp} is generated by include_cpp! blocks {list}, which each define its cxx smart-pointer support; GNU ld, lld and the MSVC linker reject the duplicate symbols. Keep it in {first_mod} and import it into {others} with {directive}!(\"{cpp}\", <path to {first_mod}>::{path}); see \"{section}\" in the autocxx book.",
        cpp = glue.cpp_name,
        first_mod = first.mod_name,
        path = glue.rust_path,
    ))
}

/// The error for a function `owners` each bind without a wrapper.
fn fn_error(owners: &[Owner<'_, GlueFn>]) -> Option<String> {
    let Listed {
        list,
        first,
        glue,
        others,
    } = listed(owners)?;
    let (kind, remedy) = glue.class.as_ref().map_or_else(
        || {
            (
                "function",
                format!(
                    "Generate it in {} only and call it through that block's bindings",
                    first.mod_name
                ),
            )
        },
        |class| {
            let (directive, _) = import_of(class);
            (
                "member function",
                format!(
                    "Generate {cpp} in {first_mod} only and import it into {others} with {directive}!(\"{cpp}\", {path})",
                    cpp = class.cpp_name,
                    first_mod = first.mod_name,
                    path = first.path_to(&class.rust_path),
                ),
            )
        },
    );
    Some(format!(
        "autocxx: C++ {kind} {cpp} is bound by include_cpp! blocks {list}, which each define the C++ function cxx calls it through under one symbol name; GNU ld, lld and the MSVC linker reject the duplicate symbols. {remedy}; see \"{FUNCTION_SECTION}\" in the autocxx book.",
        cpp = glue.cpp_name,
    ))
}

/// The book section on functions bound in several blocks.
const FUNCTION_SECTION: &str = "One type or function in several blocks";

/// Each bridge type the block re-exports from `cxxbridge`, with the path the
/// re-export gives it inside the block's mod.
fn bridge_reexports(items: &[Item], mods: &[String], found: &mut Vec<(String, String)>) {
    for item in items {
        match item {
            Item::Use(item_use) => {
                if let Some((bridge_id, public)) = reexport_of_bridge_item(&item_use.tree) {
                    let path: Vec<&str> = mods
                        .iter()
                        .map(String::as_str)
                        .chain(std::iter::once(public.as_str()))
                        .collect();
                    found.push((bridge_id, path.join("::")));
                }
            }
            Item::Mod(inner) if inner.ident != "cxxbridge" && inner.ident != "bindgen" => {
                if let Some((_, inner_items)) = &inner.content {
                    let mut inner_mods = mods.to_vec();
                    inner_mods.push(inner.ident.to_string());
                    bridge_reexports(inner_items, &inner_mods, found);
                }
            }
            _ => {}
        }
    }
}

/// For `use [super::]*cxxbridge::T [as U];`, the bridge's `T` and the name
/// the use gives it.
fn reexport_of_bridge_item(tree: &UseTree) -> Option<(String, String)> {
    let mut previous = None;
    let mut tree = tree;
    loop {
        match tree {
            UseTree::Path(path) => {
                previous = Some(&path.ident);
                tree = &path.tree;
            }
            UseTree::Name(name) => {
                return (previous? == "cxxbridge")
                    .then(|| (name.ident.to_string(), name.ident.to_string()));
            }
            UseTree::Rename(rename) => {
                return (previous? == "cxxbridge")
                    .then(|| (rename.ident.to_string(), rename.rename.to_string()));
            }
            UseTree::Glob(_) | UseTree::Group(_) => return None,
        }
    }
}

/// The items of the first `#[cxx::bridge]` mod within `item_mod`.
fn find_bridge(item_mod: &ItemMod) -> Option<&[Item]> {
    let (_, items) = item_mod.content.as_ref()?;
    if item_mod.attrs.iter().any(|attr| {
        let segments: Vec<String> = attr
            .path()
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect();
        segments == ["cxx", "bridge"]
    }) {
        return Some(items);
    }
    items.iter().find_map(|item| match item {
        Item::Mod(inner) => find_bridge(inner),
        _ => None,
    })
}

/// `T` of an `impl UniquePtr<T> {}` and its siblings.
fn glue_impl_target(item: &Item) -> Option<String> {
    let Item::Impl(imp) = item else {
        return None;
    };
    let Type::Path(holder) = imp.self_ty.as_ref() else {
        return None;
    };
    let segment = holder.path.segments.last()?;
    if imp.trait_.is_some() || !GLUE_HOLDERS.iter().any(|h| segment.ident == h) {
        return None;
    }
    let PathArguments::AngleBracketed(args) = &segment.arguments else {
        return None;
    };
    match args.args.first()? {
        GenericArgument::Type(Type::Path(target)) => {
            target.path.get_ident().map(ToString::to_string)
        }
        _ => None,
    }
}

/// A bridge type declaration: its ident, its attributes and, for
/// `type T = super::path::T;`, the path without `super`.
fn declared_type(foreign: &ForeignItem) -> Option<(String, Vec<Attribute>, Option<String>)> {
    match foreign {
        ForeignItem::Type(ty) => Some((ty.ident.to_string(), ty.attrs.clone(), None)),
        // autocxx writes its type declarations verbatim, an alias or a
        // `type T;`; a verbatim item which parses as neither is a function.
        ForeignItem::Verbatim(tokens) => match syn::parse2::<ItemType>(tokens.clone()) {
            Ok(alias) => {
                let path = match alias.ty.as_ref() {
                    Type::Path(p) => Some(
                        p.path
                            .segments
                            .iter()
                            .map(|s| s.ident.to_string())
                            .skip_while(|s| s == "super")
                            .collect::<Vec<_>>()
                            .join("::"),
                    ),
                    _ => None,
                };
                Some((alias.ident.to_string(), alias.attrs, path))
            }
            Err(_) => match syn::parse2::<ForeignItem>(tokens.clone()) {
                Ok(ForeignItem::Type(ty)) => Some((ty.ident.to_string(), ty.attrs, None)),
                _ => None,
            },
        },
        _ => None,
    }
}

/// A bridge function declaration: its attributes and signature.
fn declared_fn(foreign: &ForeignItem) -> Option<(Vec<Attribute>, Signature)> {
    match foreign {
        ForeignItem::Fn(f) => Some((f.attrs.clone(), f.sig.clone())),
        _ => None,
    }
}

/// The string value of a `#[name = "value"]` attribute.
fn string_attr(attrs: &[Attribute], name: &str) -> Option<String> {
    attrs.iter().find_map(|attr| match &attr.meta {
        Meta::NameValue(nv) if nv.path.is_ident(name) => match &nv.value {
            Expr::Lit(lit) => match &lit.lit {
                Lit::Str(s) => Some(s.value()),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::{glue_of, shared_glue, BlockGlue, Glue, GlueType, SharedGlue};
    use quote::quote;
    use syn::{parse_quote, ItemMod};

    /// A generated block's mod in the shape codegen writes it: the bridge
    /// nested in the block's mod, its types declared verbatim.
    fn block_mod(bridge_items: &proc_macro2::TokenStream) -> ItemMod {
        parse_quote! {
            mod ffi {
                mod cxxbridge {}
                #[cxx::bridge]
                mod cxxbridge {
                    #bridge_items
                }
            }
        }
    }

    /// [`block_mod`] with `reexports` beside the bridge, as codegen re-exports
    /// a type declared `type T;` into the mods of its namespace.
    fn block_mod_reexporting(
        bridge_items: &proc_macro2::TokenStream,
        reexports: &proc_macro2::TokenStream,
    ) -> ItemMod {
        parse_quote! {
            mod ffi {
                #[cxx::bridge]
                mod cxxbridge {
                    #bridge_items
                }
                mod bindgen {
                    pub use super::cxxbridge::Unrelated;
                }
                #reexports
            }
        }
    }

    fn no_concretes(_: &str) -> Option<String> {
        None
    }

    fn nothing_held(_: &str) -> bool {
        false
    }

    fn everything_held(_: &str) -> bool {
        true
    }

    fn read(bridge_items: &proc_macro2::TokenStream) -> Glue {
        glue_of(&block_mod(bridge_items), no_concretes, nothing_held)
    }

    fn block(mod_name: &str, file: &str, scope: &str, glue: Glue) -> BlockGlue {
        BlockGlue {
            mod_name: mod_name.to_string(),
            file: file.to_string(),
            scope: scope.to_string(),
            glue,
        }
    }

    /// The bridge of a block generating `ns::Foo` with its support.
    fn foo_bridge() -> proc_macro2::TokenStream {
        quote! {
            impl UniquePtr<Foo> {}
            impl SharedPtr<Foo> {}
            impl WeakPtr<Foo> {}
            impl CxxVector<Foo> {}
            unsafe extern "C++" {
                #[namespace = "ns"]
                #[cxx_name = "Foo"]
                type Foo = super::ns::Foo;
            }
        }
    }

    fn generated_foo() -> Glue {
        read(&foo_bridge())
    }

    /// `ns::Foo` as a block has it which generates it only for a map.
    fn held_foo() -> Glue {
        glue_of(&block_mod(&foo_bridge()), no_concretes, everything_held)
    }

    #[test]
    fn a_generated_class_is_read_from_its_impls() {
        assert_eq!(
            generated_foo(),
            Glue {
                types: vec![GlueType {
                    symbol_name: "ns::Foo".to_string(),
                    cpp_name: "ns::Foo".to_string(),
                    rust_path: "ns::Foo".to_string(),
                    opaque: false,
                    held_only: false,
                }],
                functions: Vec::new(),
            }
        );
    }

    /// `extern_cpp_type!` declares the type without its support.
    #[test]
    fn an_imported_class_has_no_support() {
        let imported = read(&quote! {
            unsafe extern "C++" {
                #[namespace = "ns"]
                #[cxx_name = "Foo"]
                type Foo = super::ns::Foo;
            }
        });
        assert_eq!(imported, Glue::default());
    }

    /// A `concrete!` name is declared `type T;` and imported with
    /// `extern_cpp_opaque_type!` under its C++ spelling.
    #[test]
    fn a_concrete_name_is_named_by_its_spelling() {
        let concrete = glue_of(
            &block_mod(&quote! {
                impl UniquePtr<WrapInt> {}
                unsafe extern "C++" {
                    type WrapInt;
                }
            }),
            |rust| (rust == "WrapInt").then(|| "Wrap<int>".to_string()),
            nothing_held,
        );
        let found = shared_glue(
            &[
                block("fa", "src/a.rs", "", concrete.clone()),
                block("fb", "src/a.rs", "b", concrete),
            ],
            0,
        );
        assert_eq!(
            found,
            SharedGlue {
                errors: vec![
                    "autocxx: C++ type Wrap<int> is generated by include_cpp! blocks fa (src/a.rs) and fb (mod b in src/a.rs), which each define its cxx smart-pointer support; GNU ld, lld and the MSVC linker reject the duplicate symbols. Generate it in fa only and import it into fb with extern_cpp_opaque_type!(\"Wrap<int>\", <module of src/a.rs>::fa::WrapInt); see \"In several include_cpp! blocks\" in the autocxx book.".to_string()
                ],
                warnings: Vec::new(),
            }
        );
    }

    #[test]
    fn a_class_generated_in_two_blocks_is_an_error() {
        let found = shared_glue(
            &[
                block("ffi", "src/main.rs", "", generated_foo()),
                block("ffi2", "src/main.rs", "second", generated_foo()),
            ],
            0,
        );
        assert_eq!(
            found.errors,
            vec![
                "autocxx: C++ type ns::Foo is generated by include_cpp! blocks ffi (src/main.rs) and ffi2 (mod second in src/main.rs), which each define its cxx smart-pointer support; GNU ld, lld and the MSVC linker reject the duplicate symbols. Generate it in ffi only and import it into ffi2 with extern_cpp_type!(\"ns::Foo\", <module of src/main.rs>::ffi::ns::Foo); see \"Structuring a large codebase\" in the autocxx book."
            ]
        );
        assert!(found.warnings.is_empty(), "{found:?}");
    }

    /// The import goes into the first block's path: the mods around it, then
    /// the block's own.
    #[test]
    fn the_import_names_the_mods_around_the_first_block() {
        let found = shared_glue(
            &[
                block("fa", "src/lib.rs", "outer::inner", generated_foo()),
                block("fb", "src/other.rs", "", generated_foo()),
            ],
            0,
        );
        assert_eq!(found.errors.len(), 1, "{found:?}");
        assert!(
            found.errors[0].contains(
                "extern_cpp_type!(\"ns::Foo\", <module of src/lib.rs>::outer::inner::fa::ns::Foo)"
            ),
            "{found:?}"
        );
    }

    /// A class a block generates only for a holder or a map, beside one
    /// block which generates it otherwise, stays a warning.
    #[test]
    fn a_class_held_in_all_but_one_block_is_a_warning() {
        let found = shared_glue(
            &[
                block("ffi", "src/main.rs", "", generated_foo()),
                block("ffi2", "src/main.rs", "", held_foo()),
                block("ffi3", "src/main.rs", "", held_foo()),
            ],
            0,
        );
        assert_eq!(
            found,
            SharedGlue {
                errors: Vec::new(),
                warnings: vec![
                    "autocxx: C++ type ns::Foo is generated by include_cpp! blocks ffi (src/main.rs), ffi2 (src/main.rs) and ffi3 (src/main.rs), which each define its cxx smart-pointer support; GNU ld, lld and the MSVC linker reject the duplicate symbols. Keep it in ffi and import it into the others with extern_cpp_type!(\"ns::Foo\", <path to ffi>::ns::Foo); see \"Structuring a large codebase\" in the autocxx book.".to_string()
                ],
            }
        );
    }

    /// Two blocks generating it otherwise are an error, whatever a third
    /// holds.
    #[test]
    fn a_class_two_blocks_generate_beside_one_holding_it_is_an_error() {
        let found = shared_glue(
            &[
                block("a", "x.rs", "", held_foo()),
                block("b", "x.rs", "", generated_foo()),
                block("c", "x.rs", "", generated_foo()),
            ],
            0,
        );
        assert_eq!(found.errors.len(), 1, "{found:?}");
        assert!(found.warnings.is_empty(), "{found:?}");
        assert!(
            found.errors[0].contains("blocks a (x.rs), b (x.rs) and c (x.rs), ")
                && found.errors[0]
                    .contains("Generate it in a only and import it into the others with"),
            "{found:?}"
        );
    }

    #[test]
    fn three_blocks_are_listed_in_order() {
        let found = shared_glue(
            &[
                block("a", "x.rs", "", generated_foo()),
                block("b", "x.rs", "", Glue::default()),
                block("c", "x.rs", "", generated_foo()),
                block("d", "y.rs", "", generated_foo()),
            ],
            0,
        );
        assert_eq!(found.errors.len(), 1, "{found:?}");
        assert!(
            found.errors[0].contains("blocks a (x.rs), c (x.rs) and d (y.rs), ")
                && found.errors[0]
                    .contains("Generate it in a only and import it into the others with"),
            "{found:?}"
        );
    }

    /// Only what involves a block from `first_new` on: the earlier ones were
    /// checked when they were generated.
    #[test]
    fn only_what_a_new_block_shares_is_reported() {
        let blocks = [
            block("a", "x.rs", "", generated_foo()),
            block("b", "y.rs", "", generated_foo()),
            block("c", "z.rs", "", Glue::default()),
        ];
        assert_eq!(shared_glue(&blocks, 2), SharedGlue::default());
        assert_eq!(shared_glue(&blocks, 1).errors.len(), 1);
    }

    /// Holders each block names for itself differ in their C++ names.
    #[test]
    fn support_under_names_of_each_blocks_own_is_not_shared() {
        let holder = |hash: &str| {
            let cxx_name = format!("std_vector_Item_AutocxxConcrete_autocxx_bridged_{hash}");
            read(&quote! {
                impl UniquePtr<std_vector_Item_AutocxxConcrete> {}
                unsafe extern "C++" {
                    #[cxx_name = #cxx_name]
                    type std_vector_Item_AutocxxConcrete;
                }
            })
        };
        let found = shared_glue(
            &[
                block("ffi", "src/main.rs", "", holder("0x1")),
                block("ffi2", "src/main.rs", "", holder("0x2")),
            ],
            0,
        );
        assert_eq!(found, SharedGlue::default());
    }

    #[test]
    fn types_are_ordered_by_name() {
        let pod = read(&quote! {
            impl UniquePtr<Pod> {}
            unsafe extern "C++" {
                #[cxx_name = "Pod"]
                type Pod = super::Pod;
            }
        });
        let both = Glue {
            types: generated_foo().types.into_iter().chain(pod.types).collect(),
            functions: Vec::new(),
        };
        let found = shared_glue(
            &[
                block("ffi", "src/main.rs", "", both.clone()),
                block("ffi2", "src/main.rs", "", both),
            ],
            0,
        );
        let named: Vec<&str> = found
            .errors
            .iter()
            .filter_map(|e| e.split_whitespace().nth(3))
            .collect();
        assert_eq!(named, ["Pod", "ns::Foo"]);
    }

    /// No bridge, or no impls in it: a `parse_only`-like mod or one which
    /// binds only functions and std types.
    #[test]
    fn a_bridge_without_impls_has_no_type_support() {
        let functions_only = read(&quote! {
            unsafe extern "C++" {
                pub fn give_s() -> UniquePtr<CxxString>;
                pub fn give_v() -> UniquePtr<CxxVector<c_int>>;
                type c_int = autocxx::c_int;
            }
        });
        assert!(functions_only.types.is_empty(), "{functions_only:?}");
        let no_bridge: ItemMod = parse_quote! { mod ffi { mod inner {} } };
        assert_eq!(
            glue_of(&no_bridge, no_concretes, nothing_held),
            Glue::default()
        );
    }

    /// Abstract classes, declared `type T;` in the bridge: the path is the one
    /// their re-export gives them, namespace mods and renames included.
    #[test]
    fn an_opaque_class_in_a_namespace_is_named_by_its_reexport() {
        let types = glue_of(
            &block_mod_reexporting(
                &quote! {
                    impl UniquePtr<Base> {}
                    impl UniquePtr<Deep> {}
                    impl UniquePtr<y_Dup> {}
                    unsafe extern "C++" {
                        #[namespace = "ns"]
                        type Base;
                        #[namespace = "ns::inner"]
                        type Deep;
                        #[namespace = "y"]
                        #[cxx_name = "Dup"]
                        type y_Dup;
                    }
                },
                &quote! {
                    pub mod ns {
                        pub use super::cxxbridge::Base;
                        pub mod inner {
                            pub use super::super::cxxbridge::Deep;
                        }
                    }
                    pub mod y {
                        pub use super::cxxbridge::y_Dup as Dup;
                    }
                },
            ),
            no_concretes,
            nothing_held,
        );
        let found = shared_glue(
            &[
                block("fa", "src/main.rs", "a", types.clone()),
                block("fb", "src/main.rs", "b", types),
            ],
            0,
        );
        assert_eq!(
            found.errors,
            vec![
                "autocxx: C++ type ns::Base is generated by include_cpp! blocks fa (mod a in src/main.rs) and fb (mod b in src/main.rs), which each define its cxx smart-pointer support; GNU ld, lld and the MSVC linker reject the duplicate symbols. Generate it in fa only and import it into fb with extern_cpp_opaque_type!(\"ns::Base\", <module of src/main.rs>::a::fa::ns::Base); see \"In several include_cpp! blocks\" in the autocxx book.",
                "autocxx: C++ type ns::inner::Deep is generated by include_cpp! blocks fa (mod a in src/main.rs) and fb (mod b in src/main.rs), which each define its cxx smart-pointer support; GNU ld, lld and the MSVC linker reject the duplicate symbols. Generate it in fa only and import it into fb with extern_cpp_opaque_type!(\"ns::inner::Deep\", <module of src/main.rs>::a::fa::ns::inner::Deep); see \"In several include_cpp! blocks\" in the autocxx book.",
                "autocxx: C++ type y::Dup is generated by include_cpp! blocks fa (mod a in src/main.rs) and fb (mod b in src/main.rs), which each define its cxx smart-pointer support; GNU ld, lld and the MSVC linker reject the duplicate symbols. Generate it in fa only and import it into fb with extern_cpp_opaque_type!(\"y::Dup\", <module of src/main.rs>::a::fa::y::Dup); see \"In several include_cpp! blocks\" in the autocxx book.",
            ]
        );
    }

    /// cxx names a function bound without a wrapper after its namespace and
    /// its Rust name, so two bridges binding it define one symbol twice.
    #[test]
    fn a_function_bound_directly_in_two_blocks_is_an_error() {
        let add = read(&quote! {
            unsafe extern "C++" {
                #[namespace = "ns"]
                pub fn add(a: c_int, b: c_int) -> c_int;
                type c_int = autocxx::c_int;
            }
        });
        let found = shared_glue(
            &[
                block("ffi", "src/main.rs", "", add.clone()),
                block("ffi2", "src/main.rs", "", add),
            ],
            0,
        );
        assert_eq!(
            found,
            SharedGlue {
                errors: vec![
                    "autocxx: C++ function ns::add is bound by include_cpp! blocks ffi (src/main.rs) and ffi2 (src/main.rs), which each define the C++ function cxx calls it through under one symbol name; GNU ld, lld and the MSVC linker reject the duplicate symbols. Generate it in ffi only and call it through that block's bindings; see \"One type or function in several blocks\" in the autocxx book.".to_string()
                ],
                warnings: Vec::new(),
            }
        );
    }

    /// A wrapper's name carries a hash of its block, and Rust functions
    /// are Rust's to define.
    #[test]
    fn wrappers_and_rust_functions_are_not_shared() {
        let wrapped = |hash: &str| {
            let name = quote::format_ident!("add_autocxx_wrapper_{}", hash);
            read(&quote! {
                unsafe extern "C++" {
                    pub fn #name(a: c_int) -> c_int;
                }
                extern "Rust" {
                    fn from_rust(a: c_int) -> c_int;
                }
            })
        };
        let found = shared_glue(
            &[
                block("ffi", "src/main.rs", "", wrapped("0x1")),
                block("ffi2", "src/main.rs", "", wrapped("0x2")),
            ],
            0,
        );
        assert_eq!(found, SharedGlue::default());
    }

    /// A member function is named by its class too, and the remedy is the
    /// class's import; `pub unsafe fn` and an associated function's `Self`
    /// count alike.
    #[test]
    fn a_member_function_bound_directly_in_two_blocks_names_its_class() {
        let methods = read(&quote! {
            unsafe extern "C++" {
                #[namespace = "ns"]
                #[cxx_name = "Foo"]
                type Foo = super::ns::Foo;
                #[namespace = "ns"]
                pub fn get(self: &Foo) -> c_int;
                #[namespace = "ns"]
                pub unsafe fn set(self: Pin<&mut Foo>, v: *mut c_int);
                #[namespace = "ns"]
                #[Self = "Foo"]
                pub fn make() -> c_int;
            }
        });
        assert_eq!(methods.functions.len(), 3, "{methods:?}");
        let found = shared_glue(
            &[
                block("fa", "src/main.rs", "a", methods.clone()),
                block("fb", "src/main.rs", "b", methods),
            ],
            0,
        );
        assert_eq!(found.errors.len(), 3, "{found:?}");
        assert_eq!(
            found.errors[0],
            "autocxx: C++ member function ns::Foo::get is bound by include_cpp! blocks fa (mod a in src/main.rs) and fb (mod b in src/main.rs), which each define the C++ function cxx calls it through under one symbol name; GNU ld, lld and the MSVC linker reject the duplicate symbols. Generate ns::Foo in fa only and import it into fb with extern_cpp_type!(\"ns::Foo\", <module of src/main.rs>::a::fa::ns::Foo); see \"One type or function in several blocks\" in the autocxx book."
        );
        assert!(found.errors[1].contains("ns::Foo::make"), "{found:?}");
        assert!(found.errors[2].contains("ns::Foo::set"), "{found:?}");
    }

    /// A function of a class the bridge does not declare is still named by
    /// that class.
    #[test]
    fn a_function_of_an_undeclared_class_is_named_by_it() {
        let glue = read(&quote! {
            unsafe extern "C++" {
                #[Self = "Bar"]
                pub fn make() -> c_int;
            }
        });
        assert_eq!(glue.functions.len(), 1, "{glue:?}");
        assert_eq!(glue.functions[0].cpp_name, "Bar::make");
        assert!(glue.functions[0].class.is_none(), "{glue:?}");
    }

    /// Only a receiver that names a class makes a function a member.
    #[test]
    fn a_receiver_naming_no_class_makes_a_free_function() {
        let named = |sig: syn::Signature| super::receiver_ident(&sig);
        assert_eq!(named(parse_quote!(fn f(&self))), None);
        assert_eq!(named(parse_quote!(fn f(v: c_int))), None);
        assert_eq!(named(parse_quote!(fn f(self: Holder<'static>))), None);
        assert_eq!(named(parse_quote!(fn f(self: (Foo,)))), None);
        assert_eq!(
            named(parse_quote!(fn f(self: Pin<&mut Foo>))),
            Some("Foo".to_string())
        );
    }

    /// The class's own error already says to import it, which takes its
    /// member functions with it.
    #[test]
    fn a_member_function_of_a_refused_class_is_not_reported_again() {
        let mut both = foo_bridge();
        both.extend(quote! {
            unsafe extern "C++" {
                #[namespace = "ns"]
                pub fn get(self: &Foo) -> c_int;
            }
        });
        let foo = read(&both);
        let found = shared_glue(
            &[
                block("ffi", "src/main.rs", "", foo.clone()),
                block("ffi2", "src/main.rs", "", foo),
            ],
            0,
        );
        assert_eq!(found.errors.len(), 1, "{found:?}");
        assert!(found.errors[0].contains("C++ type ns::Foo"), "{found:?}");
    }

    /// A line break in a file name or a C++ spelling would end a
    /// `cargo:warning=` directive and start another.
    #[test]
    fn each_diagnostic_is_one_line() {
        let types = glue_of(
            &block_mod(&quote! {
                impl UniquePtr<WrapInt> {}
                unsafe extern "C++" {
                    type WrapInt;
                }
            }),
            |_| Some("Wrap<\r\nint>".to_string()),
            nothing_held,
        );
        let held = Glue {
            types: types
                .types
                .iter()
                .cloned()
                .map(|mut glue| {
                    glue.held_only = true;
                    glue
                })
                .collect(),
            functions: Vec::new(),
        };
        let refused = shared_glue(
            &[
                block("fa", "src/odd\nname.rs", "", types.clone()),
                block("fb", "src/main.rs\r", "", types.clone()),
            ],
            0,
        );
        let warned = shared_glue(
            &[
                block("fa", "src/odd\nname.rs", "", types),
                block("fb", "src/main.rs\r", "", held),
            ],
            0,
        );
        let lines: Vec<&String> = refused.errors.iter().chain(&warned.warnings).collect();
        assert_eq!(lines.len(), 2, "{refused:?} {warned:?}");
        for line in lines {
            assert!(!line.contains(['\n', '\r']), "{line}");
            assert!(
                line.contains("fa (src/odd name.rs) and fb (src/main.rs )"),
                "{line}"
            );
        }
    }
}
