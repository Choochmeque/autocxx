// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Constants bindgen typed by an opaque blob.
//!
//! A type bindgen is asked to make opaque - by `opaque!`, or by the patterns
//! autocxx gives it for standard library implementation details - becomes a
//! blob of bytes, and that includes an alias such as the `mask` in
//!
//! ```cpp
//! struct _Ctype_constants_base {
//!     using mask = short;
//!     static constexpr mask alnum = 0x107;
//! };
//! ```
//!
//! bindgen still writes the class's constants, typed by the alias and
//! initialized with an integer:
//!
//! ```text
//! pub type _Ctype_constants_base_mask = __bindgen_marker_Opaque<u16>;
//! pub const _Ctype_constants_base_alnum:
//!     __bindgen_marker_Const<root::std::_Ctype_constants_base_mask> = 263;
//! ```
//!
//! which is E0308 in the mod autocxx emits verbatim. An opaque type holds no
//! value Rust can write, and retyping the constant as the alias's target would
//! hand out a type the header did not give it, so such a constant is taken out
//! of the bindgen mod and refused by name.

use indexmap::map::IndexMap as HashMap;
use indexmap::set::IndexSet as HashSet;
use syn::{Item, ItemMod, PathSegment, Type, TypePath};

use crate::conversion::type_helpers::{unwrap_const, unwrap_has_opaque, unwrap_volatile};
use crate::types::{make_ident, Namespace, QualifiedName};

/// The constants [`Self::take_from`] removed from a bindgen mod.
#[derive(Default)]
pub struct OpaqueTypedConstants(HashSet<QualifiedName>);

impl OpaqueTypedConstants {
    /// Remove from `bindgen_mod` every constant whose type is an opaque blob,
    /// itself or through aliases, and remember its name.
    pub fn take_from(bindgen_mod: &mut ItemMod) -> Self {
        let mut taken = Self::default();
        let Some((_, items)) = &mut bindgen_mod.content else {
            return taken;
        };
        for item in items {
            if let Item::Mod(root_mod) = item {
                if root_mod.ident == "root" {
                    let mut aliases = HashMap::new();
                    collect_aliases(root_mod, &Namespace::new(), &mut aliases);
                    let blobs = BlobAliases(aliases);
                    taken.remove_in_mod(root_mod, &Namespace::new(), &blobs);
                }
            }
        }
        taken
    }

    /// Whether the constant of this name was removed.
    #[must_use]
    pub fn contains(&self, name: &QualifiedName) -> bool {
        self.0.contains(name)
    }

    fn remove_in_mod(&mut self, item_mod: &mut ItemMod, ns: &Namespace, blobs: &BlobAliases) {
        let Some((_, items)) = &mut item_mod.content else {
            return;
        };
        items.retain(|item| match item {
            Item::Const(c) if blobs.is_blob(&c.ty, ns) => {
                self.0
                    .insert(QualifiedName::new(ns, make_ident(c.ident.to_string())));
                false
            }
            _ => true,
        });
        for item in items {
            if let Item::Mod(m) = item {
                self.remove_in_mod(m, &ns.push(m.ident.to_string()), blobs);
            }
        }
    }
}

/// Every non-generic `pub type` of a bindgen mod, with the namespace it is in.
struct BlobAliases(HashMap<QualifiedName, (Namespace, Type)>);

impl BlobAliases {
    /// Whether `ty`, written in `ns`, is an opaque blob once `const`,
    /// `volatile` and aliases are seen through.
    fn is_blob(&self, ty: &Type, ns: &Namespace) -> bool {
        let mut followed = HashSet::new();
        let mut ty = ty;
        let mut ns = ns;
        loop {
            let Type::Path(path) = ty else {
                return false;
            };
            if let Some(inner) = unwrap_const(path).or_else(|| unwrap_volatile(path)) {
                ty = inner;
                continue;
            }
            if unwrap_has_opaque(path).is_some() {
                return true;
            }
            let Some(name) = alias_name(path, ns) else {
                return false;
            };
            let Some((target_ns, target)) = self.0.get(&name) else {
                return false;
            };
            if !followed.insert(name) {
                return false;
            }
            ty = target;
            ns = target_ns;
        }
    }
}

