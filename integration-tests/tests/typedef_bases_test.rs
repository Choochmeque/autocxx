// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! A base a class names through a typedef or an alias declaration is the
//! class it names: the derived class inherits from it as from that class.

use autocxx_integration_tests::{make_msvc_warning_scope, run_test_ex};
use indoc::indoc;
use quote::quote;

/// The inherited members are bound and the upcast is there, whether the base
/// is named through a typedef or an alias declaration.
#[test]
fn test_typedef_base_gets_inherited_members_and_the_upcast() {
    for alias in ["typedef tb_B tb_BT;", "using tb_BT = tb_B;"] {
        let hdr = format!(
            "#include <cstdint>
            struct tb_B {{ void f() {{}} int32_t gb() const {{ return 9; }} }};
            {alias}
            struct tb_D : tb_BT {{ tb_D() {{}} }};"
        );
        run_test_ex(
            "",
            &hdr,
            quote! {
                let mut d = ffi::tb_D::new().within_unique_ptr();
                d.pin_mut().f();
                assert_eq!(d.gb(), 9);
                let b: &ffi::tb_B = d.as_ref().expect("a new object").as_ref();
                assert_eq!(b.gb(), 9);
            },
            quote! { generate!("tb_D") generate!("tb_B") },
            None,
            None,
            None,
        );
    }
}

/// The same for a typedef in a namespace, and for one in another namespace
/// with the name of the class it names.
#[test]
fn test_typedef_base_in_a_namespace_gets_inherited_members() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace tb_n {
            struct B { void f() {} int32_t gb() const { return 9; } };
            namespace m { typedef B BT; struct D : BT { D() {} }; }
        }
        namespace tb_a { struct X { int32_t g() const { return 4; } }; }
        namespace tb_b { typedef tb_a::X X; struct Y : X { Y() {} }; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let mut d = ffi::tb_n::m::D::new().within_unique_ptr();
            d.pin_mut().f();
            assert_eq!(d.gb(), 9);
            assert_eq!(ffi::tb_b::Y::new().within_unique_ptr().g(), 4);
        },
        quote! { generate!("tb_n::m::D") generate!("tb_b::Y") },
        None,
        None,
        None,
    );
}

/// `override_inherited!` finds a virtual method of a base named through a
/// typedef, and the override is called.
#[test]
fn test_override_inherited_through_a_typedef_base() {
    let hdr = indoc! {"
        #include <cstdint>
        struct tb_VB { tb_VB() {} virtual ~tb_VB() {} virtual int32_t v() const { return 1; } };
        typedef tb_VB tb_VBT;
        struct tb_VD : tb_VBT { tb_VD() {} int32_t call() const { return v(); } };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let obj = RustVd::default_rust_owned();
            assert_eq!(obj.borrow().as_ref().call(), 5);
        },
        quote! {
            subclass!("tb_VD", RustVd)
            override_inherited!("tb_VD", "v")
        },
        None,
        None,
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            #[derive(Default)]
            pub struct RustVd;
            impl ffi::tb_VD_methods for RustVd {
                fn v(&self) -> i32 {
                    5
                }
            }
        }),
    );
}

/// A Rust subclass implements a pure virtual method its superclass inherits
/// from a base named through a typedef.
#[test]
fn test_subclass_overrides_a_pure_virtual_of_a_typedef_base() {
    let hdr = indoc! {"
        #include <cstdint>
        struct tb_PB { tb_PB() {} virtual ~tb_PB() {} virtual int32_t v() const = 0; };
        typedef tb_PB tb_PBT;
        struct tb_PE : tb_PBT { tb_PE() {} int32_t call() const { return v(); } };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let obj = RustPe::default_rust_owned();
            assert_eq!(obj.borrow().as_ref().call(), 6);
        },
        quote! { subclass!("tb_PE", RustPe) },
        None,
        None,
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            #[derive(Default)]
            pub struct RustPe;
            impl ffi::tb_PE_methods for RustPe {
                fn v(&self) -> i32 {
                    6
                }
            }
        }),
    );
}

