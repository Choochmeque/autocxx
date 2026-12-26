// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! A data member's setter is a name autocxx makes up. A member C++ declares
//! under that name keeps it, whichever base declares it.

use crate::code_checkers::{make_checks, make_string_absence_finder, make_string_finder};
use autocxx_integration_tests::run_test_ex;
use indoc::indoc;
use quote::quote;

/// A member function a class template instantiation among the bases declares
/// keeps the name, as one a named base declares does, and the call reaches it.
#[test]
fn test_instantiation_member_keeps_the_setter_name() {
    let hdr = indoc! {"
        #include <cstdint>
        template <class T> struct an_T1 {
            T v{};
            int32_t got = 0;
            void set_n(int32_t x) { got = x; }
            int32_t gotv() const { return got; }
        };
        struct an_D : an_T1<int32_t> { an_D() {} int32_t n = 2; };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let mut d = ffi::an_D::new().within_unique_ptr();
            d.pin_mut().set_n(4);
            assert_eq!(d.gotv(), 4);
            assert_eq!(d.n(), 2);
        },
        quote! {
            concrete!("an_T1<int32_t>", AnT1Int)
            instantiable!("AnT1Int")
            generate!("an_D")
        },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "autocxx generated no setter: `an_D` already has a member called `set_n`.".to_string(),
        ])])),
        None,
    );
}

/// A class may inherit a member of the setter's name through a base whose
/// own bases autocxx does not see: an instantiation of a class template with
/// bases, one written as a specialization, or a class deriving from either.
/// The setter is withheld and its note says why. The getter stays.
#[test]
fn test_setter_is_withheld_where_a_base_may_declare_its_name() {
    let hdr = indoc! {"
        #include <cstdint>
        template <class T> struct an_W : T {};
        struct an_A { void set_y(int32_t) {} };
        struct an_WD : an_W<an_A> { an_WD() {} int32_t y = 2; };
        struct an_WE : an_WD { an_WE() {} int32_t z = 3; };
        template <class T> struct an_S {};
        template <> struct an_S<int32_t> : an_A {};
        struct an_SD : an_S<int32_t> { an_SD() {} int32_t y = 4; };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let mut wd = ffi::an_WD::new().within_unique_ptr();
            assert_eq!(wd.y(), 2);
            assert_eq!(wd.pin_mut().set_y(5), -1);
            let mut we = ffi::an_WE::new().within_unique_ptr();
            assert_eq!(we.z(), 3);
            assert_eq!(we.pin_mut().set_z(5), -1);
            let mut sd = ffi::an_SD::new().within_unique_ptr();
            assert_eq!(sd.y(), 4);
            assert_eq!(sd.pin_mut().set_y(5), -1);
        },
        quote! { generate!("an_WD") generate!("an_WE") generate!("an_SD") },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "autocxx generated no setter: `an_WD` may have a member called `set_y`, and autocxx cannot tell: this class has a base bindgen does not name, such as a class template instantiation.".to_string(),
            "autocxx generated no setter: `an_WE` may have a member called `set_z`, and autocxx cannot tell: the bases of this class reach `an_WD`, which has a base bindgen does not name, such as a class template instantiation.".to_string(),
            "autocxx generated no setter: `an_SD` may have a member called `set_y`, and autocxx cannot tell: this class has a base bindgen does not name, such as a class template instantiation.".to_string(),
        ])])),
        Some(quote! {
            /// A setter of the class would be called instead of these.
            trait NoSetter {
                fn set_y(self: std::pin::Pin<&mut Self>, _: i32) -> i32 {
                    -1
                }
                fn set_z(self: std::pin::Pin<&mut Self>, _: i32) -> i32 {
                    -1
                }
            }
            impl NoSetter for ffi::an_WD {}
            impl NoSetter for ffi::an_WE {}
            impl NoSetter for ffi::an_SD {}
        }),
    );
}

/// A class with no base, one deriving from a class and one deriving from an
/// instantiation of a class template without bases keep their setters.
#[test]
fn test_setter_is_kept_where_no_base_can_declare_its_name() {
    let hdr = indoc! {"
        #include <cstdint>
        struct an_P { an_P() {} int32_t p = 1; };
        struct an_Q : an_P { an_Q() {} int32_t q = 2; };
        template <class T> struct an_N { T held{}; };
        struct an_R : an_N<int32_t> { an_R() {} int32_t r = 3; };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let mut p = ffi::an_P::new().within_unique_ptr();
            p.pin_mut().set_p(11);
            assert_eq!(p.p(), 11);
            let mut q = ffi::an_Q::new().within_unique_ptr();
            q.pin_mut().set_q(12);
            assert_eq!(q.q(), 12);
            let mut r = ffi::an_R::new().within_unique_ptr();
            r.pin_mut().set_r(13);
            assert_eq!(r.r(), 13);
        },
        quote! { generate!("an_P") generate!("an_Q") generate!("an_R") },
        None,
        Some(make_checks(vec![make_string_absence_finder(vec![
            "autocxx generated no setter".to_string(),
        ])])),
        None,
    );
}

/// A static member named by a Rust keyword keeps the name with `_` appended
/// beside a private member of that name in an instantiation, which autocxx
/// does not bind.
#[test]
fn test_static_member_keeps_its_name_beside_an_instantiation_member() {
    let hdr = indoc! {"
        #include <cstdint>
        template <class T> struct an_K { private: void type_() {} };
        struct an_KD : an_K<int32_t> { static constexpr int32_t type = 7; };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::an_KD::type_, 7);
        },
        quote! { generate!("an_KD") },
        None,
        None,
        None,
    );
}

