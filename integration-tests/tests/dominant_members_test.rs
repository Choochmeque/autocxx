// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Bases which share a virtual base may each inherit a member of it, and one
//! of them may declare that member again. C++ name lookup in a class deriving
//! from both finds the nearer declaration, which dominates the shared base's.

use crate::code_checkers::make_string_finder;
use autocxx_integration_tests::{
    make_msvc_warning_scope, run_test_ex, run_test_expect_fail_with_errors_ex,
};
use indoc::indoc;
use quote::quote;

/// cl warns of a class inheriting a member by dominance (C4250), which is
/// what these classes do.
const DOMINANCE_MSVC_WARNINGS: &[u32] = &[4250];

/// The member of the overriding side is bound on the most derived class, with
/// further classes between them and whichever base comes first. An overload set
/// is bound member by member, and a member function which is not virtual is
/// dominated as well.
#[test]
fn test_member_dominating_a_shared_virtual_base_is_inherited() {
    let hdr = indoc! {"
        #include <cstdint>
        struct dm_Top {
            virtual int32_t v() const { return 1; }
            int32_t plain() const { return 10; }
            int32_t over(int32_t) const { return 100; }
            virtual ~dm_Top() {}
        };
        struct dm_L : virtual dm_Top {
            int32_t v() const override { return 2; }
            int32_t plain() const { return 20; }
            int32_t over(int32_t) const { return 200; }
            int32_t over(bool) const { return 201; }
        };
        struct dm_R : virtual dm_Top {};
        struct dm_D : dm_L, dm_R { dm_D() {} };
        struct dm_L2 : dm_L {};
        struct dm_R2 : dm_R {};
        struct dm_D2 : dm_R2, dm_L2 { dm_D2() {} };
        struct dm_L3 : dm_L { int32_t v() const override { return 3; } };
        struct dm_D3 : dm_R2, dm_L3 { dm_D3() {} };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let d = ffi::dm_D::new().within_unique_ptr();
            assert_eq!(d.v(), 2);
            assert_eq!(d.plain(), 20);
            assert_eq!(d.over(1), 200);
            assert_eq!(d.over1(true), 201);
            let d2 = ffi::dm_D2::new().within_unique_ptr();
            assert_eq!(d2.v(), 2);
            assert_eq!(d2.plain(), 20);
            let d3 = ffi::dm_D3::new().within_unique_ptr();
            assert_eq!(d3.v(), 3);
            assert_eq!(d3.plain(), 20);
        },
        quote! { generate!("dm_D") generate!("dm_D2") generate!("dm_D3") },
        make_msvc_warning_scope(DOMINANCE_MSVC_WARNINGS),
        None,
        None,
    );
}

/// Where the bases do not share the base declaring the member, or both sides
/// declare it, C++ finds a call ambiguous and nothing is bound: the call
/// here is of the trait's method.
#[test]
fn test_member_no_base_dominates_is_not_inherited() {
    let hdr = indoc! {"
        #include <cstdint>
        struct dn_Top { int32_t v() const { return 1; } };
        struct dn_L : dn_Top { int32_t v() const { return 2; } };
        struct dn_R : dn_Top {};
        struct dn_Apart : dn_L, dn_R { dn_Apart() {} };
        struct dn_VL : virtual dn_Top { int32_t v() const { return 2; } };
        struct dn_VR : virtual dn_Top { int32_t v() const { return 3; } };
        struct dn_Both : dn_VL, dn_VR { dn_Both() {} };
        struct dn_Mixed : dn_VL, dn_R { dn_Mixed() {} };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::dn_Apart::new().within_unique_ptr().as_ref().expect("a new object").v(), -1);
            assert_eq!(ffi::dn_Both::new().within_unique_ptr().as_ref().expect("a new object").v(), -1);
            assert_eq!(ffi::dn_Mixed::new().within_unique_ptr().as_ref().expect("a new object").v(), -1);
        },
        quote! { generate!("dn_Apart") generate!("dn_Both") generate!("dn_Mixed") },
        make_msvc_warning_scope(DOMINANCE_MSVC_WARNINGS),
        None,
        Some(quote! {
            trait NotInherited {
                fn v(&self) -> i32 {
                    -1
                }
            }
            impl NotInherited for ffi::dn_Apart {}
            impl NotInherited for ffi::dn_Both {}
            impl NotInherited for ffi::dn_Mixed {}
        }),
    );
}

