// Copyright 2020 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

pub mod abstract_types;
pub mod allocators;
pub mod assignment;
pub mod bridge_type_names;
pub mod casts;
pub mod constructor_deps;
pub mod ctypes;
pub mod cv_policy;
pub mod cv_type;
pub mod deps;
mod depth_first;
pub mod destructibility;
pub mod doc_label;
pub mod field_accessors;
pub mod fun;
pub mod gc;
pub mod map_lookup;
pub mod name_check;
pub mod pod; // hey, that rhymes
pub mod remove_ignored;
mod replace_hopeless_typedef_targets;
pub mod statics;
pub mod tdef;
pub mod type_converter;
pub mod using_reexports;
pub mod vector_elements;

pub use name_check::{check_names, refuse_items_in_ambiguous_namespaces};
pub use replace_hopeless_typedef_targets::replace_hopeless_typedef_targets;
