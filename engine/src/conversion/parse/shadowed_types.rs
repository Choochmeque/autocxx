// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use indexmap::set::IndexSet as HashSet;
use syn::{ForeignItem, ImplItem, Item, Type};

use crate::parse_callbacks::ParseCallbackResults;
use crate::types::{
    make_ident, strip_bindgen_original_suffix_from_ident, Namespace, QualifiedName,
};

/// Find the names of types which C++ will refuse to look up by their plain
/// name, because something else of the same name is declared in the same scope.
///
/// This is legal, and common, C++:
///
/// ```cpp
/// struct stat { ... };
/// extern struct stat stat;
/// ```
///
/// The variable hides the type, so from that point on `stat` alone names the
/// variable and only the elaborated form `struct stat` names the type. Any
/// C++ we generate which spells such a type by its plain name will fail to
/// compile with "must use 'struct' tag to refer to type 'stat' in this scope".
/// See [`crate::conversion::codegen_cpp::type_to_cpp::CppNameMap`] for what we
/// do about it.
///
/// A function hides a type in exactly the same way and for the same reason -
/// [basic.scope.hiding] lets "the name of a variable, data member, function, or
/// enumerator" hide a class or enumeration name - so
///
/// ```cpp
/// struct foo { ... };
/// void foo();
/// ```
///
/// needs the same treatment. So does an enumerator of an unscoped enum,
/// which is a member of the enclosing scope:
///
/// ```cpp
/// struct bar { ... };
/// enum { bar };
/// ```
///
/// We spot the hiding declaration in `bindgen`'s output, where it appears
/// alongside the `struct` of the same name: a variable as a `static` in an
/// `extern "C"` block, a function as a `fn` in one, a constant or an
/// anonymous enum's enumerator as a `const`, a named enum's enumerator as an
/// associated `const` of the enum or a variant of it. The rest of the engine
/// never sees either of them, because [`crate::conversion::apivec::ApiVec`]
/// requires each API to have a unique name and resolves the clash in favour of
/// the type. That's why this scan runs over the raw `bindgen` output rather
/// than over `Api`s.
///
/// A name recorded here which turns out not to belong to a type is simply
/// never looked up: the alias map is built by intersecting this set with the
/// types we actually found.
pub fn find_shadowed_types(
    items: &[Item],
    parse_callback_results: &ParseCallbackResults,
) -> HashSet<QualifiedName> {
    let mut shadowed = HashSet::new();
    // With namespaces enabled, bindgen puts everything inside a mod called
    // 'root', which corresponds to the global namespace.
    for item in items {
        if let Item::Mod(root_mod) = item {
            if let Some((_, items)) = &root_mod.content {
                scan_mod(
                    items,
                    &Namespace::new(),
                    parse_callback_results,
                    &mut shadowed,
                );
            }
        }
    }
    shadowed
}

fn scan_mod(
    items: &[Item],
    ns: &Namespace,
    parse_callback_results: &ParseCallbackResults,
    shadowed: &mut HashSet<QualifiedName>,
) {
    // A scoped enum's enumerators are its own members; bindgen writes both
    // kinds alike, so the callbacks tell them apart.
    let unscoped_enum = |ident: &syn::Ident| {
        let name = QualifiedName::new(ns, ident.clone().into());
        parse_callback_results.enum_representation(&name).is_some()
            && !parse_callback_results.is_scoped_enum(&name)
    };
    for item in items {
        match item {
            Item::Const(c) => {
                let name = anonymous_enumerator_in_namespace(c, ns, parse_callback_results)
                    .map_or_else(|| c.ident.clone().into(), make_ident);
                shadowed.insert(QualifiedName::new(ns, name));
            }
            Item::Impl(imp) => {
                let Type::Path(self_ty) = &*imp.self_ty else {
                    continue;
                };
                let Some(enum_name) = self_ty.path.segments.last() else {
                    continue;
                };
                if !unscoped_enum(&enum_name.ident) {
                    continue;
                }
                for impl_item in &imp.items {
                    if let ImplItem::Const(c) = impl_item {
                        shadowed.insert(QualifiedName::new(ns, c.ident.clone().into()));
                    }
                }
            }
            Item::Enum(e) if unscoped_enum(&e.ident) => {
                for variant in &e.variants {
                    shadowed.insert(QualifiedName::new(ns, variant.ident.clone().into()));
                }
            }
            Item::ForeignMod(fm) => {
                for foreign_item in &fm.items {
                    match foreign_item {
                        ForeignItem::Static(s) => {
                            shadowed.insert(QualifiedName::new(ns, s.ident.clone().into()));
                        }
                        ForeignItem::Fn(f) => {
                            // `bindgen` renames the functions it declares so
                            // that we can generate wrappers of our own beside
                            // them; the C++ name is what does the hiding.
                            // Methods arrive here too, but with their class
                            // name flattened into them (`Bob_get`), so they
                            // can't be confused with a namespace-scope type.
                            shadowed.insert(QualifiedName::new(
                                ns,
                                strip_bindgen_original_suffix_from_ident(&f.sig.ident).into(),
                            ));
                        }
                        _ => {}
                    }
                }
            }
            Item::Mod(itm) => {
                if let Some((_, items)) = &itm.content {
                    scan_mod(
                        items,
                        &ns.push(itm.ident.to_string()),
                        parse_callback_results,
                        shadowed,
                    );
                }
            }
            _ => {}
        }
    }
}

/// The C++ name of `c`, if it is an enumerator of an anonymous enum declared
/// in a namespace: bindgen names that `{namespace}_{enumerator}`.
fn anonymous_enumerator_in_namespace(
    c: &syn::ItemConst,
    ns: &Namespace,
    parse_callback_results: &ParseCallbackResults,
) -> Option<String> {
    let Type::Path(ty) = &*c.ty else {
        return None;
    };
    let anonymous = ty
        .path
        .segments
        .last()
        .is_some_and(|segment| segment.ident.to_string().starts_with("_bindgen_ty_"));
    let innermost = ns.iter().last()?;
    let ident = c.ident.to_string();
    let enumerator = ident.strip_prefix(innermost)?.strip_prefix('_')?;
    (anonymous && parse_callback_results.declares_enum(enumerator)).then(|| enumerator.to_string())
}