/// A Rust subclass of the most derived class overrides the dominating method
/// where `override_inherited!` asks for it. Its superclass call reaches that
/// method, not the one of the shared base.
#[test]
fn test_subclass_overrides_a_dominating_method() {
    let hdr = indoc! {"
        #include <cstdint>
        struct do_Top { virtual int32_t v() const { return 1; } virtual ~do_Top() {} };
        struct do_L : virtual do_Top { int32_t v() const override { return 2; } };
        struct do_R : virtual do_Top {};
        struct do_D : do_L, do_R { do_D() {} };
        inline int32_t do_call(const do_Top& t) { return t.v(); }
        inline int32_t do_call_d(const do_D& d) { return do_call(d); }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let d = RustD::default_rust_owned();
            assert_eq!(ffi::do_call_d(d.borrow().as_ref()), 7);
        },
        quote! {
            generate!("do_call_d")
            subclass!("do_D", RustD)
            override_inherited!("do_D", "v")
        },
        make_msvc_warning_scope(DOMINANCE_MSVC_WARNINGS),
        None,
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            #[derive(Default)]
            pub struct RustD;
            impl ffi::do_D_methods for RustD {
                fn v(&self) -> i32 {
                    use ffi::do_D_supers;
                    self.v_super() + 5
                }
            }
        }),
    );
}

/// Two bases which each hold a base subobject of their own of the class
/// declaring the member. C++ finds the one declaration and the call ambiguous
/// between the two, which the class's note says.
const TWO_SUBOBJECTS: &str = indoc! {"
    #include <cstdint>
    struct ds_Top {
        virtual int32_t v() const { return 1; }
        int32_t over(int32_t) const { return 10; }
        int32_t over(bool) const { return 11; }
        virtual ~ds_Top() {}
    };
    struct ds_L : ds_Top {};
    struct ds_R : ds_Top {};
    struct ds_D : ds_L, ds_R { ds_D() {} int32_t own() const { return 5; } };
"};

#[test]
fn test_member_in_two_subobjects_is_noted() {
    // The text and the name it stands on, for each member.
    let note_on = |member: &str| {
        format!(
            "The class holds more than one ds_Top base subobject, reached through different paths, and ds_Top declares this member, so C++ finds a call of it on the class ambiguous. Call it on a reference to ds_Top reached through one of the paths instead.\"] const fn {member} (_uhoh"
        )
    };
    run_test_ex(
        "",
        TWO_SUBOBJECTS,
        quote! {
            let d = ffi::ds_D::new().within_unique_ptr();
            assert_eq!(d.own(), 5);
            let l: &ffi::ds_L = d.as_ref().expect("a new object").as_ref();
            assert_eq!(l.v(), 1);
        },
        quote! { generate!("ds_D") generate!("ds_L") },
        None,
        Some(make_string_finder(vec![note_on("v"), note_on("over")])),
        None,
    );
}

/// Such a method is not overridden from Rust. One C++ override would do for
/// both subobjects, but a call to the method the class inherits, which the
/// subclass forwards to, is ambiguous.
#[test]
fn test_override_inherited_in_two_subobjects_is_refused() {
    run_test_expect_fail_with_errors_ex(
        "",
        TWO_SUBOBJECTS,
        quote! {},
        quote! {
            subclass!("ds_D", RustD)
            override_inherited!("ds_D", "v")
        },
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            pub struct RustD;
            impl ffi::ds_D_methods for RustD {}
        }),
        &[
            "override_inherited!(\"ds_D\", \"v\") cannot be obeyed",
            "It is declared by ds_Top, a base which the superclass reaches through more than one path",
        ],
    );
}
