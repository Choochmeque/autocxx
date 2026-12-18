// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Virtual functions, abstract classes and what a Rust subclass can override.

use crate::code_checkers::{make_checks, make_string_finder};
use autocxx_integration_tests::run_test_ex;
use indoc::indoc;
use quote::quote;

/// A class inheriting a pure virtual function from a class template
/// instantiation, and overriding nothing, is abstract: nothing creates one,
/// and its note says why. One which overrides the function, directly or in a
/// class between, is created as usual.
#[test]
fn test_pure_virtual_inherited_from_instantiation_is_abstract() {
    let hdr = indoc! {"
        #include <cstdint>
        template <class T> struct PvBase {
            virtual ~PvBase() {}
            virtual void take(T) = 0;
        };
        struct PvLeft : PvBase<int32_t> {
            PvLeft() {}
            int32_t own() const { return 1; }
        };
        struct PvDone : PvBase<int32_t> {
            PvDone() {}
            void take(int32_t) override {}
            int32_t own() const { return 2; }
        };
        struct PvLater : PvLeft {
            PvLater() {}
            void take(int32_t) override {}
            int32_t later() const { return 3; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::PvDone::new().within_unique_ptr().own(), 2);
            assert_eq!(ffi::PvLater::new().within_unique_ptr().later(), 3);
        },
        quote! {
            generate!("PvLeft")
            generate!("PvDone")
            generate!("PvLater")
        },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "It inherits the pure virtual function `take` from `PvBase<int>`".to_string(),
        ])])),
        None,
    );
}
