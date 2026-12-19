// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Where the fields of a by-value type sit. Rust reads and writes them in
//! place, so the generated struct has to put each one where C++ does; the
//! generated code says so at compile time, and a type it would get wrong is
//! refused or fails the build rather than reading the wrong bytes.

use crate::builder_modifiers::make_bindgen_only_clang_arg_adder;
use crate::code_checkers::{make_rust_code_finder, CppMatcher};
use autocxx_integration_tests::{
    directives_from_lists, do_run_test, run_test, run_test_ex, run_test_expect_fail_with_error,
};
use indoc::indoc;
use quote::quote;

/// Plain data members, a nested by-value type, an array and a member C++
/// keeps private all sit where clang put them, and each is asserted to: the
/// private one from beside the struct, where its field is visible.
#[test]
fn test_layout_plain_members_are_placed_and_asserted() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace lt {
        struct Inner { int8_t a; int32_t b; };
        class Plain {
        public:
            char c;
            Inner inner;
            int16_t arr[3];
            int16_t secret() const { return p; }
        private:
            int16_t p = 4;
        public:
            int64_t q;
        };
        inline Plain make() {
            Plain d;
            d.c = 1;
            d.inner.a = 2;
            d.inner.b = 3;
            d.arr[2] = 9;
            d.q = 6;
            return d;
        }
        }
    "};
    let rs = quote! {
        let d = ffi::lt::make();
        assert_eq!(d.c, 1);
        assert_eq!(d.inner.a, 2);
        assert_eq!(d.inner.b, 3);
        assert_eq!(d.arr[2], 9);
        assert_eq!(d.q, 6);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["lt::make"], &["lt::Plain", "lt::Inner"], None),
        None,
        Some(make_rust_code_finder(vec![
            quote! {
                autocxx::layout::assert_offset(
                    "lt::Plain",
                    "inner",
                    ::core::mem::offset_of!(Plain, inner),
                    4usize,
                );
            },
            quote! {
                autocxx::layout::assert_offset(
                    "lt::Plain",
                    "p",
                    ::core::mem::offset_of!(Plain, p),
                    18usize,
                );
            },
            quote! {
                autocxx::layout::assert_offset(
                    "lt::Inner",
                    "b",
                    ::core::mem::offset_of!(Inner, b),
                    4usize,
                );
            },
        ])),
        None,
    );
}

/// A class with no members has no field to place; its size is what is
/// asserted, as for every type.
#[test]
fn test_layout_empty_class() {
    let hdr = indoc! {"
        struct lt_Empty {};
        inline lt_Empty lt_make() { return lt_Empty{}; }
    "};
    run_test(
        "",
        hdr,
        quote! {
            let _e: ffi::lt_Empty = ffi::lt_make();
        },
        &["lt_make"],
        &["lt_Empty"],
    );
}

/// An empty `[[no_unique_address]]` member takes no room in C++ and a byte in
/// the generated struct, which moves it off the offset C++ gives it while
/// the class's size and alignment still agree. The build stops there.
// The MSVC ABI ignores `[[no_unique_address]]`: the member keeps its byte.
#[cfg(not(target_env = "msvc"))]
#[test]
fn test_layout_no_unique_address_fails_the_build() {
    let hdr = indoc! {"
        #include <cstdint>
        struct lt_E {};
        struct lt_S { int32_t x; [[no_unique_address]] lt_E e; char y; };
        inline lt_S lt_make() { lt_S d; d.x = 1; d.y = 'q'; return d; }
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {
            let _d = ffi::lt_make();
        },
        &["lt_make"],
        &["lt_S"],
        "the Rust type autocxx generated for `lt_S` puts its field for `e` at byte 4 and the C++ type puts the member at byte 0",
    );
}

/// Under `#pragma pack(1)` an alignment on the class raises its alignment
/// back to what it would be unpacked, so a struct generated for it would not
/// be packed and would put `x` at 4 where C++ puts it at 1. It is refused.
#[test]
fn test_layout_packed_and_aligned_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        #pragma pack(push, 1)
        struct alignas(4) lt_D { int8_t b; int32_t x; };
        #pragma pack(pop)
        inline lt_D lt_make() { lt_D d; d.b = 1; d.x = 42; return d; }
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {
            let _d = ffi::lt_make();
        },
        &["lt_make"],
        &["lt_D"],
        "Type lt_D could not be POD because packing puts one of its data members at",
    );
}

