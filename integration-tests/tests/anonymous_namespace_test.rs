// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! What a header declares in an anonymous namespace.

use autocxx_integration_tests::run_test;
use indoc::indoc;
use quote::quote;

/// A namespace a header names like the module bindgen makes up for an
/// anonymous namespace is an ordinary namespace.
#[test]
fn test_namespace_named_like_an_anonymous_namespace_module_binds() {
    let hdr = indoc! {"
        namespace _bindgen_mod_id_5 {
            struct A { int x; };
            inline int get(const A& a) { return a.x; }
        }
    "};
    run_test(
        "",
        hdr,
        quote! {
            let a = ffi::_bindgen_mod_id_5::A { x: 3 };
            assert_eq!(ffi::_bindgen_mod_id_5::get(&a), c_int(3));
        },
        &["_bindgen_mod_id_5::get"],
        &["_bindgen_mod_id_5::A"],
    );
}
