// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The static member functions a class-scope `using Base::f;` brings in.

use crate::code_checkers::{
    make_checks, make_string_absence_finder, make_string_finder, CppMatcher,
};
use autocxx_integration_tests::{directives_from_lists, run_test_ex};
use indoc::indoc;
use quote::quote;

/// A single static member is called by name on the importer and a member of
/// a set through a pointer typed with its declaration, the address taken on
/// the importer. A protected one the declaration makes public is reached
/// there, and members returning the base or the importer by value or in a
/// `std::unique_ptr` return them as declared.
#[test]
fn test_using_declared_static_member_functions_bind_on_the_importer() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <memory>
        class us_D;
        class us_B {
        public:
            static uint32_t one(uint32_t a) { return a + 1u; }
            static uint32_t two(uint32_t a) { return a + 2u; }
            static uint32_t two(uint32_t a, uint32_t b) { return a + b + 20u; }
            uint32_t mix(uint32_t a) const { return a + 3u; }
            static uint32_t mix(uint32_t a, uint32_t b) { return a + b + 30u; }
            static us_B make_base() { return us_B(); }
            static std::unique_ptr<us_B> make_base_ptr() { return std::unique_ptr<us_B>(new us_B()); }
            static us_D make_derived();
            static std::unique_ptr<us_D> make_derived_ptr();
            uint32_t get_tag() const { return tag; }
        protected:
            static uint32_t prot(uint32_t a) { return a + 4u; }
        private:
            uint32_t tag = 7u;
        };
        class us_D : public us_B {
        public:
            using us_B::one;
            using us_B::two;
            using us_B::mix;
            using us_B::make_base;
            using us_B::make_base_ptr;
            using us_B::make_derived;
            using us_B::make_derived_ptr;
            using us_B::prot;
            uint32_t dtag() const { return 9u; }
        };
        inline us_D us_B::make_derived() { return us_D(); }
        inline std::unique_ptr<us_D> us_B::make_derived_ptr() { return std::unique_ptr<us_D>(new us_D()); }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::us_D::one(1), 2);
            assert_eq!(ffi::us_D::two(1), 3);
            assert_eq!(ffi::us_D::two1(1, 2), 23);
            let d = ffi::us_D::new().within_unique_ptr();
            assert_eq!(d.mix(1), 4);
            assert_eq!(ffi::us_D::mix1(1, 2), 33);
            assert_eq!(ffi::us_D::prot(1), 5);
            let b: cxx::UniquePtr<ffi::us_B> = ffi::us_D::make_base().within_unique_ptr();
            assert!(!b.is_null());
            let bp: cxx::UniquePtr<ffi::us_B> = ffi::us_D::make_base_ptr();
            assert!(!bp.is_null());
            let dv = ffi::us_D::make_derived().within_unique_ptr();
            assert_eq!(dv.dtag(), 9);
            assert_eq!(dv.get_tag(), 7);
            assert_eq!(ffi::us_D::make_derived_ptr().dtag(), 9);
        },
        directives_from_lists(&["us_D"], &[], None),
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "C++: overload `two(uint32_t, uint32_t)`, inherited from `us_B`.".to_string(),
                "C++: overload `mix(uint32_t, uint32_t)`, inherited from `us_B`.".to_string(),
            ]),
            make_string_absence_finder(vec!["BindingGenerationFailure".to_string()]),
            Box::new(CppMatcher::new(
                &[
                    "us_D::one(",
                    "us_D::prot(",
                    "::uint32_t (*const autocxx_callee)(::uint32_t, ::uint32_t) = &::us_D::two;",
                    "::uint32_t (*const autocxx_callee)(::uint32_t, ::uint32_t) = &::us_D::mix;",
                ],
                &["us_B::one", "us_B::two", "us_B::prot", "us_B::mix"],
            )),
        ])),
        None,
    );
}

