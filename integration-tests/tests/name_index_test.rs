// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Which of two items asking for one Rust name gets it, and what the other is
//! called instead.

use autocxx_integration_tests::run_test_ex;
use indoc::indoc;
use quote::quote;

/// Overloads of a member ending in an underscore, one virtual: the virtual
/// one is numbered and the other keeps the name.
#[test]
fn test_virtual_overload_of_a_name_ending_in_an_underscore() {
    let hdr = indoc! {"
        #include <cstdint>
        struct A {
            uint32_t bar_(uint32_t) const { return 1; }
            virtual uint32_t bar_(uint64_t) const { return 2; }
            virtual ~A() {}
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let a = ffi::A::new().within_unique_ptr();
            assert_eq!(a.bar_(0u32), 1);
            assert_eq!(a.bar_1(0u64), 2);
        },
        quote! {
            generate!("A")
        },
        None,
        None,
        None,
    );
}

/// A form leaving out a default argument may take the key a method was filed
/// under before it was given its own name.
#[test]
fn test_omitted_form_takes_a_key_a_method_gave_up() {
    let hdr = indoc! {"
        #include <cstdint>
        struct A {
            uint32_t f_omit1() const { return 1; }
        };
        inline uint32_t A_f(uint32_t x = 2) { return x; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let a = ffi::A::new().within_unique_ptr();
            assert_eq!(a.f_omit1(), 1);
            assert_eq!(ffi::A_f_omit1(), 2);
        },
        quote! {
            generate!("A")
            generate!("A_f")
        },
        None,
        None,
        None,
    );
}