/// A using-declaration naming a protected data member through the typedef
/// gets the accessor it gets through the class's own name.
#[test]
fn test_using_declared_data_member_through_a_typedef_base() {
    let hdr = indoc! {"
        #include <cstdint>
        struct tb_MB { protected: int32_t m = 3; };
        typedef tb_MB tb_MBT;
        struct tb_MD : tb_MBT { public: using tb_MBT::m; };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let d = ffi::tb_MD::new().within_unique_ptr();
            assert_eq!(d.m(), 3);
        },
        quote! { generate!("tb_MD") },
        None,
        None,
        None,
    );
}

/// A virtual diamond whose sides name the shared base through typedefs of
/// their own is one diamond: the member of the overriding side is bound at the
/// bottom.
#[test]
fn test_member_dominating_a_typedef_base_is_inherited() {
    let hdr = indoc! {"
        #include <cstdint>
        struct tb_Top {
            virtual int32_t v() const { return 1; }
            int32_t plain() const { return 10; }
            virtual ~tb_Top() {}
        };
        typedef tb_Top tb_TopL;
        using tb_TopR = tb_Top;
        struct tb_L : virtual tb_TopL {
            int32_t v() const override { return 2; }
            int32_t plain() const { return 20; }
        };
        struct tb_R : virtual tb_TopR {};
        struct tb_Bottom : tb_L, tb_R { tb_Bottom() {} };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let bottom = ffi::tb_Bottom::new().within_unique_ptr();
            assert_eq!(bottom.v(), 2);
            assert_eq!(bottom.plain(), 20);
        },
        quote! { generate!("tb_Bottom") },
        // cl warns of a member inherited by dominance.
        make_msvc_warning_scope(&[4250]),
        None,
        None,
    );
}

/// C++ rejects a conversion to a base the class holds more than once, whatever
/// the access of the path to either, so there is no upcast to it. The class
/// is bound without one, however it names the base.
#[test]
fn test_base_held_twice_gets_no_upcast() {
    for (base, access) in [
        ("tb_HBT", "public"),
        ("tb_HBT", "private"),
        ("tb_HB", "public"),
        ("tb_HB", "private"),
    ] {
        let hdr = format!(
            "#include <cstdint>
            struct tb_HB {{ int32_t h = 1; }};
            typedef tb_HB tb_HBT;
            struct tb_HC : {access} tb_HB {{}};
            // The compilers warn of the base this test is about.
            #ifdef __GNUC__
            #pragma GCC diagnostic push
            #pragma GCC diagnostic ignored \"-Winaccessible-base\"
            #endif
            struct tb_HD : {base}, tb_HC {{ tb_HD() {{}} int32_t own() const {{ return 5; }} }};
            #ifdef __GNUC__
            #pragma GCC diagnostic pop
            #endif"
        );
        run_test_ex(
            "",
            &hdr,
            quote! {
                assert_eq!(ffi::tb_HD::new().within_unique_ptr().own(), 5);
                static_assertions::assert_not_impl_any!(ffi::tb_HD: AsRef<ffi::tb_HB>);
            },
            quote! { generate!("tb_HD") generate!("tb_HB") },
            // cl warns of a direct base which another base makes inaccessible.
            make_msvc_warning_scope(&[4584]),
            None,
            None,
        );
    }
}

/// A base every path shares is held once and keeps its upcast. So does one
/// the class names itself beside a base bindgen does not name.
#[test]
fn test_base_held_once_keeps_its_upcast() {
    let hdr = indoc! {"
        #include <cstdint>
        struct tb_OB { int32_t gb() const { return 9; } };
        typedef tb_OB tb_OBT;
        struct tb_OC : virtual tb_OB {};
        struct tb_OD : virtual tb_OBT, tb_OC { tb_OD() {} };
        template <typename T> struct tb_OW { T held{}; };
        struct tb_OE : tb_OB, tb_OW<int32_t> { tb_OE() {} };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let d = ffi::tb_OD::new().within_unique_ptr();
            let b: &ffi::tb_OB = d.as_ref().expect("a new object").as_ref();
            assert_eq!(b.gb(), 9);
            let e = ffi::tb_OE::new().within_unique_ptr();
            let b: &ffi::tb_OB = e.as_ref().expect("a new object").as_ref();
            assert_eq!(b.gb(), 9);
        },
        quote! { generate!("tb_OD") generate!("tb_OE") generate!("tb_OB") },
        None,
        None,
        None,
    );
}
