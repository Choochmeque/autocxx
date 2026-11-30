// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! bindgen's `__bindgen_marker_Specialization<Written, (A0, A1, ...)>`.
//!
//! bindgen writes a template instantiation as `Written`: its template applied
//! to the arguments for the parameters the definition uses, under the names
//! the header spelled them with. The marker adds every argument of the
//! specialization as clang's canonical type has them. It is a fake type, so
//! nothing which reaches rustc or the analysis may still hold one.

use syn::{
    visit_mut::{self, VisitMut},
    GenericArgument, Item, ItemMod, PathArguments, Type, TypePath,
};

const MARKER: &str = "__bindgen_marker_Specialization";

/// `Written` and the canonical arguments, if `typ` is a marker.
fn marker_parts(typ: &TypePath) -> Option<(&Type, &Type)> {
    if typ.qself.is_some() {
        return None;
    }
    let last = typ.path.segments.last()?;
    if last.ident != MARKER {
        return None;
    }
    let PathArguments::AngleBracketed(args) = &last.arguments else {
        return None;
    };
    let mut args = args.args.iter();
    match (args.next(), args.next()) {
        (Some(GenericArgument::Type(written)), Some(GenericArgument::Type(arguments))) => {
            Some((written, arguments))
        }
        _ => None,
    }
}

/// Writes every marker back as its `Written`, which is what bindgen emits
/// without the marker.
struct Strip;

impl VisitMut for Strip {
    fn visit_type_mut(&mut self, ty: &mut Type) {
        if let Type::Path(typ) = ty {
            if let Some((written, _)) = marker_parts(typ) {
                *ty = written.clone();
                self.visit_type_mut(ty);
                return;
            }
        }
        visit_mut::visit_type_mut(self, ty);
    }
}

/// The bindgen mod as bindgen writes it without the marker: what is emitted
/// verbatim.
pub(crate) fn strip_specialization_markers(module: &mut ItemMod) {
    Strip.visit_item_mod_mut(module);
}

/// The items the analysis reads.
pub(crate) fn items_for_analysis(items: &[Item]) -> Vec<Item> {
    let mut items = items.to_vec();
    for item in &mut items {
        Strip.visit_item_mut(item);
    }
    items
}
