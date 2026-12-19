// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! What one record of a function's declaration knows and another needs: a
//! using-declared member beside an own member, and a typed pointer to an
//! overload whose return type is itself qualified.

use crate::code_checkers::{make_string_absence_finder, make_string_finder};
use autocxx_integration_tests::{directives_from_lists, run_test, run_test_ex};
use indoc::indoc;
use quote::quote;

/// An own member taking `char` does not hide a base's taking `uint32_t`: C++
/// hides only behind the same parameter types, so the base's is bound.
#[test]
fn test_using_declaration_beside_an_own_member_of_another_parameter_type() {
    let hdr = indoc! {"
        #include <cstdint>
        struct dp_B {
            uint32_t pick(uint32_t x) const { return x + 50; }
        };
        struct dp_D : public dp_B {
            using dp_B::pick;
            uint32_t pick(char) const { return 7; }
        };
    "};
    let rs = quote! {
        let d = ffi::dp_D::new().within_unique_ptr();
        assert_eq!(d.pick(0), 7);
        assert_eq!(d.pick1(5), 55);
    };
    run_test("", hdr, rs, &["dp_D"], &[]);
}

/// The same for a class parameter against an arithmetic one, and two classes.
#[test]
fn test_using_declaration_beside_own_members_taking_other_classes() {
    let hdr = indoc! {"
        #include <cstdint>
        struct dp_X { uint32_t v; };
        struct dp_Y { uint32_t v; };
        struct dp_B {
            uint32_t take(const dp_X& x) const { return x.v + 50; }
            uint32_t give(double) const { return 60; }
        };
        struct dp_D : public dp_B {
            using dp_B::take;
            using dp_B::give;
            uint32_t take(const dp_Y& y) const { return y.v + 7; }
            uint32_t give(const dp_Y&) const { return 8; }
        };
    "};
    let rs = quote! {
        let d = ffi::dp_D::new().within_unique_ptr();
        let x = ffi::dp_X { v: 1 };
        assert_eq!(d.take1(&x), 51);
        assert_eq!(d.give1(1.0), 60);
    };
    run_test("", hdr, rs, &["dp_D"], &["dp_X", "dp_Y"]);
}

/// An own `volatile` member is another overload than the base's, which C++
/// does not hide behind it: the base's is bound, the own one refused.
#[test]
fn test_using_declaration_beside_an_own_volatile_member() {
    let hdr = indoc! {"
        #include <cstdint>
        struct dv_B {
            uint32_t pick(uint32_t x) { return x + 50; }
            uint32_t peek(uint32_t x) const { return x + 60; }
        };
        struct dv_D : public dv_B {
            using dv_B::pick;
            using dv_B::peek;
            uint32_t pick(uint32_t x) volatile { return x + 7; }
            uint32_t peek(uint32_t x) const volatile { return x + 8; }
        };
    "};
    let rs = quote! {
        let mut d = ffi::dv_D::new().within_unique_ptr();
        assert_eq!(d.pin_mut().pick1(5), 55);
        assert_eq!(d.peek1(5), 65);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["dv_D"], &[], None),
        None,
        Some(make_string_finder(vec![
            "fn pick (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
            "fn peek (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
        ])),
        None,
    );
}

/// A call by name cannot pick between `f(int)` and `f(int, int = 0)`, so each
/// is called through a pointer of its own type, which writes the `const` C++
/// A `const` class result is copied out of the call by a constructor the
/// class may not have, so no typed pointer is made for it, and the overload a
/// `Box<I>` and `Box<int>` may be one C++ type under two generated names: an
/// own member taking one may hide the base's taking the other.
#[test]
fn test_using_declaration_beside_an_own_member_taking_an_instantiation_leaves_a_note() {
    let hdr = indoc! {"
        #include <cstdint>
        using dq_I = int32_t;
        template <class T> struct dq_Box { T value; };
        struct dq_B2 {
            int32_t pick(const dq_Box<dq_I>&) const { return 1; }
        };
        struct dq_D2 : public dq_B2 {
            using dq_B2::pick;
            int32_t pick(const dq_Box<int32_t>&) const { return 2; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {},
        directives_from_lists(&["dq_D2"], &[], None),
        None,
        Some(make_string_finder(vec![
            "fn pick1 (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
        ])),
        None,
    );
}

/// `int` and `int32_t` may be one C++ type, so an own member taking one may
/// hide the base's taking the other: the base's is not bound beside it.
#[test]
fn test_using_declaration_beside_an_own_member_of_a_maybe_equal_integer_leaves_a_note() {
    let hdr = indoc! {"
        #include <cstdint>
        struct dq_B {
            int32_t pick(int x) const { return x + 50; }
        };
        struct dq_D : public dq_B {
            using dq_B::pick;
            int32_t pick(int32_t x) const { return x + 7; }
        };
    "};
    let rs = quote! {
        let d = ffi::dq_D::new().within_unique_ptr();
        assert_eq!(d.pick(5), 12);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["dq_D"], &[], None),
        None,
        Some(make_string_finder(vec![
            "fn pick1 (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
            "none of those tells an own member of this class apart from the base's here"
                .to_string(),
        ])),
        None,
    );
}

/// `int` and `int32_t` may be one C++ type, so `dd_f(a)` with an `int` may
/// select the overload taking `int32_t` instead of omitting `b`: no form
/// omitting it is bound, and both declarations are.
#[test]
fn test_no_omission_beside_an_overload_of_a_maybe_equal_integer() {
    let hdr = indoc! {"
        #include <cstdint>
        inline int32_t dd_f(int a, int b = 0) { return a + b; }
        inline int32_t dd_f(int32_t a) { return a + 100; }
    "};
    let rs = quote! {
        assert_eq!(ffi::dd_f(autocxx::c_int(5), autocxx::c_int(2)), 7);
        assert_eq!(ffi::dd_f1(5), 105);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["dd_f"], &[], None),
        None,
        Some(make_string_absence_finder(vec![
            "fn dd_f_omit1 (a".to_string()
        ])),
        None,
    );
}
