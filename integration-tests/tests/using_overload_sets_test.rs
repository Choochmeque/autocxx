// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The members of an overload set `using Base::foo;` brings into a class.

use crate::code_checkers::{
    make_checks, make_string_absence_finder, make_string_finder, CppMatcher,
};
use autocxx_integration_tests::{directives_from_lists, run_test_ex};
use indoc::indoc;
use quote::quote;

/// Each member of the set is bound on the importer, the protected ones the
/// declaration makes public too. The address is taken on the importer, where
/// those may be named, and the member selected by its type in the base.
#[test]
fn test_using_declared_overload_set_binds_each_member_protected_ones_too() {
    let hdr = indoc! {"
        #include <cstdint>
        class uo_B {
        public:
            uint32_t get(uint32_t a) const { return a + 100; }
            void set(uint32_t a) { v = a + 1000; }
            uint32_t read() const { return v; }
        protected:
            uint32_t get(uint32_t a, uint32_t b) const { return a + b + 200; }
            void set(uint32_t a, uint32_t b) { v = a + b + 2000; }
        private:
            uint32_t v = 0;
        };
        class uo_D : public uo_B {
        public:
            using uo_B::get;
            using uo_B::set;
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let mut d = ffi::uo_D::new().within_unique_ptr();
            assert_eq!(d.get(1), 101);
            assert_eq!(d.get1(1, 2), 203);
            d.pin_mut().set(5);
            assert_eq!(d.read(), 1005);
            d.pin_mut().set1(5, 6);
            assert_eq!(d.read(), 2011);
        },
        directives_from_lists(&["uo_D"], &[], None),
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "C++: overload `get(uint32_t, uint32_t) const`, inherited from `uo_B`.".to_string(),
            ]),
            make_string_absence_finder(vec!["BindingGenerationFailure".to_string()]),
            Box::new(CppMatcher::new(
                &[
                    "auto const autocxx_callee = ::autocxx_exact_member<::uint32_t (::uo_B::*const )(::uint32_t, ::uint32_t) const, ::uo_D>::of(&::uo_D::get);",
                    "auto const autocxx_callee = ::autocxx_exact_member<void (::uo_B::*const )(::uint32_t), ::uo_D>::of(&::uo_D::set);",
                    "((autocxx_gen_this).*autocxx_callee)(",
                ],
                &["static_cast<const ::uo_B&>(autocxx_gen_this).*"],
            )),
        ])),
        None,
    );
}

/// A virtual member of the set still dispatches virtually: the pointer to
/// member reaches the override of the object's dynamic type.
#[test]
fn test_using_declared_overload_set_dispatches_virtually() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <memory>
        class uo_VB {
        public:
            virtual ~uo_VB() {}
            virtual uint32_t which(uint32_t) const { return 1; }
            virtual uint32_t which(uint32_t, uint32_t) const { return 2; }
        };
        class uo_VD : public uo_VB {
        public:
            using uo_VB::which;
        };
        class uo_VM : public uo_VD {
        public:
            uint32_t which(uint32_t) const override { return 3; }
            uint32_t which(uint32_t, uint32_t) const override { return 4; }
        };
        inline std::unique_ptr<uo_VD> uo_make_most() {
            return std::unique_ptr<uo_VD>(new uo_VM());
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let plain = ffi::uo_VD::new().within_unique_ptr();
            assert_eq!(plain.which(1), 1);
            assert_eq!(plain.which1(1, 2), 2);
            let most = ffi::uo_make_most();
            assert_eq!(most.which(1), 3);
            assert_eq!(most.which1(1, 2), 4);
        },
        directives_from_lists(&["uo_VD", "uo_make_most"], &[], None),
        None,
        None,
        None,
    );
}

