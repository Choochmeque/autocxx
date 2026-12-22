// Copyright 2020 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use autocxx_parser::IncludeCppConfig;
use syn::{parse_quote, Ident, Item};

/// The element types cxx instantiates `std::vector` for itself, by the names
/// its symbols give them (`FOR_EACH_STD_VECTOR` in cxx's `cxx.cc`). cxx names
/// the symbols of `impl CxxVector<T> {}` after `T`'s C++ name, so a global
/// type of one of these names would define cxx's own vector symbols again.
pub const CXX_OWN_VECTOR_ELEMENTS: &[&str] = &[
    "u8", "u16", "u32", "u64", "i8", "i16", "i32", "i64", "f32", "f64", "usize", "isize", "string",
];

pub fn create_impl_items(
    id: &Ident,
    movable: bool,
    destroyable: bool,
    config: &IncludeCppConfig,
) -> Vec<Item> {
    if config.exclude_impls {
        return vec![];
    }
    let mut results = Vec::new();
    if destroyable {
        results.extend([
            Item::Impl(parse_quote! {
                impl UniquePtr<#id> {}
            }),
            Item::Impl(parse_quote! {
                impl SharedPtr<#id> {}
            }),
            Item::Impl(parse_quote! {
                impl WeakPtr<#id> {}
            }),
        ]);
    }
    if movable {
        results.push(Item::Impl(parse_quote! {
            impl CxxVector<#id> {}
        }));
    }
    results
}