/// The item `path`, written in `ns`, names: a path from `root`, or a single
/// identifier in `ns` itself.
fn alias_name(path: &TypePath, ns: &Namespace) -> Option<QualifiedName> {
    if path.qself.is_some() {
        return None;
    }
    let segments: Vec<&PathSegment> = path.path.segments.iter().collect();
    let (last, rest) = segments.split_last()?;
    if !last.arguments.is_none() {
        return None;
    }
    let ident = make_ident(last.ident.to_string());
    match rest.split_first() {
        None => Some(QualifiedName::new(ns, ident)),
        Some((first, middle)) if first.ident == "root" => {
            let target_ns = middle
                .iter()
                .fold(Namespace::new(), |ns, seg| ns.push(seg.ident.to_string()));
            Some(QualifiedName::new(&target_ns, ident))
        }
        Some(_) => None,
    }
}

fn collect_aliases(
    item_mod: &ItemMod,
    ns: &Namespace,
    aliases: &mut HashMap<QualifiedName, (Namespace, Type)>,
) {
    let Some((_, items)) = &item_mod.content else {
        return;
    };
    for item in items {
        match item {
            Item::Type(alias) if alias.generics.params.is_empty() => {
                aliases.insert(
                    QualifiedName::new(ns, make_ident(alias.ident.to_string())),
                    (ns.clone(), (*alias.ty).clone()),
                );
            }
            Item::Mod(m) => collect_aliases(m, &ns.push(m.ident.to_string()), aliases),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::OpaqueTypedConstants;
    use crate::types::{make_ident, Namespace, QualifiedName};
    use syn::{parse_quote, ItemMod};

    fn name(ns: &[&str], id: &str) -> QualifiedName {
        let ns = ns
            .iter()
            .fold(Namespace::new(), |ns, seg| ns.push((*seg).to_string()));
        QualifiedName::new(&ns, make_ident(id))
    }

    #[test]
    fn removes_constants_typed_by_an_opaque_alias() {
        let mut bindgen_mod: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    pub mod std {
                        pub type B_mask = __bindgen_marker_Opaque<u16>;
                        pub type B_other = root::std::B_mask;
                        pub type B_plain = i16;
                        pub const B_alnum: __bindgen_marker_Const<root::std::B_mask,> = 263;
                        pub const B_chained: __bindgen_marker_Const<B_other> = 1;
                        pub const B_direct: __bindgen_marker_Opaque<u16> = 2;
                        pub const B_kept: __bindgen_marker_Const<root::std::B_plain> = 3;
                        pub const B_int: i16 = 4;
                    }
                    pub mod cc {
                        pub const elsewhere: __bindgen_marker_Const<root::std::B_mask> = 5;
                        pub const B_mask: i16 = 6;
                    }
                }
            }
        };
        let taken = OpaqueTypedConstants::take_from(&mut bindgen_mod);
        for removed in ["B_alnum", "B_chained", "B_direct"] {
            assert!(taken.contains(&name(&["std"], removed)), "{removed}");
        }
        assert!(taken.contains(&name(&["cc"], "elsewhere")));
        for kept in ["B_kept", "B_int"] {
            assert!(!taken.contains(&name(&["std"], kept)), "{kept}");
        }
        assert!(!taken.contains(&name(&["cc"], "B_mask")));
        let text = quote::quote!(#bindgen_mod).to_string();
        for removed in ["B_alnum", "B_chained", "B_direct", "elsewhere"] {
            assert!(!text.contains(removed), "{removed}");
        }
        for kept in ["B_kept", "B_int", "B_mask"] {
            assert!(text.contains(kept), "{kept}");
        }
    }

    #[test]
    fn alias_cycles_end() {
        let mut bindgen_mod: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    pub type A = B;
                    pub type B = A;
                    pub const C: A = 1;
                }
            }
        };
        let taken = OpaqueTypedConstants::take_from(&mut bindgen_mod);
        assert!(!taken.contains(&name(&[], "C")));
    }
}