/// A form leaving out defaulted arguments calls the member by name on the
/// importer where lookup there finds the base's members of the name alone,
/// and only where no other member takes that call. Beside the importer's
/// own members of the name the forms are withheld.
#[test]
fn test_using_declared_static_member_functions_with_default_arguments() {
    let hdr = indoc! {"
        #include <cstdint>
        class us_AB {
        public:
            static uint32_t one(uint32_t a, uint32_t b = 5u) { return a * 10u + b; }
            static uint32_t at(uint32_t a, uint32_t b = 5u) { return a * 10u + b; }
            static uint32_t at(uint32_t a, uint32_t b, uint32_t c) { return a + b + c; }
            static uint32_t amb(uint32_t a, uint32_t b = 5u) { return a + b; }
            static uint32_t amb(uint32_t a) { return a + 100u; }
        protected:
            static uint32_t prot(uint32_t a, uint32_t b = 6u) { return a * 10u + b; }
        };
        class us_AD : public us_AB {
        public:
            using us_AB::one;
            using us_AB::at;
            using us_AB::amb;
            using us_AB::prot;
        };
        class us_AO : public us_AB {
        public:
            using us_AB::one;
            static uint32_t one(uint32_t a, uint32_t b, uint32_t c) { return a + b + c + 1000u; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::us_AD::one(1, 2), 12);
            assert_eq!(ffi::us_AD::one_omit1(1), 15);
            assert_eq!(ffi::us_AD::at(1, 2), 12);
            assert_eq!(ffi::us_AD::at_omit1(1), 15);
            assert_eq!(ffi::us_AD::at1(1, 2, 3), 6);
            assert_eq!(ffi::us_AD::amb(1, 2), 3);
            assert_eq!(ffi::us_AD::amb1(1), 101);
            assert_eq!(ffi::us_AD::prot(1, 2), 12);
            assert_eq!(ffi::us_AD::prot_omit1(1), 16);
            assert_eq!(ffi::us_AO::one(1, 2, 3), 1006);
            assert_eq!(ffi::us_AO::one1(1, 2), 12);
        },
        directives_from_lists(&["us_AD", "us_AO"], &[], None),
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "fn amb_omit1 (_uhoh".to_string(),
                "fn one1_omit1 (_uhoh".to_string(),
                "a call leaving out the last argument of one1 may not select one1".to_string(),
            ]),
            Box::new(CppMatcher::new(
                &["us_AD::one(", "us_AD::at(", "us_AD::prot("],
                &["us_AB::"],
            )),
        ])),
        None,
    );
}

/// Beside the importer's own members of the name an imported static member
/// is bound, numbered after them, where none of them may hide it. One an own
/// member may hide is left out with a note, whether the own member is static
/// or not. The own members are called through pointers of their types, as
/// compilers differ on which of the imported ones they hide.
#[test]
fn test_using_declared_static_member_functions_beside_own_members() {
    let hdr = indoc! {"
        #include <cstdint>
        class us_HB {
        public:
            static uint32_t sum(uint32_t a) { return a + 1u; }
            static uint32_t solo(uint32_t a) { return a + 2u; }
            static uint32_t pick(uint32_t a) { return a + 3u; }
            static uint32_t pick(uint32_t a, uint32_t b) { return a + b + 30u; }
        };
        class us_HD : public us_HB {
        public:
            using us_HB::sum;
            static uint32_t sum(uint32_t a, uint32_t b) { return a + b + 100u; }
            using us_HB::solo;
            static uint32_t solo(uint32_t a) { return a + 200u; }
            using us_HB::pick;
            uint32_t pick(uint32_t a) const { return a + 300u; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::us_HD::sum(1, 2), 103);
            assert_eq!(ffi::us_HD::sum1(1), 2);
            assert_eq!(ffi::us_HD::solo(1), 201);
            let d = ffi::us_HD::new().within_unique_ptr();
            assert_eq!(d.pick(1), 301);
            assert_eq!(ffi::us_HD::pick1(1, 2), 33);
        },
        directives_from_lists(&["us_HD"], &[], None),
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "fn solo1 (_uhoh".to_string(),
                "brings in a static member function us_HB declares of this name, which autocxx does not bind on this class: this class declares a member of the name which may hide it"
                    .to_string(),
                "`pick(uint32_t)`: this class declares a member of the name which may hide it"
                    .to_string(),
            ]),
            Box::new(CppMatcher::new(
                &[
                    "::uint32_t (*const autocxx_callee)(::uint32_t) = &::us_HD::sum;",
                    "::uint32_t (*const autocxx_callee)(::uint32_t, ::uint32_t) = &::us_HD::pick;",
                    "::uint32_t (*const autocxx_callee)(::uint32_t, ::uint32_t) = &::us_HD::sum;",
                    "::uint32_t (::us_HD::*const autocxx_callee)(::uint32_t) const = &::us_HD::pick;",
                ],
                &["us_HB::"],
            )),
        ])),
        None,
    );
}

/// A chain of using-declarations, classes in a namespace, a nested importer
/// and a private base: the member is called on the importer, which a static
/// member needs no conversion to its base for.
#[test]
fn test_using_declared_static_member_functions_through_chains_namespaces_and_private_bases() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace us_n {
        class A {
        public:
            static uint32_t ch(uint32_t a) { return a + 1u; }
        protected:
            static uint32_t pr(uint32_t a) { return a + 2u; }
            static uint32_t pr(uint32_t a, uint32_t b) { return a + b + 20u; }
        };
        class B : public A {
        public:
            using A::ch;
            using A::pr;
        };
        class C : public B {
        public:
            using B::ch;
            using B::pr;
        };
        class P : private A {
        public:
            using A::ch;
            using A::pr;
        };
        struct Outer {
            struct In : public A {
                using A::ch;
            };
        };
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::us_n::C::ch(1), 2);
            assert_eq!(ffi::us_n::C::pr(1), 3);
            assert_eq!(ffi::us_n::C::pr1(1, 2), 23);
            assert_eq!(ffi::us_n::P::ch(1), 2);
            assert_eq!(ffi::us_n::P::pr(1), 3);
            assert_eq!(ffi::us_n::P::pr1(1, 2), 23);
            assert_eq!(ffi::us_n::Outer_In::ch(1), 2);
        },
        directives_from_lists(&["us_n::C", "us_n::P", "us_n::Outer::In"], &[], None),
        None,
        Some(make_checks(vec![
            make_string_absence_finder(vec!["BindingGenerationFailure".to_string()]),
            Box::new(CppMatcher::new(
                &[
                    "us_n::C::ch(",
                    "us_n::P::ch(",
                    "us_n::Outer::In::ch(",
                    "= &::us_n::C::pr;",
                    "= &::us_n::P::pr;",
                ],
                &["A::ch", "A::pr", "B::ch", "B::pr", "Outer_In::"],
            )),
        ])),
        None,
    );
}

