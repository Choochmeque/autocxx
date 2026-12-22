// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! What a class-scope `using Base::x;` brings in other than member
//! functions, data members and constructors.

use crate::code_checkers::{make_checks, make_string_absence_finder, make_string_finder};
use autocxx_integration_tests::{directives_from_lists, run_test_ex};
use indoc::indoc;
use quote::quote;

/// Each kind of member type is re-exported on the importer, which alone is
/// requested: the base's member types stay generated through it.
#[test]
fn test_using_declared_member_types_are_reexported_on_the_importer() {
    let hdr = indoc! {"
        #include <cstdint>
        struct mt_Base {
            typedef uint32_t value_type;
            using alias_type = int32_t;
            struct Nested {
                uint32_t n = 4;
                uint32_t get() const { return n + 10; }
            };
            enum Plain { P1, P2 };
            enum class Scoped : uint32_t { S1, S2 };
        };
        struct mt_D : public mt_Base {
            using mt_Base::value_type;
            using mt_Base::alias_type;
            using mt_Base::Nested;
            using mt_Base::Plain;
            using mt_Base::Scoped;
            uint32_t twice(uint32_t v) const { return v * 2; }
            int32_t negate(int32_t v) const { return -v; }
            uint32_t nested(const Nested& n) const { return n.get(); }
            Plain plain() const { return P2; }
            Scoped scoped() const { return Scoped::S2; }
        };
        struct mt_Q_value_type { uint32_t q; };
        struct mt_Q : public mt_Base {
            using mt_Base::value_type;
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let d = ffi::mt_D::new().within_unique_ptr();
            let v: ffi::mt_D_value_type = 21u32;
            assert_eq!(d.twice(v), 42);
            let a: ffi::mt_D_alias_type = 5i32;
            assert_eq!(d.negate(a), -5);
            let n = ffi::mt_D_Nested::new().within_unique_ptr();
            assert_eq!(n.get(), 14);
            assert_eq!(d.nested(&n), 14);
            assert!(d.plain() == ffi::mt_D_Plain::P2);
            assert!(d.scoped() == ffi::mt_D_Scoped::S2);
            let q: ffi::mt_Q_value_type1 = 3u32;
            assert_eq!(q, 3);
        },
        directives_from_lists(&["mt_D", "mt_Q", "mt_Q_value_type"], &[], None),
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "which a `using` brings in as `mt_D::value_type`".to_string(),
                "which a `using` brings in as `mt_D::Nested`".to_string(),
                "which a `using` brings in as `mt_Q::value_type`".to_string(),
            ]),
            make_string_absence_finder(vec![
                "fn value_type (_uhoh".to_string(),
                "fn Nested (_uhoh".to_string(),
                "fn Plain (_uhoh".to_string(),
            ]),
        ])),
        None,
    );
}

/// Classes in namespaces, a nested importer and a chain of using-declarations
/// through a class between.
#[test]
fn test_using_declared_member_types_in_namespaces_nested_classes_and_chains() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace mt_a {
            struct Base {
                typedef uint32_t value_type;
                struct Nested { uint32_t get() const { return 7; } };
            };
        }
        namespace mt_b {
            struct Outer {
                struct In : public mt_a::Base {
                    using mt_a::Base::value_type;
                    using mt_a::Base::Nested;
                    uint32_t three() const { return 3; }
                };
            };
            struct Mid : public mt_a::Base {
                using mt_a::Base::value_type;
            };
            struct Last : public Mid {
                using Mid::value_type;
                uint32_t four() const { return 4; }
            };
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let i = ffi::mt_b::Outer_In::new().within_unique_ptr();
            let v: ffi::mt_b::Outer_In_value_type = i.three();
            assert_eq!(v, 3);
            let n = ffi::mt_b::Outer_In_Nested::new().within_unique_ptr();
            assert_eq!(n.get(), 7);
            let l = ffi::mt_b::Last::new().within_unique_ptr();
            let w: ffi::mt_b::Last_value_type = l.four();
            let x: ffi::mt_a::Base_value_type = w;
            assert_eq!(x, 4);
        },
        directives_from_lists(&["mt_b::Outer::In", "mt_b::Last"], &[], None),
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "which a `using` brings in as `mt_b::Outer::In::value_type`".to_string(),
            "which a `using` brings in as `mt_b::Last::value_type`".to_string(),
        ])])),
        None,
    );
}

