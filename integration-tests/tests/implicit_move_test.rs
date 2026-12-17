// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The move constructor C++ declares, or not, for a class declaring a copy
//! assignment operator.

use autocxx_integration_tests::run_test;
use indoc::indoc;
use quote::quote;

/// A declared copy assignment operator keeps C++ from declaring a move
/// constructor, and a field which cannot be copied deletes the copy
/// constructor `std::move` would fall back to: the class cannot be moved.
#[test]
fn test_copy_assignment_without_copy_constructor_is_not_movable() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <memory>
        struct CaUnmovable {
            CaUnmovable() {}
            CaUnmovable& operator=(const CaUnmovable&) { return *this; }
            int32_t value() const { return 3; }
            std::unique_ptr<int32_t> p;
        };
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::CaUnmovable::new().within_unique_ptr().value(), 3);
            static_assertions::assert_not_impl_any!(ffi::CaUnmovable: autocxx::moveit::MoveNew);
        },
        &["CaUnmovable"],
        &[],
    );
}

/// Where the copy constructor is there, `std::move` selects it, so the class
/// can still be moved.
#[test]
fn test_copy_assignment_with_copy_constructor_is_movable() {
    let hdr = indoc! {"
        #include <cstdint>
        struct CaCopyable {
            CaCopyable() {}
            CaCopyable& operator=(const CaCopyable&) { return *this; }
            int32_t value() const { return 4; }
            int32_t v = 0;
        };
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::CaCopyable::new().within_unique_ptr().value(), 4);
            static_assertions::assert_impl_all!(ffi::CaCopyable: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
        },
        &["CaCopyable"],
        &[],
    );
}

/// So is one whose copy assignment operator takes a non-`const` reference.
#[test]
fn test_non_const_copy_assignment_without_copy_constructor_is_not_movable() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <memory>
        struct CaNonConst {
            CaNonConst() {}
            CaNonConst& operator=(CaNonConst&) { return *this; }
            int32_t value() const { return 5; }
            std::unique_ptr<int32_t> p;
        };
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::CaNonConst::new().within_unique_ptr().value(), 5);
            static_assertions::assert_not_impl_any!(ffi::CaNonConst: autocxx::moveit::MoveNew);
        },
        &["CaNonConst"],
        &[],
    );
}
