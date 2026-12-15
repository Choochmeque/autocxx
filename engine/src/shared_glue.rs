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
    PathArguments, Type, UseTree,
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
    let mut reexported = Vec::new();
    if let Some((_, items)) = &item_mod.content {
        bridge_reexports(items, &[], &mut reexported);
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
                rust_path: alias
                    .or_else(|| {
                        reexported
                            .iter()
                            .find(|(bridge_id, _)| *bridge_id == ident)
                            .map(|(_, path)| path.clone())
                    })
                    .unwrap_or(ident),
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
        .map(|line| single_line(&line))
        .collect()
}

/// `text` with each line break replaced by a space: a build script's
/// `cargo:warning=` directive ends at the first one, and the rest would be
/// read as a directive of its own.
fn single_line(text: &str) -> String {
    text.replace(['\r', '\n'], " ")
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
    use super::{glue_types, shared_glue_warnings, BlockGlue, GlueType};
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

    fn block(mod_name: &str, location: &str, types: Vec<GlueType>) -> BlockGlue {
        BlockGlue {
            mod_name: mod_name.to_string(),
            location: location.to_string(),
            types,
        }
    }

    /// `ns::Foo` with its support, as a generated class has it.
    fn generated_foo() -> Vec<GlueType> {
        glue_types(
            &block_mod(&quote! {
                impl UniquePtr<Foo> {}
                impl SharedPtr<Foo> {}
                impl WeakPtr<Foo> {}
                impl CxxVector<Foo> {}
                unsafe extern "C++" {
                    #[namespace = "ns"]
                    #[cxx_name = "Foo"]
                    type Foo = super::ns::Foo;
                    pub fn use_foo(f: &Foo) -> c_int;
                }
            }),
            no_concretes,
        )
    }

    #[test]
    fn a_generated_class_is_read_from_its_impls() {
        assert_eq!(
            generated_foo(),
            vec![GlueType {
                symbol_name: "ns::Foo".to_string(),
                cpp_name: "ns::Foo".to_string(),
                rust_path: "ns::Foo".to_string(),
                opaque: false,
            }]
        );
    }

    /// `extern_cpp_type!` declares the type without its support.
    #[test]
    fn an_imported_class_has_no_support() {
        let imported = glue_types(
            &block_mod(&quote! {
                unsafe extern "C++" {
                    #[namespace = "ns"]
                    #[cxx_name = "Foo"]
                    type Foo = super::ns::Foo;
                }
            }),
            no_concretes,
        );
        assert!(imported.is_empty(), "{imported:?}");
    }

    /// A `concrete!` name is declared `type T;` and imported with
    /// `extern_cpp_opaque_type!` under its C++ spelling.
    #[test]
    fn a_concrete_name_is_named_by_its_spelling() {
        let concrete = glue_types(
            &block_mod(&quote! {
                impl UniquePtr<WrapInt> {}
                unsafe extern "C++" {
                    type WrapInt;
                }
            }),
            |rust| (rust == "WrapInt").then(|| "Wrap<int>".to_string()),
        );
        let warnings = shared_glue_warnings(&[
            block("fa", "src/a.rs", concrete.clone()),
            block("fb", "mod b in src/a.rs", concrete),
        ]);
        assert_eq!(
            warnings,
            vec![
                "autocxx: C++ type Wrap<int> is generated by include_cpp! blocks fa (src/a.rs) and fb (mod b in src/a.rs), which each define its cxx smart-pointer support; GNU ld, lld and the MSVC linker reject the duplicate symbols. Keep it in fa and import it into fb with extern_cpp_opaque_type!(\"Wrap<int>\", <path to fa>::WrapInt); see \"In several include_cpp! blocks\" in the autocxx book."
            ]
        );
    }

    #[test]
    fn a_class_generated_in_two_blocks_is_named_once() {
        let warnings = shared_glue_warnings(&[
            block("ffi", "src/main.rs", generated_foo()),
            block("ffi2", "mod second in src/main.rs", generated_foo()),
        ]);
        assert_eq!(
            warnings,
            vec![
                "autocxx: C++ type ns::Foo is generated by include_cpp! blocks ffi (src/main.rs) and ffi2 (mod second in src/main.rs), which each define its cxx smart-pointer support; GNU ld, lld and the MSVC linker reject the duplicate symbols. Keep it in ffi and import it into ffi2 with extern_cpp_type!(\"ns::Foo\", <path to ffi>::ns::Foo); see \"Structuring a large codebase\" in the autocxx book."
            ]
        );
    }

    #[test]
    fn three_blocks_are_listed_in_order() {
        let warnings = shared_glue_warnings(&[
            block("a", "x.rs", generated_foo()),
            block("b", "x.rs", Vec::new()),
            block("c", "x.rs", generated_foo()),
            block("d", "y.rs", generated_foo()),
        ]);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].contains("blocks a (x.rs), c (x.rs) and d (y.rs), ")
                && warnings[0].contains("Keep it in a and import it into the others with"),
            "{warnings:?}"
        );
    }

    /// Holders each block names for itself differ in their C++ names.
    #[test]
    fn support_under_names_of_each_blocks_own_is_not_shared() {
        let holder = |hash: &str| {
            let cxx_name = format!("std_vector_Item_AutocxxConcrete_autocxx_bridged_{hash}");
            glue_types(
                &block_mod(&quote! {
                    impl UniquePtr<std_vector_Item_AutocxxConcrete> {}
                    unsafe extern "C++" {
                        #[cxx_name = #cxx_name]
                        type std_vector_Item_AutocxxConcrete;
                    }
                }),
                no_concretes,
            )
        };
        let warnings = shared_glue_warnings(&[
            block("ffi", "src/main.rs", holder("0x1")),
            block("ffi2", "src/main.rs", holder("0x2")),
        ]);
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn types_are_ordered_by_name() {
        let pod = glue_types(
            &block_mod(&quote! {
                impl UniquePtr<Pod> {}
                unsafe extern "C++" {
                    #[cxx_name = "Pod"]
                    type Pod = super::Pod;
                }
            }),
            no_concretes,
        );
        let both: Vec<GlueType> = generated_foo().into_iter().chain(pod).collect();
        let warnings = shared_glue_warnings(&[
            block("ffi", "src/main.rs", both.clone()),
            block("ffi2", "src/main.rs", both),
        ]);
        let named: Vec<&str> = warnings
            .iter()
            .filter_map(|w| w.split_whitespace().nth(3))
            .collect();
        assert_eq!(named, ["Pod", "ns::Foo"]);
    }

    /// No bridge, or no impls in it: a `parse_only`-like mod or one which
    /// binds only functions and std types.
    #[test]
    fn a_bridge_without_impls_has_no_support() {
        let functions_only = glue_types(
            &block_mod(&quote! {
                unsafe extern "C++" {
                    pub fn give_s() -> UniquePtr<CxxString>;
                    pub fn give_v() -> UniquePtr<CxxVector<c_int>>;
                    type c_int = autocxx::c_int;
                }
            }),
            no_concretes,
        );
        assert!(functions_only.is_empty(), "{functions_only:?}");
        let no_bridge: ItemMod = parse_quote! { mod ffi { mod inner {} } };
        let no_bridge_types = glue_types(&no_bridge, no_concretes);
        assert!(no_bridge_types.is_empty(), "{no_bridge_types:?}");
    }

    /// Abstract classes, declared `type T;` in the bridge: the path is the one
    /// their re-export gives them, namespace mods and renames included.
    #[test]
    fn an_opaque_class_in_a_namespace_is_named_by_its_reexport() {
        let types = glue_types(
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
        );
        let warnings = shared_glue_warnings(&[
            block("fa", "mod a in src/main.rs", types.clone()),
            block("fb", "mod b in src/main.rs", types),
        ]);
        assert_eq!(
            warnings,
            vec![
                "autocxx: C++ type ns::Base is generated by include_cpp! blocks fa (mod a in src/main.rs) and fb (mod b in src/main.rs), which each define its cxx smart-pointer support; GNU ld, lld and the MSVC linker reject the duplicate symbols. Keep it in fa and import it into fb with extern_cpp_opaque_type!(\"ns::Base\", <path to fa>::ns::Base); see \"In several include_cpp! blocks\" in the autocxx book.",
                "autocxx: C++ type ns::inner::Deep is generated by include_cpp! blocks fa (mod a in src/main.rs) and fb (mod b in src/main.rs), which each define its cxx smart-pointer support; GNU ld, lld and the MSVC linker reject the duplicate symbols. Keep it in fa and import it into fb with extern_cpp_opaque_type!(\"ns::inner::Deep\", <path to fa>::ns::inner::Deep); see \"In several include_cpp! blocks\" in the autocxx book.",
                "autocxx: C++ type y::Dup is generated by include_cpp! blocks fa (mod a in src/main.rs) and fb (mod b in src/main.rs), which each define its cxx smart-pointer support; GNU ld, lld and the MSVC linker reject the duplicate symbols. Keep it in fa and import it into fb with extern_cpp_opaque_type!(\"y::Dup\", <path to fa>::y::Dup); see \"In several include_cpp! blocks\" in the autocxx book.",
            ]
        );
    }

    /// A line break in a file name or a C++ spelling would end a
    /// `cargo:warning=` directive and start another.
    #[test]
    fn each_warning_is_one_line() {
        let types = glue_types(
            &block_mod(&quote! {
                impl UniquePtr<WrapInt> {}
                unsafe extern "C++" {
                    type WrapInt;
                }
            }),
            |_| Some("Wrap<\r\nint>".to_string()),
        );
        let warnings = shared_glue_warnings(&[
            block("fa", "src/odd\nname.rs", types.clone()),
            block("fb", "src/main.rs\r", types),
        ]);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings.iter().all(|w| !w.contains(['\n', '\r'])),
            "{warnings:?}"
        );
        assert!(
            warnings[0].contains("fa (src/odd name.rs) and fb (src/main.rs )"),
            "{warnings:?}"
        );
    }
}
