// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The data members a class-scope `using Base::m;` brings in: static ones,
//! and ones which are not public where they are declared.

use crate::code_checkers::{make_checks, make_string_absence_finder, make_string_finder};
use autocxx_integration_tests::{directives_from_lists, run_test_ex};
use indoc::indoc;
use quote::quote;

/// A static data member gets the accessors or the associated constant on the
/// importer which it gets on its own class, whatever its access in the base:
/// through a chain, a private base and a nested class in a namespace too, and
/// for two importers whose names joined to the members' would be one.
#[test]
fn test_using_declared_static_data_members_bind_on_the_importer() {
    let hdr = indoc! {"
        #include <cstdint>
        struct sd_Base {
            static uint32_t pub_s;
            static const uint32_t pub_c = 5;
        protected:
            static uint32_t prot_s;
            static const uint32_t prot_c = 6;
            static thread_local uint32_t tl;
            static uint32_t type;
            static uint32_t arr[3];
        };
        struct sd_D : public sd_Base {
            using sd_Base::pub_s;
            using sd_Base::pub_c;
            using sd_Base::prot_s;
            using sd_Base::prot_c;
            using sd_Base::tl;
            using sd_Base::type;
            using sd_Base::arr;
            uint32_t set_type() const { return 1; }
        };
        struct sd_C : public sd_D {
            using sd_D::prot_s;
        };
        struct sd_XBase {
        protected:
            static uint32_t x_m;
            static uint32_t m;
        };
        struct sd_K : public sd_XBase {
            using sd_XBase::x_m;
        };
        struct sd_K_x : public sd_XBase {
            using sd_XBase::m;
        };
        namespace sd_ns {
        struct sd_N : public sd_Base {
            using sd_Base::pub_c;
        };
        struct Outer {
            class In : private sd_Base {
            public:
                using sd_Base::prot_s;
                using sd_Base::prot_c;
            protected:
                using sd_Base::pub_s;
            };
        };
        }
    "};
    let cxx = indoc! {"
        uint32_t sd_Base::pub_s = 1;
        uint32_t sd_Base::prot_s = 2;
        thread_local uint32_t sd_Base::tl = 3;
        uint32_t sd_Base::type = 4;
        uint32_t sd_Base::arr[3] = {0, 0, 0};
        uint32_t sd_XBase::x_m = 21;
        uint32_t sd_XBase::m = 22;
    "};
    run_test_ex(
        cxx,
        hdr,
        quote! {
            assert_eq!(unsafe { ffi::sd_D::pub_s() }, 1);
            unsafe { ffi::sd_D::set_pub_s(11) };
            assert_eq!(unsafe { ffi::sd_D::pub_s() }, 11);
            assert_eq!(ffi::sd_D::pub_c, 5);
            assert_eq!(ffi::sd_D::prot_c, 6);
            unsafe { ffi::sd_D::set_prot_s(12) };
            assert_eq!(unsafe { ffi::sd_D::prot_s() }, 12);
            assert_eq!(unsafe { *ffi::sd_D::tl() }, 3);
            assert_eq!(unsafe { ffi::sd_D::type_() }, 4);
            unsafe { ffi::sd_C::set_prot_s(13) };
            assert_eq!(unsafe { ffi::sd_D::prot_s() }, 13);
            unsafe { ffi::sd_ns::Outer_In::set_prot_s(14) };
            assert_eq!(unsafe { ffi::sd_C::prot_s() }, 14);
            assert_eq!(ffi::sd_ns::Outer_In::prot_c, 6);
            assert_eq!(ffi::sd_ns::sd_N::pub_c, 5);
            assert_eq!(unsafe { ffi::sd_K::x_m() }, 21);
            assert_eq!(unsafe { ffi::sd_K_x::m() }, 22);
        },
        directives_from_lists(
            &[
                "sd_D",
                "sd_C",
                "sd_ns::Outer::In",
                "sd_ns::sd_N",
                "sd_K",
                "sd_K_x",
            ],
            &[],
            None,
        ),
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "autocxx generated no setter: `sd_D` already has a member called `set_type`"
                    .to_string(),
                "fn arr (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
                "The C++ static data member sd_D::arr is an array".to_string(),
            ]),
            make_string_absence_finder(vec![
                "names a member of sd_Base".to_string(),
                "fn pub_s (_uhoh".to_string(),
                "Outer_In_pub_s".to_string(),
            ]),
        ])),
        None,
    );
}

