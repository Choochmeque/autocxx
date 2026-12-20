// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The Rust names of the variables and constants bindgen declares.
//!
//! bindgen escapes a variable or constant named after a Rust keyword, `type`
//! becoming `type_`, and does not number it apart from one C++ spells
//! `type_`: its mod would declare two items of one name. The one C++ spells keeps
//! the name and the escape is numbered, in the mod we emit as well as in the
//! index, which keeps each one's C++ name for directives to find it by.

use autocxx_parser::IncludeCppConfig;
use indexmap::IndexMap as HashMap;
use itertools::Itertools;
use syn::{parse_quote, Attribute, ForeignItem, ForeignItemStatic, Item};

use crate::{
    conversion::name_index::{Entry, Kind, NameIndex, Origin, Phase, Scope},
    parse_callbacks::ParseCallbackResults,
    types::{make_ident, Namespace},
};

use super::parse_bindgen::unescaped_keyword;
use super::parse_foreign_mod::{cpp_name_is_the_rust_ident, link_name_from_attrs};

/// Names the variables and constants of every mod in bindgen's `items`,
/// renaming a keyword's escape where C++ spells another item that way.
///
/// A directive naming a keyword allowlists its escape with bindgen, which
/// also brings a variable or constant C++ spells that way; one nothing asked
/// for is dropped here, before it can collide with what was asked for.
pub fn name_variables(
    items: &mut [Item],
    config: &IncludeCppConfig,
    results: &ParseCallbackResults,
    names: &mut NameIndex,
) {
    for item in items {
        if let Item::Mod(root_mod) = item {
            if let Some((_, items)) = &mut root_mod.content {
                name_in_mod(items, &Namespace::new(), config, results, names);
            }
        }
    }
}

fn name_in_mod(
    items: &mut Vec<Item>,
    ns: &Namespace,
    config: &IncludeCppConfig,
    results: &ParseCallbackResults,
    names: &mut NameIndex,
) {
    let scope = Scope::Values(ns.clone());
    // The keyword each constant is the escape of, in the order of the items:
    // bindgen emits the constants of one name in the order it reports them.
    let mut emitted: HashMap<String, usize> = HashMap::new();
    let mut constant_keywords = items
        .iter()
        .filter_map(|item| match item {
            Item::Const(constant) => Some(constant.ident.to_string()),
            _ => None,
        })
        .map(|ident| {
            let nth = emitted.entry(ident.clone()).or_default();
            let cpp_name = results.constant_cpp_names(ns, &ident).get(*nth).copied();
            *nth += 1;
            unescaped_keyword(&ident).filter(|keyword| cpp_name == Some(keyword))
        })
        .collect::<Vec<_>>()
        .into_iter();
    let mut kept_keywords = Vec::new();
    items.retain(|item| {
        let Item::Const(constant) = item else {
            return true;
        };
        let keyword = constant_keywords.next().flatten();
        let ident = constant.ident.to_string();
        let keep = keyword.is_some()
            || unescaped_keyword(&ident).is_none()
            || is_requested(ns, &ident, config);
        if keep {
            kept_keywords.push(keyword);
        }
        keep
    });
    let mut kept_keywords = kept_keywords.into_iter();
    let mut escapes = Vec::new();
    for item in items.iter_mut() {
        match item {
            Item::ForeignMod(foreign_mod) => {
                foreign_mod.items.retain(|foreign_item| {
                    !is_unrequested_spelled_escape(foreign_item, ns, config)
                });
                for foreign_item in &mut foreign_mod.items {
                    let ForeignItem::Static(variable) = foreign_item else {
                        continue;
                    };
                    let ident = variable.ident.to_string();
                    match escaped_keyword(variable, ns) {
                        Some(keyword) => {
                            escapes.push((&mut variable.attrs, &mut variable.ident, keyword));
                        }
                        None if !give_spelled(names, &scope, &ident) => {
                            // Its symbol is the name it gives up.
                            if link_name_from_attrs(&variable.attrs).is_none() {
                                variable.attrs.push(parse_quote! { #[link_name = #ident] });
                            }
                            escapes.push((&mut variable.attrs, &mut variable.ident, ident));
                        }
                        None => {}
                    }
                }
            }
            Item::Const(constant) => match kept_keywords.next().flatten() {
                Some(keyword) => escapes.push((&mut constant.attrs, &mut constant.ident, keyword)),
                None => {
                    let ident = constant.ident.to_string();
                    if !give_spelled(names, &scope, &ident) {
                        escapes.push((&mut constant.attrs, &mut constant.ident, ident));
                    }
                }
            },
            Item::Mod(inner) => {
                let inner_ns = ns.push(inner.ident.to_string());
                if let Some((_, items)) = &mut inner.content {
                    name_in_mod(items, &inner_ns, config, results, names);
                }
            }
            _ => {}
        }
    }
    for (attrs, ident, keyword) in escapes {
        let escape = ident.to_string();
        let entry = Entry::from_cpp(Kind::Variable, Phase::Parse, &escape, Some(&keyword));
        let name = names.allocate(&scope, &escape, entry);
        if name != escape {
            rename(
                attrs,
                ident,
                &name,
                names.entry(&scope, &name).and_then(Entry::rename_note),
            );
        }
    }
}

/// Give a variable the name C++ spells, unless a name the conversion made up
/// holds it: `false` then, for the variable to be numbered past that. Two
/// variables of one name both keep it, which reports them as duplicates.
fn give_spelled(names: &mut NameIndex, scope: &Scope, ident: &str) -> bool {
    let entry = Entry::from_cpp(Kind::Variable, Phase::Parse, ident, Some(ident));
    names.give(scope, ident, entry)
        || !names
            .entry(scope, ident)
            .is_some_and(|holder| holder.origin == Origin::Generated)
}

/// The keyword C++ names `variable` after, where bindgen escaped one: its
/// symbol is the keyword's, which is what tells it from a variable C++
/// spells with the underscore.
fn escaped_keyword(variable: &ForeignItemStatic, ns: &Namespace) -> Option<String> {
    let keyword = unescaped_keyword(&variable.ident.to_string())?;
    link_name_from_attrs(&variable.attrs)?;
    cpp_name_is_the_rust_ident(&variable.attrs, ns, &make_ident(&keyword).0).then_some(keyword)
}

/// Whether `item` is a variable C++ spells as a keyword's escape which no
/// directive asked for.
fn is_unrequested_spelled_escape(
    item: &ForeignItem,
    ns: &Namespace,
    config: &IncludeCppConfig,
) -> bool {
    let ForeignItem::Static(variable) = item else {
        return false;
    };
    let ident = variable.ident.to_string();
    unescaped_keyword(&ident).is_some()
        && escaped_keyword(variable, ns).is_none()
        && !is_requested(ns, &ident, config)
}

/// Whether a directive names `ident` in `ns` as it is spelled.
fn is_requested(ns: &Namespace, ident: &str, config: &IncludeCppConfig) -> bool {
    config.is_on_allowlist(&ns.iter().chain(std::iter::once(ident)).join("::"))
}

/// Gives a variable or constant the Rust name `name`, with `note` saying why.
/// A variable keeps the symbol it had, which bindgen wrote out because the
/// escape is not it, or which was written out for it above.
fn rename(attrs: &mut Vec<Attribute>, ident: &mut syn::Ident, name: &str, note: Option<String>) {
    if let Some(note) = note {
        attrs.push(parse_quote! { #[doc = #note] });
    }
    *ident = syn::Ident::new(name, ident.span());
}