/// An explicit instantiation of a class template is the class an implicit one
/// makes, wherever the header instantiates it and whether a macro writes it.
/// A class deriving from one keeps its setters.
#[test]
fn test_setter_is_kept_beside_an_explicit_instantiation() {
    let hdr = indoc! {"
        #include <cstdint>
        template <class T> struct an_X { T held{}; T get() const { return held; } };
        template struct an_X<int8_t>;
        struct an_X1 : an_X<int8_t> { an_X1() {} int32_t a = 1; };
        struct an_X2 : an_X<int16_t> { an_X2() {} int32_t b = 1; };
        template struct an_X<int16_t>;
        extern template struct an_X<int32_t>;
        struct an_X3 : an_X<int32_t> { an_X3() {} int32_t c = 1; };
        template <class T> struct an_Empty {};
        template /* the template's */ struct an_Empty<an_X<int8_t>>;
        struct an_X4 : an_Empty<an_X<int8_t>> { an_X4() {} int32_t d = 1; };
        #define AN_INSTANTIATE(T) template struct an_X<T>;
        AN_INSTANTIATE(int64_t)
        struct an_X5 : an_X<int64_t> { an_X5() {} int32_t e = 1; };
        #define AN_TEMPLATE template
        AN_TEMPLATE struct an_X<uint8_t>;
        struct an_X6 : an_X<uint8_t> { an_X6() {} int32_t f = 1; };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let mut x1 = ffi::an_X1::new().within_unique_ptr();
            x1.pin_mut().set_a(11);
            assert_eq!(x1.a(), 11);
            let mut x2 = ffi::an_X2::new().within_unique_ptr();
            x2.pin_mut().set_b(12);
            assert_eq!(x2.b(), 12);
            let mut x3 = ffi::an_X3::new().within_unique_ptr();
            x3.pin_mut().set_c(13);
            assert_eq!(x3.c(), 13);
            let mut x4 = ffi::an_X4::new().within_unique_ptr();
            x4.pin_mut().set_d(14);
            assert_eq!(x4.d(), 14);
            let mut x5 = ffi::an_X5::new().within_unique_ptr();
            x5.pin_mut().set_e(15);
            assert_eq!(x5.e(), 15);
            let mut x6 = ffi::an_X6::new().within_unique_ptr();
            x6.pin_mut().set_f(16);
            assert_eq!(x6.f(), 16);
        },
        quote! {
            generate!("an_X1") generate!("an_X2") generate!("an_X3")
            generate!("an_X4") generate!("an_X5") generate!("an_X6")
        },
        None,
        Some(make_checks(vec![make_string_absence_finder(vec![
            "autocxx generated no setter".to_string(),
        ])])),
        None,
    );
}

/// The members of an explicit instantiation are the template's, so one of the
/// setter's name keeps it and a class deriving from it has them bound.
#[test]
fn test_explicit_instantiation_member_keeps_the_setter_name() {
    let hdr = indoc! {"
        #include <cstdint>
        template <class T> struct an_Y {
            T v{};
            int32_t got = 0;
            void set_n(int32_t x) { got = x; }
            int32_t gotv() const { return got; }
        };
        template struct an_Y<int32_t>;
        struct an_YD : an_Y<int32_t> { an_YD() {} int32_t n = 2; };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let mut d = ffi::an_YD::new().within_unique_ptr();
            d.pin_mut().set_n(4);
            assert_eq!(d.gotv(), 4);
            assert_eq!(d.n(), 2);
        },
        quote! {
            concrete!("an_Y<int32_t>", AnYInt)
            instantiable!("AnYInt")
            generate!("an_YD")
        },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "autocxx generated no setter: `an_YD` already has a member called `set_n`.".to_string(),
        ])])),
        None,
    );
}

/// An explicit specialization declares members of its own, also one a macro
/// writes, so a class deriving from one has its setter withheld.
#[test]
fn test_setter_is_withheld_beside_an_explicit_specialization() {
    let hdr = indoc! {"
        #include <cstdint>
        template <class T> struct an_Z { T held{}; };
        template /* its own */ <> struct an_Z<int8_t> { void set_a(int32_t) {} };
        struct an_Z1 : an_Z<int8_t> { an_Z1() {} int32_t a = 1; };
        #define AN_SPECIALIZE(T, M) template <> struct an_Z<T> { void M(int32_t) {} };
        AN_SPECIALIZE(int16_t, set_b)
        struct an_Z2 : an_Z<int16_t> { an_Z2() {} int32_t b = 1; };
        #define AN_TEMPLATE template
        AN_TEMPLATE <> struct an_Z<int32_t> { void set_c(int32_t) {} };
        struct an_Z3 : an_Z<int32_t> { an_Z3() {} int32_t c = 1; };
    "};
    let withheld = |class: &str, setter: &str| {
        format!("autocxx generated no setter: `{class}` may have a member called `{setter}`")
    };
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::an_Z1::new().within_unique_ptr().a(), 1);
            assert_eq!(ffi::an_Z2::new().within_unique_ptr().b(), 1);
            assert_eq!(ffi::an_Z3::new().within_unique_ptr().c(), 1);
        },
        quote! { generate!("an_Z1") generate!("an_Z2") generate!("an_Z3") },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            withheld("an_Z1", "set_a"),
            withheld("an_Z2", "set_b"),
            withheld("an_Z3", "set_c"),
        ])])),
        None,
    );
}