/// A class in a namespace named after a Rust keyword, an importer generated
/// only because a namespace-scope `using` makes it visible and one generated
/// only because another class re-exports it as a member type.
#[test]
fn test_using_declared_member_types_in_keyword_namespaces_and_reached_importers() {
    let hdr = indoc! {"
        #include <cstdint>
        struct mt_A { typedef uint32_t value_type; };
        struct mt_Holder {
            struct Nested : public mt_A {
                using mt_A::value_type;
                uint32_t five() const { return 5; }
            };
        };
        struct mt_C : public mt_Holder {
            using mt_Holder::Nested;
        };
        namespace type {
            struct Base { typedef int32_t value_type; };
            struct D : public Base {
                using Base::value_type;
                int32_t six() const { return 6; }
            };
        }
        namespace mt_inner {
            struct E : public mt_A {
                using mt_A::value_type;
                uint32_t seven() const { return 7; }
            };
        }
        namespace mt_outer { using mt_inner::E; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let n = ffi::mt_C_Nested::new().within_unique_ptr();
            let v: ffi::mt_Holder_Nested_value_type = n.five();
            let w: ffi::mt_A_value_type = v;
            assert_eq!(w, 5);
            let d = ffi::type_::D::new().within_unique_ptr();
            let x: ffi::type_::D_value_type = d.six();
            assert_eq!(x, 6);
            let e = ffi::mt_outer::E::new().within_unique_ptr();
            let y: ffi::mt_inner::E_value_type = e.seven();
            assert_eq!(y, 7);
        },
        directives_from_lists(&["mt_C", "type_::D", "mt_outer::E"], &[], None),
        None,
        None,
        None,
    );
}

/// A public using-declaration of a member type the base keeps protected is
/// noted, as is one declared in a protected class. One the named base only
/// inherits is noted too: autocxx does not repeat C++'s lookup through bases.
/// One written in a protected section re-exports nothing, as the class's own
/// protected member types are not generated.
#[test]
fn test_using_declared_member_types_left_out_say_why() {
    let hdr = indoc! {"
        #include <cstdint>
        class mt_PBase {
        protected:
            typedef uint32_t hidden_type;
        public:
            typedef uint32_t open_type;
        };
        class mt_Host {
        protected:
            struct Inner { typedef uint32_t inner_type; };
        public:
            struct Out : public Inner {
                using Inner::inner_type;
            };
        };
        struct mt_IBase { typedef uint32_t value_type; };
        struct mt_IMid : public mt_IBase {};
        struct mt_I : public mt_IMid {
            using mt_IMid::value_type;
        };
        class mt_P : public mt_PBase {
        public:
            using mt_PBase::hidden_type;
            uint32_t one() const { return 1; }
        protected:
            using mt_PBase::open_type;
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::mt_P::new().within_unique_ptr().one(), 1);
        },
        directives_from_lists(&["mt_P", "mt_Host::Out", "mt_I"], &[], None),
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "fn hidden_type (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
                "names a member type of mt_PBase which is protected or private there".to_string(),
                "fn inner_type (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
                "names a member type of mt_Host::Inner which is protected or private there"
                    .to_string(),
                "fn value_type (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
                "names a member of mt_IMid which is no member function autocxx binds".to_string(),
            ]),
            make_string_absence_finder(vec![
                "mt_P_hidden_type".to_string(),
                "mt_P_open_type".to_string(),
                "mt_Host_Out_inner_type".to_string(),
                "mt_I_value_type".to_string(),
                "fn open_type (_uhoh".to_string(),
            ]),
        ])),
        None,
    );
}