/// A union has no by-value form, and neither has a class holding one.
#[test]
fn test_layout_union_member_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        union lt_U { int32_t i; float f; };
        struct lt_S { char c; lt_U u; };
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &[],
        &["lt_S"],
        "Type lt_S could not be POD because its dependent type lt_U isn't safe to be POD",
    );
}

/// A class template instantiation is not laid out by bindgen at all, so it
/// has no by-value form either.
#[test]
fn test_layout_template_instantiation_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        template <typename T> struct lt_W { char c; T v; };
        typedef lt_W<int32_t> lt_WI;
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &[],
        &["lt_WI"],
        "Unable to make lt_WI POD because it is a typedef to",
    );
}

/// The compiler which builds the generated C++ is held to clang's offsets as
/// well, for the members it may name: a private one it may not.
#[test]
fn test_layout_cpp_offsets_are_asserted() {
    let hdr = indoc! {"
        #include <cstdint>
        class lt_Mixed {
        public:
            char c;
            int16_t secret() const { return p; }
        private:
            int16_t p = 4;
        public:
            int32_t q;
        };
        inline lt_Mixed lt_make() { lt_Mixed d; d.c = 1; d.q = 6; return d; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::lt_make().q, 6);
        },
        directives_from_lists(&["lt_make"], &["lt_Mixed"], None),
        None,
        Some(Box::new(CppMatcher::new(
            &[
                "static_assert(offsetof(lt_Mixed, c) == 0,",
                "static_assert(offsetof(lt_Mixed, q) == 4,",
            ],
            &["offsetof(lt_Mixed, p)"],
        ))),
        None,
    );
}

/// A deprecated public member is asserted to like any other, and naming it
/// in `offsetof` does not fail a build with `-Werror`, as the tests' C++ is.
#[test]
fn test_layout_deprecated_member_is_asserted() {
    let hdr = indoc! {"
        #include <cstdint>
        struct lt_S { [[deprecated(\"old\")]] int32_t x; int32_t y; };
        inline lt_S lt_make() { lt_S d{}; d.y = 4; return d; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::lt_make().y, 4);
        },
        directives_from_lists(&["lt_make"], &["lt_S"], None),
        None,
        Some(Box::new(CppMatcher::new(
            &["static_assert(offsetof(lt_S, x) == 0,"],
            &[],
        ))),
        None,
    );
}

/// Where the compiler building the C++ lays a member out somewhere other than
/// clang did, while the class's size and alignment agree, the build stops at
/// the C++ assertion: Rust reads the member where clang put it.
#[test]
fn test_layout_cpp_offset_disagreement_fails_the_build() {
    let hdr = indoc! {"
        #include <cstdint>
        struct lt_S {
        #ifdef LT_SWAP
            int32_t y;
            int32_t x;
        #else
            int32_t x;
            int32_t y;
        #endif
        };
        inline lt_S lt_make() { lt_S d; d.x = 1; d.y = 2; return d; }
    "};
    let err = do_run_test(
        "",
        hdr,
        quote! {
            let _ = ffi::lt_make();
        },
        directives_from_lists(&["lt_make"], &["lt_S"], None),
        make_bindgen_only_clang_arg_adder(&["-DLT_SWAP"]),
        None,
        None,
        "unsafe_ffi",
        None,
    )
    .expect_err("the C++ compiler puts x at 0, clang at 4");
    let reported = format!("{err:?}");
    assert!(
        reported.contains("autocxx placed x of lt_S at byte 4"),
        "expected the C++ offset assertion to be what failed, but it was: {reported}"
    );
}
