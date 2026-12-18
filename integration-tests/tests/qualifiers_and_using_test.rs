// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! `volatile` in the positions a plain parameter's rules do not reach.

use autocxx_integration_tests::{run_test, run_test_expect_fail_with_error};
use indoc::indoc;
use quote::quote;

/// The start of the note for a closure or function pointer signature with a
/// `volatile` pointee.
const VOLATILE_IN_SIGNATURE: &str = "points or refers to something `volatile`";

/// A `std::function` parameter whose own parameter points to `volatile`
/// storage is refused: a closure over a plain pointer would read what C++
/// declared `volatile` with ordinary loads, and C++ does not convert the
/// `std::function` autocxx would make to the one declared.
#[test]
fn test_volatile_pointee_in_std_function_parameter_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <functional>
        void visit_register(std::function<void(volatile int32_t*)> f);
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &["visit_register"],
        &[],
        &format!(
            "This std::function parameter has a signature no Rust closure can be passed as: parameter 1 {VOLATILE_IN_SIGNATURE}"
        ),
    );
}

/// The same for what the `std::function` returns.
#[test]
fn test_volatile_pointee_in_std_function_return_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <functional>
        void find_register(std::function<volatile int32_t*()> f);
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &["find_register"],
        &[],
        &format!(
            "This std::function parameter has a signature no Rust closure can be passed as: its return type {VOLATILE_IN_SIGNATURE}"
        ),
    );
}

/// A `volatile` class pointee has no spelling in the `std::function` autocxx
/// would write, so it is refused too.
#[test]
fn test_volatile_class_pointee_in_std_function_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <functional>
        struct Block { uint32_t a; };
        void visit_block(std::function<void(volatile Block*)> f);
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &["visit_block", "Block"],
        &[],
        &format!(
            "This std::function parameter has a signature no Rust closure can be passed as: parameter 1 {VOLATILE_IN_SIGNATURE}"
        ),
    );
}

/// A function pointer whose parameter points to a `volatile` scalar is
/// refused rather than handed to a closure over a plain pointer.
#[test]
fn test_volatile_pointee_in_function_pointer_parameter_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        void on_register(void (*cb)(volatile int32_t*));
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &["on_register"],
        &[],
        &format!(
            "This function pointer parameter has a signature autocxx cannot carry: parameter 1 {VOLATILE_IN_SIGNATURE}"
        ),
    );
}

/// The same through a typedef of the function pointer and through a
/// reference to `volatile`.
#[test]
fn test_volatile_referent_in_function_pointer_typedef_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        typedef void (*register_cb)(const volatile int32_t&);
        void on_status(register_cb cb);
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &["on_status"],
        &[],
        &format!(
            "This function pointer parameter has a signature autocxx cannot carry: parameter 1 {VOLATILE_IN_SIGNATURE}"
        ),
    );
}

/// The same where an alias hides the `volatile` from the signature.
#[test]
fn test_volatile_pointee_behind_an_alias_in_a_closure_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <functional>
        typedef volatile int32_t vreg;
        void visit_alias(std::function<void(vreg*)> f);
        void on_alias(void (*cb)(vreg*));
    "};
    for (name, expected) in [
        (
            "visit_alias",
            "This std::function parameter has a signature no Rust closure can be passed as: parameter 1",
        ),
        (
            "on_alias",
            "This function pointer parameter has a signature autocxx cannot carry: parameter 1",
        ),
    ] {
        run_test_expect_fail_with_error(
            "",
            hdr,
            quote! {},
            &[name],
            &[],
            &format!("{expected} {VOLATILE_IN_SIGNATURE}"),
        );
    }
}

/// A function pointer whose parameter points to a `volatile` class or to
/// `volatile void` still binds, as a plain function's parameter of that type
/// does: the callback gets a plain pointer, and the function pointer's type is
/// written from C++'s own spelling.
#[test]
fn test_volatile_class_pointee_in_function_pointer_still_binds() {
    let cxx = indoc! {"
        static volatile Block block_storage;
        void on_block(void (*cb)(volatile Block*)) { cb(&block_storage); }
        void on_raw(void (*cb)(volatile void*)) { cb(&block_storage); }
    "};
    let hdr = indoc! {"
        #include <cstdint>
        struct Block { uint32_t a; };
        void on_block(void (*cb)(volatile Block*));
        void on_raw(void (*cb)(volatile void*));
    "};
    let rs = quote! {
        ffi::on_block(|p: *mut ffi::Block| assert!(!p.is_null()));
        ffi::on_raw(|p: *mut autocxx::c_void| assert!(!p.is_null()));
    };
    run_test(cxx, hdr, rs, &["on_block", "on_raw", "Block"], &[]);
}
