// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Parameter names which meet once made Rust identifiers.

use autocxx_integration_tests::run_test_ex;
use indoc::indoc;
use quote::quote;

/// `type` becomes `type_` in Rust, which a second parameter is already
/// called; both still reach C++, and a directive still finds each by its
/// C++ name.
#[test]
fn test_parameters_meeting_under_one_rust_name() {
    let hdr = indoc! {"
        #include <cstdint>
        inline int32_t pn_sum(int32_t type, int32_t type_) { return type - type_; }
        inline const int32_t& pn_pick(const int32_t& type, const int32_t& type_) { return type_ < type ? type_ : type; }
        struct PnThing {
            int32_t pn_diff(int32_t type, int32_t type_) const { return type - type_; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::pn_sum(5, 2), 3);
            let (a, b) = (7, 4);
            assert_eq!(*ffi::pn_pick(&a, &b), 4);
            assert_eq!(ffi::PnThing::new().within_unique_ptr().pn_diff(9, 1), 8);
        },
        quote! {
            generate!("pn_sum")
            generate!("pn_pick")
            generate!("PnThing")
            returns_borrow_from!("pn_pick", "type_")
        },
        None,
        None,
        None,
    );
}