/// A data member which is not public where it is declared gets accessors on
/// an importer whose public using-declaration makes it public there, read and
/// written on the importer: through a chain, a private base and on a POD class
/// too. One
/// brought in by a using-declaration which is not public gets none. A
/// bitfield, a member of a class template's instantiation and a member of a
/// base the importer holds twice get notes.
#[test]
fn test_using_declared_non_public_data_members_bind_accessors_on_the_importer() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <string>
        class nd_Base {
        public:
            nd_Base() : m(8), cm(9), str(\"hi\"), bf(5) {}
        protected:
            uint32_t m;
            const uint32_t cm;
            std::string str;
            uint32_t bf : 3;
        };
        class nd_D : public nd_Base {
        public:
            using nd_Base::m;
            using nd_Base::cm;
            using nd_Base::str;
            using nd_Base::bf;
        };
        class nd_C : public nd_D {
        public:
            using nd_D::m;
        };
        class nd_P : private nd_Base {
        public:
            using nd_Base::cm;
        protected:
            using nd_Base::m;
        };
        struct nd_QBase {
        protected:
            uint32_t q;
        };
        struct nd_Q : public nd_QBase {
            using nd_QBase::q;
        };
        struct nd_A {
            nd_A() : a(1) {}
        protected:
            uint32_t a;
        };
        struct nd_B : public nd_A {
            using nd_A::a;
        };
        struct nd_E : public nd_A {};
        struct nd_R : public nd_B, public nd_E {
            using nd_B::a;
        };
        template <class T> class nd_TB {
        protected:
            T tp = 1;
        };
        class nd_T : public nd_TB<uint32_t> {
        public:
            nd_T() {}
            using nd_TB<uint32_t>::tp;
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let mut d = ffi::nd_D::new().within_unique_ptr();
            assert_eq!(d.m(), 8);
            d.pin_mut().set_m(10);
            assert_eq!(d.m(), 10);
            assert_eq!(d.cm(), 9);
            assert_eq!(d.str().to_str(), Ok("hi"));
            let mut c = ffi::nd_C::new().within_unique_ptr();
            c.pin_mut().set_m(11);
            assert_eq!(c.m(), 11);
            assert_eq!(ffi::nd_P::new().within_unique_ptr().cm(), 9);
            let mut q = ffi::nd_Q::default();
            ::core::pin::Pin::new(&mut q).set_q(7);
            assert_eq!(q.q(), 7);
        },
        directives_from_lists(&["nd_D", "nd_C", "nd_P", "nd_T", "nd_R"], &["nd_Q"], None),
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "fn bf (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
                "makes a data member of nd_Base public here which is not public there".to_string(),
                "fn tp (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
                "fn a (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
                "this class holds more than one nd_A base subobject".to_string(),
            ]),
            make_string_absence_finder(vec![
                "fn set_cm".to_string(),
                "fn set_str".to_string(),
                "fn m (self : & output :: nd_P)".to_string(),
                "fn m (_uhoh".to_string(),
            ]),
        ])),
        None,
    );
}

/// A static data member a class of another namespace brings in is filed under
/// a key no item of the importer's namespace holds, and one the declaring
/// namespace holds does not matter there.
#[test]
fn test_using_declared_static_data_member_beside_items_of_its_key() {
    let hdr = indoc! {"
        #include <cstdint>
        struct sk_Base {
            static uint32_t s;
            static uint32_t t;
        };
        inline uint32_t sk_E_autocxx_using_t_autocxx_static() { return 8; }
        namespace sk_ns {
        struct sk_D : public sk_Base {
            using sk_Base::s;
        };
        struct sk_E : public sk_Base {
            using sk_Base::t;
        };
        inline uint32_t sk_D_autocxx_using_s_autocxx_static() { return 7; }
        }
    "};
    let cxx = indoc! {"
        uint32_t sk_Base::s = 3;
        uint32_t sk_Base::t = 4;
    "};
    run_test_ex(
        cxx,
        hdr,
        quote! {
            assert_eq!(unsafe { ffi::sk_ns::sk_D::s() }, 3);
            unsafe { ffi::sk_ns::sk_D::set_s(5) };
            assert_eq!(unsafe { ffi::sk_ns::sk_D::s() }, 5);
            assert_eq!(ffi::sk_ns::sk_D_autocxx_using_s_autocxx_static(), 7);
            assert_eq!(unsafe { ffi::sk_ns::sk_E::t() }, 4);
            assert_eq!(ffi::sk_E_autocxx_using_t_autocxx_static(), 8);
        },
        directives_from_lists(
            &[
                "sk_ns::sk_D",
                "sk_ns::sk_E",
                "sk_ns::sk_D_autocxx_using_s_autocxx_static",
                "sk_E_autocxx_using_t_autocxx_static",
            ],
            &[],
            None,
        ),
        None,
        None,
        None,
    );
}
