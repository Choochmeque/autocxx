// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! C++ types whose cxx smart-pointer and vector support several
//! `include_cpp!` blocks each define.
//!
//! cxx spells that support's symbols from the C++ name alone, so two bridges
//! with `impl UniquePtr<T> {}` for one C++ `T` define the same symbols, which
//! GNU ld, lld and the MSVC linker reject. Read from the generated bridge, so
//! that only what is emitted counts: a type imported with `extern_cpp_type!`
//! has no such impls, and a holder each block names for itself has a C++ name
//! of its own.

use indexmap::map::IndexMap;
use std::fmt::Write as _;
use syn::{
    Attribute, Expr, ForeignItem, GenericArgument, Item, ItemMod, ItemType, Lit, Meta,
    PathArguments, Type,
};

/// The bridge impls whose C++ support cxx names after the C++ type.
const GLUE_HOLDERS: [&str; 4] = ["UniquePtr", "SharedPtr", "WeakPtr", "CxxVector"];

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
}

/// One generated block, as a diagnostic names it.
pub struct BlockGlue {
    /// The block's mod name.
    pub mod_name: String,
    /// Where the block is written.
    pub location: String,
    /// The types whose support the block defines.
    pub types: Vec<GlueType>,
}

/// The types whose cxx support the bridge in `item_mod` defines.
/// `concrete_spelling` gives the C++ spelling a `concrete!` name stands for.
pub fn glue_types(
    item_mod: &ItemMod,
    concrete_spelling: impl Fn(&str) -> Option<String>,
) -> Vec<GlueType> {
    let Some(bridge) = find_bridge(item_mod) else {
        return Vec::new();
    };
    let mut impld: Vec<String> = Vec::new();
    for item in bridge {
        if let Some(id) = glue_impl_target(item) {
            if !impld.contains(&id) {
                impld.push(id);
            }
        }
    }
    let mut found = Vec::new();
    for item in bridge {
        let Item::ForeignMod(foreign_mod) = item else {
            continue;
        };
        let block_ns = string_attr(&foreign_mod.attrs, "namespace");
        for foreign in &foreign_mod.items {
            let Some((ident, attrs, alias)) = declared_type(foreign) else {
                continue;
            };
            if !impld.contains(&ident) {
                continue;
            }
            let ns = string_attr(&attrs, "namespace").or_else(|| block_ns.clone());
            let name = string_attr(&attrs, "cxx_name").unwrap_or_else(|| ident.clone());
            let symbol_name = ns.map_or_else(|| name.clone(), |ns| format!("{ns}::{name}"));
            let concrete = concrete_spelling(&ident);
            found.push(GlueType {
                cpp_name: concrete.clone().unwrap_or_else(|| symbol_name.clone()),
                symbol_name,
                opaque: concrete.is_some() || alias.is_none(),
                rust_path: alias.unwrap_or(ident),
            });
        }
    }
    found
}

/// One line per C++ type more than one of `blocks` defines support for, in
/// order of the name cxx spells its symbols from; empty when there is none.
pub fn shared_glue_warnings(blocks: &[BlockGlue]) -> Vec<String> {
    let mut by_symbol: IndexMap<&str, Vec<(&BlockGlue, &GlueType)>> = IndexMap::new();
    for block in blocks {
        for glue in &block.types {
            by_symbol
                .entry(glue.symbol_name.as_str())
                .or_default()
                .push((block, glue));
        }
    }
    by_symbol.sort_keys();
    by_symbol
        .values()
        .filter_map(|owners| warning(owners))
        .collect()
}

/// The line for a type whose support `owners` define, if they are several.
fn warning(owners: &[(&BlockGlue, &GlueType)]) -> Option<String> {
    let [(first, glue), (second, _), ..] = owners else {
        return None;
    };
    let mut blocks = String::new();
    for (i, (block, _)) in owners.iter().enumerate() {
        let separator = match i {
            0 => "",
            _ if i + 1 == owners.len() => " and ",
            _ => ", ",
        };
        // Writing to a `String` cannot fail.
        let _ = write!(blocks, "{separator}{} ({})", block.mod_name, block.location);
    }
    let others = if owners.len() == 2 {
        second.mod_name.clone()
    } else {
        "the others".to_string()
    };
    let (directive, section) = if glue.opaque {
        ("extern_cpp_opaque_type", "In several include_cpp! blocks")
    } else {
        ("extern_cpp_type", "Structuring a large codebase")
    };
    Some(format!(
        "autocxx: C++ type {cpp} is generated by include_cpp! blocks {blocks}, which each define its cxx smart-pointer support; GNU ld, lld and the MSVC linker reject the duplicate symbols. Keep it in {first_mod} and import it into {others} with {directive}!(\"{cpp}\", <path to {first_mod}>::{path}); see \"{section}\" in the autocxx book.",
        cpp = glue.cpp_name,
        first_mod = first.mod_name,
        path = glue.rust_path,
    ))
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