/// A using-declaration in a protected or private section brings in nothing
/// code outside the class may call.
#[test]
fn test_using_declared_static_member_functions_in_non_public_sections_bring_in_nothing() {
    let hdr = indoc! {"
        #include <cstdint>
        class us_SB {
        public:
            static uint32_t f(uint32_t a) { return a + 1u; }
            static uint32_t g(uint32_t a) { return a + 2u; }
        };
        class us_SD : public us_SB {
        public:
            static uint32_t own() { return 3u; }
        protected:
            using us_SB::f;
        private:
            using us_SB::g;
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::us_SD::own(), 3);
        },
        directives_from_lists(&["us_SD"], &[], None),
        None,
        Some(make_checks(vec![
            make_string_absence_finder(vec!["pub fn f (".to_string(), "pub fn g (".to_string()]),
            Box::new(CppMatcher::new(&[], &["us_SD::f(", "us_SD::g("])),
        ])),
        None,
    );
}

/// A static member function template is never bound. Brought in alone it
/// leaves the note a name with nothing to bind leaves. Beside a member which
/// is no template, that member is bound through a pointer typed with its
/// declaration, which C++ selects it by over the template, and the note
/// lists the template; a non-static member beside a template is listed the
/// same way.
#[test]
fn test_using_declared_static_member_function_templates_are_listed() {
    let hdr = indoc! {"
        #include <cstdint>
        class us_TB {
        public:
            template <typename T> static T tp(T t) { return t; }
            template <typename T> static T tm(T t) { return t; }
            static uint32_t tm(uint32_t a, uint32_t b) { return a + b; }
            template <typename T> T im(T t) const { return t; }
            uint32_t im(uint32_t a, uint32_t b) const { return a * b; }
        };
        class us_TD : public us_TB {
        public:
            using us_TB::tp;
            using us_TB::tm;
            using us_TB::im;
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::us_TD::tm(1, 2), 3);
            let d = ffi::us_TD::new().within_unique_ptr();
            assert_eq!(d.im(2, 3), 6);
        },
        directives_from_lists(&["us_TD"], &[], None),
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "fn tp (_uhoh".to_string(),
                "names a member of us_TB which is no member function autocxx binds on this class"
                    .to_string(),
                "fn tm1 (_uhoh".to_string(),
                "fn im1 (_uhoh".to_string(),
                "a member function template `tm` with 1 template parameters of its own".to_string(),
                "a member function template `im` with 1 template parameters of its own".to_string(),
            ]),
            Box::new(CppMatcher::new(
                &["::uint32_t (*const autocxx_callee)(::uint32_t, ::uint32_t) = &::us_TD::tm;"],
                &[],
            )),
        ])),
        None,
    );
}

/// A using-declaration naming a static member of a class template's
/// instantiation no `instantiable!` directive names leaves a note saying so.
#[test]
fn test_using_declared_static_member_function_of_a_class_template_base_says_why() {
    let hdr = indoc! {"
        #include <cstdint>
        template <typename T> struct us_CT {
            static T make(T t) { return t; }
        };
        struct us_CD : us_CT<uint32_t> {
            using us_CT<uint32_t>::make;
            static uint32_t own() { return 4u; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::us_CD::own(), 4);
        },
        directives_from_lists(&["us_CD"], &[], None),
        None,
        Some(make_string_finder(vec![
            "fn make (_uhoh".to_string(),
            "This class's `using us_CT<uint32_t>::make;` names a member of us_CT<uint32_t>, \
             a class template instantiation, and autocxx binds nothing for it on this class: \
             autocxx binds the members of an instantiation on a class deriving from it only \
             where an `instantiable!` directive names the instantiation"
                .to_string(),
        ])),
        None,
    );
}

/// A `throws!` naming the static member on the base reaches the import, as
/// it does for a member function.
#[test]
fn test_using_declared_static_member_function_honours_a_throws_designation_on_the_base() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <stdexcept>
        class us_XB {
        public:
            static uint32_t boom(uint32_t x) {
                if (x == 0u) {
                    throw std::runtime_error(\"static using-declared error\");
                }
                return x;
            }
        };
        class us_XD : private us_XB {
        public:
            using us_XB::boom;
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert!(ffi::us_XD::boom(0).is_err());
            assert_eq!(ffi::us_XD::boom(3).expect("boom(3) returns"), 3);
        },
        quote! {
            generate!("us_XD")
            throws!("us_XB::boom")
        },
        None,
        None,
        None,
    );
}