/// Over a virtual base, whose members' pointers convert to no pointer to a
/// member of the importer, the set binds and dispatches virtually as well.
#[test]
fn test_using_declared_overload_set_over_a_virtual_base() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <memory>
        class uo_WB {
        public:
            virtual ~uo_WB() {}
            uint32_t f(uint32_t a) const { return a + 1u; }
        protected:
            virtual uint32_t f(uint32_t a, uint32_t b) const { return a + b; }
        };
        class uo_WD : public virtual uo_WB {
        public:
            using uo_WB::f;
        };
        class uo_WM : public uo_WD {
        protected:
            uint32_t f(uint32_t a, uint32_t b) const override { return a * b; }
        };
        inline std::unique_ptr<uo_WD> uo_make_wm() {
            return std::unique_ptr<uo_WD>(new uo_WM());
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let plain = ffi::uo_WD::new().within_unique_ptr();
            assert_eq!(plain.f(1), 2);
            assert_eq!(plain.f1(2, 3), 5);
            let most = ffi::uo_make_wm();
            assert_eq!(most.f1(2, 3), 6);
        },
        directives_from_lists(&["uo_WD", "uo_make_wm"], &[], None),
        None,
        Some(Box::new(CppMatcher::new(
            &["::autocxx_exact_member<::uint32_t (::uo_WB::*const )(::uint32_t, ::uint32_t) const, ::uo_WD>::of(&::uo_WD::f);"],
            &[],
        ))),
        None,
    );
}

/// A chain of using-declarations in namespaced classes: the set of the class
/// the chain ends at is bound on the first, its address taken there.
#[test]
fn test_using_declared_overload_set_through_a_chain_in_a_namespace() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace uo_n {
        class A {
        public:
            uint32_t f(uint32_t a) const { return a + 1; }
            uint32_t f(uint32_t a, uint32_t b) const { return a + b; }
        };
        class B : public A {
        public:
            using A::f;
        };
        class C : public B {
        public:
            using B::f;
        };
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let c = ffi::uo_n::C::new().within_unique_ptr();
            assert_eq!(c.f(1), 2);
            assert_eq!(c.f1(1, 2), 3);
        },
        directives_from_lists(&["uo_n::C"], &[], None),
        None,
        Some(Box::new(CppMatcher::new(
            &["::autocxx_exact_member<::uint32_t (::uo_n::A::*const )(::uint32_t) const, ::uo_n::C>::of(&::uo_n::C::f);"],
            &[],
        ))),
        None,
    );
}

/// The forms leaving out a defaulted argument call the member by name on the
/// importer, whose lookup finds the base's set: a protected member is named
/// there as the full call's address is.
#[test]
fn test_using_declared_overload_set_omits_defaulted_arguments_on_the_importer() {
    let hdr = indoc! {"
        #include <cstdint>
        class uo_DB {
        protected:
            uint32_t at(uint32_t a, uint32_t b = 5) const { return a * 10 + b; }
            uint32_t at(uint32_t a, uint32_t b, uint32_t c) const { return a + b + c; }
        };
        class uo_DD : public uo_DB {
        public:
            using uo_DB::at;
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let d = ffi::uo_DD::new().within_unique_ptr();
            assert_eq!(d.at(1, 2), 12);
            assert_eq!(d.at_omit1(1), 15);
            assert_eq!(d.at1(1, 2, 3), 6);
        },
        directives_from_lists(&["uo_DD"], &[], None),
        None,
        Some(Box::new(CppMatcher::new(
            &["static_cast<const ::uo_DD&>("],
            &[],
        ))),
        None,
    );
}

/// Beside the importer's own members of the name, the address is taken on
/// the base: a public member an own one cannot hide is bound, one it may hide
/// and a protected one are listed in the note.
#[test]
fn test_using_declared_overload_set_beside_own_members() {
    let hdr = indoc! {"
        #include <cstdint>
        class uo_OB {
        public:
            uint32_t pick(uint32_t a) const { return a + 1; }
            uint32_t pick(uint32_t a, uint32_t b) const { return a + b + 2; }
        protected:
            uint32_t pick(uint32_t a, uint32_t b, uint32_t c) const { return a + b + c + 3; }
        };
        class uo_OD : public uo_OB {
        public:
            using uo_OB::pick;
            uint32_t pick(uint32_t a, uint32_t b) const { return a * b; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let d = ffi::uo_OD::new().within_unique_ptr();
            assert_eq!(d.pick(3, 4), 12);
            assert_eq!(d.pick1(1), 2);
        },
        directives_from_lists(&["uo_OD"], &[], None),
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "brings in the several member functions uo_OB declares of this name".to_string(),
                "`pick(uint32_t, uint32_t) const`: this class declares a member of the name which may hide it"
                    .to_string(),
                "`pick(uint32_t, uint32_t, uint32_t) const`: beside this class's own members of the name autocxx takes its address on uo_OB, where code outside may not name a protected member"
                    .to_string(),
            ]),
            Box::new(CppMatcher::new(
                &["(::uo_OB::*const autocxx_callee)(::uint32_t) const = &::uo_OB::pick;"],
                &[],
            )),
        ])),
        None,
    );
}

