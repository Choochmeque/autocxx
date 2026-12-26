// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! A class a `block!` directive names gets no binding, but it is still a base
//! of the classes deriving from it, with the bases it has itself.

use autocxx_integration_tests::run_test_ex;
use indoc::indoc;
use quote::quote;

/// A using-declaration naming a member of a class above a blocked base binds
/// it: the blocked class still says how many such subobjects there are.
#[test]
fn test_using_declaration_through_a_blocked_base() {
    let hdr = indoc! {"
        #include <cstdint>
        struct bb_A { int32_t g() const { return 2; } };
        struct bb_B : bb_A {};
        struct bb_D : private bb_B { bb_D() {} using bb_A::g; };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::bb_D::new().within_unique_ptr().g(), 2);
        },
        quote! { generate!("bb_D") block!("bb_B") },
        None,
        None,
        None,
    );
}

/// The same for a protected data member a using-declaration makes public.
#[test]
fn test_using_declared_data_member_through_a_blocked_base() {
    let hdr = indoc! {"
        #include <cstdint>
        struct bb_MA { protected: int32_t m = 3; };
        struct bb_MB : bb_MA {};
        struct bb_MD : bb_MB { bb_MD() {} using bb_MA::m; };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::bb_MD::new().within_unique_ptr().m(), 3);
        },
        quote! { generate!("bb_MD") block!("bb_MB") },
        None,
        None,
        None,
    );
}

/// The same where the blocked class is written through a typedef.
#[test]
fn test_using_declaration_through_a_typedef_of_a_blocked_base() {
    for alias in [
        "typedef bb_TB bb_TBT;",
        "using bb_TBT = bb_TB;",
        "typedef bb_TB bb_TBU; typedef bb_TBU bb_TBT;",
    ] {
        let hdr = format!(
            "#include <cstdint>
            struct bb_TA {{ int32_t g() const {{ return 2; }} }};
            struct bb_TB : bb_TA {{}};
            {alias}
            struct bb_TD : bb_TBT {{ bb_TD() {{}} using bb_TA::g; }};"
        );
        run_test_ex(
            "",
            &hdr,
            quote! {
                assert_eq!(ffi::bb_TD::new().within_unique_ptr().g(), 2);
            },
            quote! { generate!("bb_TD") block!("bb_TB") },
            None,
            None,
            None,
        );
    }
}

/// A blocked class may hide what an instantiation above it declares, as the
/// private member here does, so nothing is inherited past it. The call here is
/// of the trait's method.
#[test]
fn test_instantiation_member_behind_a_blocked_base_is_not_inherited() {
    let hdr = indoc! {"
        #include <cstdint>
        template <class T> struct bb_S {
            T held{};
            int32_t f() const { return 7; }
        };
        struct bb_SA : bb_S<int32_t> {};
        struct bb_SB : bb_SA {
            int32_t read_f() const { return f; }
        private:
            int32_t f = 0;
        };
        struct bb_SD : bb_SB { bb_SD() {} };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::bb_SA::new().within_unique_ptr().f(), 7);
            assert_eq!(ffi::bb_SD::new().within_unique_ptr().as_ref().expect("a new object").f(), -1);
        },
        quote! {
            generate!("bb_SA")
            generate!("bb_SD")
            block!("bb_SB")
            concrete!("bb_S<int32_t>", BbSInt)
            instantiable!("BbSInt")
        },
        None,
        None,
        Some(quote! {
            trait NotInherited {
                fn f(&self) -> i32 {
                    -1
                }
            }
            impl NotInherited for ffi::bb_SD {}
        }),
    );
}

/// A member above a blocked base is not inherited, so it takes no Rust name
/// from an operator of the class.
#[test]
fn test_operator_keeps_its_name_beside_a_member_above_a_blocked_base() {
    let hdr = indoc! {"
        struct bb_OA { void operator_eq() const {} };
        struct bb_OB : bb_OA {};
        struct bb_OD : bb_OB {
            bb_OD() {}
            bool operator==(const bb_OD&) const { return true; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let a = ffi::bb_OD::new().within_unique_ptr();
            let b = ffi::bb_OD::new().within_unique_ptr();
            assert!(a.operator_eq(&b));
        },
        quote! { generate!("bb_OA") generate!("bb_OD") block!("bb_OB") },
        None,
        None,
        None,
    );
}

/// A using-declaration binds the member above a blocked base, so that member
/// keeps its name and the call operator is numbered past it.
#[test]
fn test_call_operator_beside_a_member_brought_in_past_a_blocked_base() {
    let hdr = indoc! {"
        #include <cstdint>
        struct bb_UA { int32_t call() const { return 1; } };
        struct bb_UB : bb_UA {};
        struct bb_UD : bb_UB {
            bb_UD() {}
            using bb_UA::call;
            int32_t operator()() const { return 7; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let d = ffi::bb_UD::new().within_unique_ptr();
            assert_eq!((d.call(), d.call1()), (1, 7));
        },
        quote! { generate!("bb_UA") generate!("bb_UD") block!("bb_UB") },
        None,
        None,
        None,
    );
}
