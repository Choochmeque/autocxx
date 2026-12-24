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
