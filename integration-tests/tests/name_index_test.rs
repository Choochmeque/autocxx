// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Which of two items asking for one Rust name gets it, and what the other is
//! called instead.

use autocxx_integration_tests::run_test_ex;
use indoc::indoc;
use quote::quote;

/// Virtual methods `type` and `type_`: the one C++ spells `type_` keeps that
/// name and the escape is numbered, while a free function `type` beside them
/// keeps the escape, no free function being spelled `type_`.
#[test]
fn test_virtual_keyword_method_beside_its_escape() {
    let hdr = indoc! {"
        #include <cstdint>
        struct V {
            virtual uint32_t type() const { return 1; }
            virtual uint32_t type_() const { return 2; }
            virtual ~V() {}
        };
        inline uint32_t type() { return 3; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let v = ffi::V::new().within_unique_ptr();
            assert_eq!(v.type_(), 2);
            assert_eq!(v.type_1(), 1);
            assert_eq!(ffi::type_(), 3);
        },
        quote! {
            generate!("V")
            generate!("type")
        },
        None,
        None,
        None,
    );
}

/// Overloads of a member ending in an underscore, one virtual: the virtual
/// one is numbered and the other keeps the name, as before keyword escapes
/// were weighed against virtual methods.
#[test]
fn test_virtual_overload_of_a_name_ending_in_an_underscore() {
    let hdr = indoc! {"
        #include <cstdint>
        struct A {
            uint32_t bar_(uint32_t) const { return 1; }
            virtual uint32_t bar_(uint64_t) const { return 2; }
            virtual ~A() {}
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let a = ffi::A::new().within_unique_ptr();
            assert_eq!(a.bar_(0u32), 1);
            assert_eq!(a.bar_1(0u64), 2);
        },
        quote! {
            generate!("A")
        },
        None,
        None,
        None,
    );
}

/// A form leaving out a default argument may take the key a method was filed
/// under before it was given its own name.
#[test]
fn test_omitted_form_takes_a_key_a_method_gave_up() {
    let hdr = indoc! {"
        #include <cstdint>
        struct A {
            uint32_t f_omit1() const { return 1; }
        };
        inline uint32_t A_f(uint32_t x = 2) { return x; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let a = ffi::A::new().within_unique_ptr();
            assert_eq!(a.f_omit1(), 1);
            assert_eq!(ffi::A_f_omit1(), 2);
        },
        quote! {
            generate!("A")
            generate!("A_f")
        },
        None,
        None,
        None,
    );
}

/// A free function C++ spells `type_` keeps that name beside `type`, whose
/// escape asks for it, though `type` is declared first: the escape is
/// numbered.
#[test]
fn test_spelled_function_beats_an_earlier_keyword_escape() {
    let hdr = indoc! {"
        #include <cstdint>
        inline uint32_t type(uint32_t x) { return x + 10; }
        inline uint32_t type_() { return 1; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::type_(), 1);
            assert_eq!(ffi::type_1(2), 12);
        },
        quote! {
            generate!("type")
            generate!("type_")
        },
        None,
        None,
        None,
    );
}

/// Members of an instantiation, `type` and `type_`, in either order: the one
/// C++ spells `type_` keeps the name, as on an ordinary class.
#[test]
fn test_instantiation_member_named_as_a_keyword_beside_its_escape() {
    let hdr = indoc! {"
        #include <cstdint>
        template <typename T> struct KwFirst {
            T v{};
            uint32_t type() const { return 1; }
            uint32_t type_() const { return 2; }
        };
        template <typename T> struct EscFirst {
            T v{};
            uint32_t type_() const { return 2; }
            uint32_t type() const { return 1; }
        };
        inline KwFirst<int32_t> make_kw() { return {}; }
        inline EscFirst<int32_t> make_esc() { return {}; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let kw = ffi::make_kw();
            assert_eq!(kw.type_(), 2);
            assert_eq!(kw.type_1(), 1);
            let esc = ffi::make_esc();
            assert_eq!(esc.type_(), 2);
            assert_eq!(esc.type_1(), 1);
        },
        quote! {
            concrete!("KwFirst<int32_t>", KwInt)
            instantiable!("KwInt")
            concrete!("EscFirst<int32_t>", EscInt)
            instantiable!("EscInt")
            generate!("make_kw")
            generate!("make_esc")
        },
        None,
        None,
        None,
    );
}
