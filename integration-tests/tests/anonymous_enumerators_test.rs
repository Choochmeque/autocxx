// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Enumerators of unnamed enums declared in namespaces.

use crate::code_checkers::{make_checks, make_string_finder};
use autocxx_integration_tests::run_test_ex;
use indoc::indoc;
use quote::quote;

/// An enumerator of an unnamed enum is a member of the namespace enclosing
/// the enum, so it is bound there under its own name, in a namespace and in a
/// nested one. Each is asked for by that name. One which hides a class of the
/// same name gives the name to the class, which binds, and is left out with a
/// note, as at global scope.
#[test]
fn test_enumerators_of_unnamed_enums_in_namespaces_keep_their_names() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace ae_n {
        class ae_X { public: int32_t v; };
        enum { ae_X = 1 };
        enum { ae_Y = 2 };
        namespace ae_inner { enum { ae_Z = 3 }; }
        inline class ae_X ae_make(int32_t v) { class ae_X x; x.v = v; return x; }
        inline int32_t ae_read(const class ae_X& x) { return x.v; }
        }
    "};
    let rs = quote! {
        assert_eq!(ffi::ae_n::ae_Y, 2);
        assert_eq!(ffi::ae_n::ae_inner::ae_Z, 3);
        let x = ffi::ae_n::ae_make(5).within_unique_ptr();
        assert_eq!(ffi::ae_n::ae_read(&x), 5);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! { generate_ns!("ae_n") },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "C++ declares a type of this name in the same scope, which hides this constant"
                .to_string(),
        ])])),
        None,
    );
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::ae_n::ae_Y, 2);
            assert_eq!(ffi::ae_n::ae_inner::ae_Z, 3);
        },
        quote! { generate!("ae_n::ae_Y") generate!("ae_n::ae_inner::ae_Z") },
        None,
        None,
        None,
    );
}
