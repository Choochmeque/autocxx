// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Virtual functions, abstract classes and what a Rust subclass can override.

use crate::code_checkers::{
    make_checks, make_checks_without_building, make_string_absence_finder, make_string_finder,
};
use autocxx_integration_tests::{run_test_ex, run_test_expect_fail_with_errors_ex};
use indoc::indoc;
use quote::quote;

/// A class inheriting a pure virtual function from a class template
/// instantiation, and overriding nothing, is abstract: nothing creates one,
/// and its note says why. One which overrides the function, directly or in a
/// class between, is created as usual.
#[test]
fn test_pure_virtual_inherited_from_instantiation_is_abstract() {
    let hdr = indoc! {"
        #include <cstdint>
        template <class T> struct PvBase {
            virtual ~PvBase() {}
            virtual void take(T) = 0;
        };
        struct PvLeft : PvBase<int32_t> {
            PvLeft() {}
            int32_t own() const { return 1; }
        };
        struct PvDone : PvBase<int32_t> {
            PvDone() {}
            void take(int32_t) override {}
            int32_t own() const { return 2; }
        };
        struct PvLater : PvLeft {
            PvLater() {}
            void take(int32_t) override {}
            int32_t later() const { return 3; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::PvDone::new().within_unique_ptr().own(), 2);
            assert_eq!(ffi::PvLater::new().within_unique_ptr().later(), 3);
        },
        quote! {
            generate!("PvLeft")
            generate!("PvDone")
            generate!("PvLater")
        },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "It inherits the pure virtual function `take` from `PvBase<int>`".to_string(),
        ])])),
        None,
    );
}

/// A class with virtual functions and no virtual destructor is noted where
/// Rust may come to own an object of a derived class through it: a derived
/// class has an upcast to it, or a function hands one out in a `UniquePtr`.
/// One with a virtual destructor is not.
///
/// Not built: clang and g++ both warn on the `delete` cxx's `UniquePtr` glue
/// instantiates for such a class, which is what the note explains.
#[test]
fn test_polymorphic_class_without_virtual_destructor_is_noted() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <memory>
        struct NvBase {
            virtual int32_t f() const { return 1; }
        };
        struct NvDerived : NvBase {
            int32_t f() const override { return 2; }
        };
        struct NvOwned {
            virtual int32_t g() const { return 3; }
        };
        inline std::unique_ptr<NvOwned> nv_make() { return std::make_unique<NvOwned>(); }
        struct NvSafe {
            virtual ~NvSafe() {}
            virtual int32_t h() const { return 4; }
        };
        struct NvSafeDerived : NvSafe {};
    "};
    run_test_ex(
        "",
        hdr,
        quote! {},
        quote! {
            generate!("NvBase")
            generate!("NvDerived")
            generate!("nv_make")
            generate!("NvSafe")
            generate!("NvSafeDerived")
        },
        None,
        Some(make_checks_without_building(vec![
            make_string_finder(vec![
                "dropping a `UniquePtr<NvBase>` which holds an object".to_string(),
                "dropping a `UniquePtr<NvOwned>` which holds an object".to_string(),
            ]),
            make_string_absence_finder(vec![
                "`UniquePtr<NvSafe>` which holds".to_string(),
                "`UniquePtr<NvDerived>` which holds".to_string(),
            ]),
        ])),
        None,
    );
}

/// A subclass of a class which declares one overload of an inherited pure
/// virtual, hiding the other from C++ name lookup, is refused for the hiding.
#[test]
fn test_subclass_refused_for_pure_virtual_hidden_by_overload() {
    let hdr = indoc! {"
        #include <cstdint>
        struct HdBase {
            virtual ~HdBase() {}
            virtual void f(int32_t) = 0;
            virtual void f(double) = 0;
        };
        struct HdMid : HdBase {
            void f(int32_t) override {}
        };
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! {
            generate!("HdBase")
            generate!("HdMid")
            subclass!("HdMid", HdSub)
        },
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            #[derive(Default)]
            pub struct HdSub;
            impl ffi::HdMid_methods for HdSub {}
        }),
        &[
            "SubclassCannotOverridePureVirtual",
            "It is declared by HdBase, a base of the superclass, and C++ name lookup in the superclass does not find it: the member of that name HdMid declares hides it.",
        ],
    );
}

/// A class reaching a base through two paths which meet at a virtual base
/// holds one subobject of it, as abstractness already counted, so the base's
/// members are bound on the class.
#[test]
fn test_member_of_shared_virtual_base_is_bound_on_diamond() {
    let hdr = indoc! {"
        #include <cstdint>
        struct DmTop {
            virtual ~DmTop() {}
            virtual int32_t v() const { return 7; }
            int32_t x = 1;
        };
        struct DmLeft : virtual DmTop { int32_t l = 2; };
        struct DmRight : virtual DmTop { int32_t r = 3; };
        struct DmBottom : DmLeft, DmRight { int32_t d = 4; };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::DmBottom::new().within_unique_ptr().v(), 7);
        },
        quote! {
            generate!("DmTop")
            generate!("DmLeft")
            generate!("DmRight")
            generate!("DmBottom")
        },
        None,
        None,
        None,
    );
}