/// The same where the members take one parameter each: the importer's own hides
/// the base's of the same parameter type alone, and a call reaches the own one.
#[test]
fn test_using_declared_overload_set_hidden_by_parameter_type() {
    let hdr = indoc! {"
        #include <cstdint>
        struct uo_HB {
            int32_t f(int32_t) const { return 1; }
            int32_t f(double) const { return 3; }
        };
        struct uo_HD : uo_HB {
            uo_HD() {}
            using uo_HB::f;
            int32_t f(int32_t) const { return 2; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let d = ffi::uo_HD::new().within_unique_ptr();
            assert_eq!(d.f(0), 2);
            assert_eq!(d.f1(0.0), 3);
        },
        directives_from_lists(&["uo_HD"], &[], None),
        None,
        Some(make_string_finder(vec![
            "`f(int32_t) const`: this class declares a member of the name which may hide it"
                .to_string(),
        ])),
        None,
    );
}

/// What the set leaves out on a public base is listed with why, and the rest
/// is bound, a static member included.
#[test]
fn test_using_declared_overload_set_lists_what_it_leaves_out() {
    let hdr = indoc! {"
        #include <cstdint>
        class uo_MB {
        public:
            uint32_t foo(uint32_t a) const { return a + 1; }
            static uint32_t foo(uint32_t a, uint32_t b) { return a + b; }
            template <typename T> uint32_t foo(T, T, T) const { return 3; }
            uint32_t foo(float) && { return 5; }
        };
        class uo_MD : public uo_MB {
        public:
            using uo_MB::foo;
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let d = ffi::uo_MD::new().within_unique_ptr();
            assert_eq!(d.foo(1), 2);
            assert_eq!(ffi::uo_MD::foo1(1, 2), 3);
        },
        directives_from_lists(&["uo_MD"], &[], None),
        None,
        Some(make_string_finder(vec![
            "brings in the several member functions uo_MB declares of this name".to_string(),
            "it is `&&`-qualified".to_string(),
            "a member function template `foo` with 1 template parameters of its own".to_string(),
        ])),
        None,
    );
}

/// On a private base the call is by name, so a member is bound only where no
/// other declaration of the name accepts its number of arguments, whatever
/// that declaration's access; the rest are listed.
#[test]
fn test_using_declared_overload_set_on_a_private_base_binds_what_a_call_by_name_reaches() {
    let hdr = indoc! {"
        #include <cstdint>
        class uo_PB {
        public:
            uint32_t foo(uint32_t) const { return 1; }
            uint32_t foo(uint32_t, uint32_t = 0) const { return 2; }
        protected:
            uint32_t foo(uint32_t, uint32_t, uint32_t) const { return 3; }
        };
        class uo_PD : private uo_PB {
        public:
            using uo_PB::foo;
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let d = ffi::uo_PD::new().within_unique_ptr();
            assert_eq!(d.foo(7, 0), 2);
            assert_eq!(d.foo1(7, 8, 9), 3);
        },
        directives_from_lists(&["uo_PD"], &[], None),
        None,
        Some(make_string_finder(vec![
            "`foo(uint32_t) const`: uo_PB is no public base reached once, so autocxx would call it by name, which another member of the name accepting 1 argument may take"
                .to_string(),
            "C++: overload `foo(uint32_t, uint32_t, uint32_t) const`, inherited from `uo_PB`."
                .to_string(),
        ])),
        None,
    );
}

/// On a private base a member function template of the name could take any
/// call by name, and beside an own member the cast to the base is not one
/// code outside may write: each leaves the set in the note.
#[test]
fn test_using_declared_overload_set_on_a_private_base_beside_a_template_or_own_member() {
    let hdr = indoc! {"
        #include <cstdint>
        class uo_TB {
        public:
            uint32_t f(uint32_t a) const { return a; }
            uint32_t f(uint32_t a, uint32_t b) const { return a + b; }
            template <typename T> uint32_t f(T, T, T) const { return 3; }
            uint32_t g(uint32_t a) const { return a; }
            uint32_t g(uint32_t a, uint32_t b) const { return a + b; }
        };
        class uo_TD : private uo_TB {
        public:
            using uo_TB::f;
            using uo_TB::g;
            uint32_t g(uint32_t a, uint32_t b, uint32_t c) const { return a * b * c; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let d = ffi::uo_TD::new().within_unique_ptr();
            assert_eq!(d.g(2, 3, 4), 24);
        },
        directives_from_lists(&["uo_TD"], &[], None),
        None,
        Some(make_string_finder(vec![
            "`f(uint32_t) const`: uo_TB is no public base reached once, so autocxx would call it by name; a member function template of the name may take that call"
                .to_string(),
            "`g(uint32_t, uint32_t) const`: beside this class's own members of the name autocxx calls it on the receiver cast to uo_TB, which is no public base reached once"
                .to_string(),
        ])),
        None,
    );
}

/// A `block_functions!` directive naming the base's members keeps them off
/// the importer too, called by name over a private base as they would be.
#[test]
fn test_using_declared_overload_set_on_a_private_base_stays_blocked() {
    let hdr = indoc! {"
        #include <cstdint>
        class uo_KB {
        public:
            uint32_t foo(uint32_t a) const { return a; }
            uint32_t foo(uint32_t a, uint32_t b) const { return a + b; }
        };
        class uo_KD : private uo_KB {
        public:
            using uo_KB::foo;
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let _d = ffi::uo_KD::new().within_unique_ptr();
        },
        quote! {
            generate!("uo_KD")
            block_functions!("uo_KB::foo")
        },
        None,
        Some(Box::new(CppMatcher::new(&[], &[".foo("]))),
        None,
    );
}

/// A set of conversion functions is listed in the note rather than dropped
/// without one.
#[test]
fn test_using_declared_conversion_functions_are_listed() {
    let hdr = indoc! {"
        #include <cstdint>
        struct uo_CB {
            operator bool() { return true; }
            operator bool() const { return false; }
        };
        struct uo_CD : public uo_CB {
            using uo_CB::operator bool;
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let _d = ffi::uo_CD::new().within_unique_ptr();
        },
        directives_from_lists(&["uo_CD"], &[], None),
        None,
        Some(make_string_finder(vec![
            "brings in the several member functions uo_CB declares of this name".to_string(),
            "it is a conversion function, which autocxx imports through a using-declaration only as the one member of its name"
                .to_string(),
        ])),
        None,
    );
}

/// Sets of increment and decrement operators are listed: C++ calls a postfix
/// one beside another of its name only as code writes the operator, and a
/// prefix and a postfix one of one receiver share a spelling without the
/// postfix `int`.
#[test]
fn test_using_declared_increment_operators_are_listed() {
    let hdr = indoc! {"
        #include <cstdint>
        class uo_IB {
        public:
            int32_t get() const { return n; }
            int32_t operator++(int) { return n++; }
            int32_t operator++(int) const { return 100 + n; }
            int32_t operator--() { return --n; }
            int32_t operator--(int) { return n--; }
        private:
            int32_t n = 0;
        };
        class uo_ID : public uo_IB {
        public:
            using uo_IB::operator++;
            using uo_IB::operator--;
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let d = ffi::uo_ID::new().within_unique_ptr();
            assert_eq!(d.get(), 0);
        },
        directives_from_lists(&["uo_ID"], &[], None),
        None,
        Some(make_string_finder(vec![
            "`operator++()`: autocxx does not bind it on uo_IB".to_string(),
            "2 members whose type autocxx can only write as `::int32_t ()`".to_string(),
        ])),
        None,
    );
}
