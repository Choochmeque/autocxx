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
use crate::code_checkers::{
    make_checks, make_checks_without_building, make_rust_code_finder, make_string_absence_finder,
    CppMatcher,
};
use autocxx_integration_tests::{
    directives_from_lists, do_run_test, do_run_test_manual, make_msvc_warning_scope, run_test,
    run_test_ex, run_test_expect_fail_with_error, ExpectFailure,
};
use indoc::indoc;
use proc_macro2::{Literal, Span};
use quote::quote;
use syn::Token;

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

/// An empty `[[no_unique_address]]` member takes no room in C++ and would
/// take a byte in the generated struct, which would move it off the offset
/// C++ gives it while the class's size and alignment still agree. Asking for
/// the class as POD is refused, naming the member.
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
        "Type lt_S could not be POD because its member `e` is `[[no_unique_address]]`",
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
                "static_assert(offsetof(::lt_Mixed, c) == 0,",
                "static_assert(offsetof(::lt_Mixed, q) == 4,",
            ],
            &["offsetof(::lt_Mixed, p)"],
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
            &["static_assert(offsetof(::lt_S, x) == 0,"],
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
    let Some(err) = do_run_test(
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
    .expect_failure("the C++ compiler puts x at 0, clang at 4") else {
        return;
    };
    let reported = format!("{err:?}");
    assert!(
        reported.contains("autocxx placed x of lt_S at byte 4"),
        "expected the C++ offset assertion to be what failed, but it was: {reported}"
    );
}

/// A base class sits where `repr(C)` puts its field: Rust holds the field to
/// the offset autocxx worked out, which for a sole base is 0, where every ABI
/// puts it, so the C++ compiler has nothing to be asked.
#[test]
fn test_layout_base_is_placed_and_asserted() {
    let hdr = indoc! {"
        #include <cstdint>
        struct lt_B { int32_t i; char c; };
        struct lt_D : lt_B { char d; };
        inline lt_D lt_make() { lt_D d; d.i = 3; d.c = 4; d.d = 7; return d; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let d = ffi::lt_make();
            assert_eq!(d._base.i, 3);
            assert_eq!(d._base.c, 4);
            assert_eq!(d.d, 7);
        },
        directives_from_lists(&["lt_make"], &["lt_D", "lt_B"], None),
        None,
        Some(make_rust_code_finder(vec![
            quote! {
                autocxx::layout::assert_base_offset(
                    "lt_D",
                    "lt_B",
                    ::core::mem::offset_of!(lt_D, _base),
                    0usize,
                );
            },
            quote! {
                autocxx::layout::assert_offset(
                    "lt_D",
                    "d",
                    ::core::mem::offset_of!(lt_D, d),
                    8usize,
                );
            },
        ])),
        None,
    );
}

/// A member class and its base are named in the assertions as C++ spells
/// them, not by the flattened name their generated structs take, which
/// beside a class declared under that name is numbered.
#[test]
fn test_layout_assertions_name_a_member_class_as_cpp_spells_it() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Outer {
            struct Inner { int8_t a; int32_t b; };
            struct Derived : Inner { int8_t d; };
        };
        struct Outer_Inner { int8_t c; int64_t d; };
        inline Outer::Inner make_nested() { Outer::Inner i; i.a = 1; i.b = 2; return i; }
        inline Outer_Inner make_flat() { Outer_Inner i; i.c = 3; i.d = 4; return i; }
        inline Outer::Derived make_derived() {
            Outer::Derived x; x.a = 5; x.b = 6; x.d = 7; return x;
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let n = ffi::make_nested();
            assert_eq!((n.a, n.b), (1, 2));
            let f = ffi::make_flat();
            assert_eq!((f.c, f.d), (3, 4));
            let x = ffi::make_derived();
            assert_eq!((x._base.a, x._base.b, x.d), (5, 6, 7));
        },
        directives_from_lists(
            &["make_nested", "make_flat", "make_derived"],
            &["Outer::Inner", "Outer_Inner", "Outer::Derived"],
            None,
        ),
        None,
        Some(make_rust_code_finder(vec![
            quote! {
                autocxx::layout::assert_size(
                    "Outer::Inner",
                    ::std::mem::size_of::<Outer_Inner1>(),
                    8usize
                );
            },
            quote! {
                autocxx::layout::assert_offset(
                    "Outer::Inner",
                    "b",
                    ::core::mem::offset_of!(Outer_Inner1, b),
                    4usize,
                );
            },
            quote! {
                autocxx::layout::assert_offset(
                    "Outer_Inner",
                    "d",
                    ::core::mem::offset_of!(Outer_Inner, d),
                    8usize,
                );
            },
            quote! {
                autocxx::layout::assert_base_offset(
                    "Outer::Derived",
                    "Outer::Inner",
                    ::core::mem::offset_of!(Outer_Derived, _base),
                    0usize,
                );
            },
        ])),
        None,
    );
}

/// A base whose members are all private gives the C++ half nothing to name,
/// and the Rust half still holds its field where `repr(C)` puts it. A sole
/// base with no virtual functions about sits at offset 0 under every ABI.
#[test]
fn test_layout_base_with_private_members_is_placed() {
    let hdr = indoc! {"
        #include <cstdint>
        class lt_B {
        public:
            int32_t get() const { return i; }
            void set(int32_t v) { i = v; }
        private:
            int32_t i = 0;
        };
        struct lt_D : lt_B { char d; };
        inline lt_D lt_make() { lt_D d; d.set(3); d.d = 7; return d; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::lt_make().d, 7);
        },
        directives_from_lists(&["lt_make"], &["lt_D", "lt_B"], None),
        None,
        Some(make_checks(vec![
            make_rust_code_finder(vec![quote! {
                ::core::mem::offset_of!(lt_D, _base)
            }]),
            Box::new(CppMatcher::new(&[], &["offsetof(::lt_D, i)"])),
        ])),
        None,
    );
}

/// A base whose tail padding the derived class lays its own member into has
/// no Rust type, and the class is refused as POD. The MSVC ABI never lays a
/// member there, so that target binds the class and its assertions hold.
#[test]
fn test_layout_base_with_member_in_its_tail_padding_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        struct lt_B { lt_B() {} int32_t i; char c; };
        struct lt_D : lt_B { char d; };
    "};
    if cfg!(target_env = "msvc") {
        run_test("", hdr, quote! {}, &[], &["lt_D", "lt_B"]);
        return;
    }
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &[],
        &["lt_D", "lt_B"],
        "Type lt_D could not be POD because the C++ compiler leaves its base classes less room than fields of their own types would take up",
    );
}

/// An empty base takes no room in C++, and the members after it are held to
/// the offsets clang gives them.
#[test]
fn test_layout_empty_base_is_placed_and_asserted() {
    let hdr = indoc! {"
        #include <cstdint>
        struct lt_E {};
        struct lt_D : lt_E { int32_t x; char c; };
        inline lt_D lt_make() { lt_D d; d.x = 7; d.c = 3; return d; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let d = ffi::lt_make();
            assert_eq!(d.x, 7);
            assert_eq!(d.c, 3);
        },
        directives_from_lists(&["lt_make"], &["lt_D", "lt_E"], None),
        None,
        Some(make_rust_code_finder(vec![quote! {
            autocxx::layout::assert_offset(
                "lt_D",
                "c",
                ::core::mem::offset_of!(lt_D, c),
                4usize,
            );
        }])),
        None,
    );
}

/// Several empty bases: Microsoft's layout gives each after the first a byte
/// of its own, which moves the members, and the members are held to where
/// clang puts them for that target. The build is not run, as the host
/// compiler cannot become that target.
#[test]
fn test_layout_microsoft_empty_bases_are_asserted() {
    let hdr = indoc! {"
        struct lt_E1 {};
        struct lt_E2 {};
        struct lt_D : lt_E1, lt_E2 { int x; };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {},
        directives_from_lists(&[], &["lt_D", "lt_E1", "lt_E2"], None),
        make_bindgen_only_clang_arg_adder(&["--target=x86_64-pc-windows-msvc"]),
        Some(make_checks_without_building(vec![make_rust_code_finder(
            vec![quote! {
                autocxx::layout::assert_offset(
                    "lt_D",
                    "x",
                    ::core::mem::offset_of!(lt_D, x),
                    4usize,
                );
            }],
        )])),
        None,
    );
}

/// An empty `[[no_unique_address]]` member may share an address with the
/// base before it, where the generated struct would give it a byte past the
/// base. Asking for the class as POD is refused, naming the member.
// The MSVC ABI ignores `[[no_unique_address]]`: the member keeps its byte.
#[cfg(not(target_env = "msvc"))]
#[test]
fn test_layout_no_unique_address_after_a_base_fails_the_build() {
    let hdr = indoc! {"
        #include <cstdint>
        struct lt_B { int32_t i; };
        struct lt_E {};
        struct lt_D : lt_B { [[no_unique_address]] lt_E e; char y; };
        inline lt_D lt_make() { lt_D d; d.i = 1; d.y = 'q'; return d; }
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {
            let _d = ffi::lt_make();
        },
        &["lt_make"],
        &["lt_D", "lt_B"],
        "Type lt_D could not be POD because its member `e` is `[[no_unique_address]]`",
    );
}

/// Two bases with data, the second laid into the first's tail padding: the
/// Rust struct would put `C`'s member a byte after where C++ does, and no
/// member of the derived class's own moves. It is refused.
#[test]
fn test_layout_second_base_in_tail_padding_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        struct lt_B { lt_B() {} int32_t i; char a, b, c; };
        struct lt_C { lt_C() {} char x, y; };
        struct lt_D : lt_B, lt_C { int32_t z; };
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &[],
        &["lt_D", "lt_B", "lt_C"],
        "Type lt_D could not be POD because its base class lt_C is less aligned than the base class lt_B before it",
    );
}

/// A second base with data is refused even where nothing moves it, so a base
/// field of a by-value type is only ever the first, at offset 0, and neither
/// half has another to check.
#[test]
fn test_layout_second_base_with_data_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        struct lt_B { int32_t i; };
        struct lt_C { int32_t x; };
        struct lt_D : lt_B, lt_C { int32_t z; };
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &[],
        &["lt_D", "lt_B", "lt_C"],
        "Type lt_D could not be POD because it has more than one base class and at least one of them has data",
    );
}

/// Bitfields have no offset C++ can name, so the Rust half holds the bit the
/// accessors start at to the bit clang put the member at, private members
/// included, and the C++ half holds each public member's declared type to
/// what the getter reads it as.
#[test]
fn test_layout_bitfields_are_placed_and_asserted() {
    // Microsoft's bitfield layout, which both Windows targets follow, starts
    // a new allocation unit where the declared type's size changes: `flag`
    // at bit 32 and `h` at bit 64.
    let h_bit = Literal::usize_suffixed(if cfg!(windows) { 64 } else { 9 });
    let hdr = indoc! {"
        #include <cstdint>
        class lt_Bits {
        public:
            uint32_t a : 3;
            int32_t b : 5;
            bool flag : 1;
            int32_t hidden() const { return h; }
            void set_hidden(int32_t v) { h = v; }
        private:
            int32_t h : 4;
        public:
            int32_t after;
        };
        inline lt_Bits lt_make() {
            lt_Bits d{};
            d.a = 5;
            d.b = -3;
            d.flag = true;
            d.set_hidden(-2);
            d.after = 11;
            return d;
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let d = ffi::lt_make();
            assert_eq!(d.a(), 5);
            assert_eq!(d.b(), -3);
            assert!(d.flag());
            assert_eq!(d.after, 11);
        },
        directives_from_lists(&["lt_make"], &["lt_Bits"], None),
        None,
        Some(make_checks(vec![
            make_rust_code_finder(vec![
                quote! {
                    autocxx::layout::assert_bit_offset(
                        "lt_Bits",
                        "b",
                        ::core::mem::offset_of!(lt_Bits, _bitfield_1) * 8 + 3usize,
                        3usize,
                    );
                },
                quote! {
                    autocxx::layout::assert_bit_offset(
                        "lt_Bits",
                        "h",
                        ::core::mem::offset_of!(lt_Bits, _bitfield_1) * 8 + #h_bit,
                        #h_bit,
                    );
                },
            ]),
            Box::new(CppMatcher::new(
                &[
                    "static_assert(sizeof(decltype(::lt_Bits::b)) == 4 && (static_cast<",
                    "decltype(::lt_Bits::a)>>::type::type>::type>(0)) == false,",
                    "decltype(::lt_Bits::b)>>::type::type>::type>(0)) == true,",
                ],
                &["decltype(::lt_Bits::h)"],
            )),
        ])),
        None,
    );
}

/// A bitfield of an enum with a signed underlying type: C++ reads -1 back as
/// -1, where a getter which zero-extended the bits would read 3. The C++ half
/// holds the getter to sign-extending it.
#[test]
fn test_layout_signed_enum_bitfield_reads_as_cpp_does() {
    let hdr = indoc! {"
        #include <cstdint>
        enum lt_E : int8_t { lt_A = -1, lt_B = 1 };
        struct lt_S { lt_E m : 2; int32_t pad; };
        inline lt_S lt_make() { lt_S d; d.m = lt_A; d.pad = 3; return d; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let d = ffi::lt_make();
            assert_eq!(d.m().0, -1);
            assert_eq!(d.pad, 3);
        },
        directives_from_lists(&["lt_make", "lt_E"], &["lt_S"], None),
        None,
        Some(Box::new(CppMatcher::new(
            &["autocxx reads bitfield m of lt_S as a 1-byte value and sign-extends it"],
            &[],
        ))),
        None,
    );
}

/// A bitfield as wide as its signed enum leaves no bits to extend into, so
/// the getter reads -1 whichever way it extends, and only the size is held.
#[test]
fn test_layout_full_width_signed_enum_bitfield_reads_as_cpp_does() {
    let hdr = indoc! {"
        #include <cstdint>
        enum lt_E : int8_t { lt_A = -1, lt_B = 1 };
        struct lt_S { lt_E m : 8; int32_t pad; };
        inline lt_S lt_make() { lt_S d; d.m = lt_A; d.pad = 3; return d; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let d = ffi::lt_make();
            assert_eq!(d.m().0, -1);
            assert_eq!(d.pad, 3);
        },
        directives_from_lists(&["lt_make", "lt_E"], &["lt_S"], None),
        None,
        Some(Box::new(CppMatcher::new(
            &["static_assert(sizeof(decltype(::lt_S::m)) == 1, \"autocxx reads bitfield m of lt_S as a 1-byte value."],
            &["::std::is_enum<decltype(::lt_S::m)>::value"],
        ))),
        None,
    );
}

/// A signed 128-bit bitfield reads as C++ reads it, and its signedness is
/// asked in a form which holds for it in strict standard modes too. Its
/// 16-byte alignment needs C++17's aligned new.
#[test]
#[cfg(all(target_pointer_width = "64", not(target_env = "msvc")))]
fn test_layout_int128_bitfield_reads_as_cpp_does() {
    let hdr = indoc! {"
        #include <cstdint>
        struct lt_I { __int128 x : 3; int32_t pad; };
        inline lt_I lt_make() { lt_I d; d.x = -3; d.pad = 3; return d; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let d = ffi::lt_make();
            assert_eq!(d.x(), -3);
            assert_eq!(d.pad, 3);
        },
        directives_from_lists(&["lt_make"], &["lt_I"], None),
        crate::builder_modifiers::make_cpp17_adder(),
        None,
        None,
    );
}

/// A deprecated public bitfield is checked like any other, and naming it in
/// `decltype` does not fail a build with `-Werror`.
#[test]
fn test_layout_deprecated_bitfield_is_asserted() {
    let hdr = indoc! {"
        struct lt_S { [[deprecated(\"old\")]] unsigned x : 3; int y; };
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
            &["static_assert(sizeof(decltype(::lt_S::x)) == 4"],
            &[],
        ))),
        None,
    );
}

/// A `wchar_t` bitfield reads as C++ reads it whether the target's
/// `wchar_t` is signed or not, and the C++ half holds the getter to that.
#[test]
fn test_layout_wchar_bitfield_reads_as_cpp_does() {
    let hdr = indoc! {"
        #include <cstdint>
        struct lt_W { wchar_t w : 4; int32_t pad; };
        inline lt_W lt_make(int32_t v) { lt_W d; d.w = static_cast<wchar_t>(v); d.pad = 3; return d; }
        inline int64_t lt_read(lt_W d) { return d.w; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let d = ffi::lt_make(-3);
            assert_eq!(i64::from(d.w().0), ffi::lt_read(ffi::lt_make(-3)));
            assert_eq!(d.pad, 3);
        },
        directives_from_lists(&["lt_make", "lt_read"], &["lt_W"], None),
        None,
        Some(Box::new(CppMatcher::new(
            &["static_assert(sizeof(decltype(::lt_W::w)) =="],
            &[],
        ))),
        None,
    );
}

/// Microsoft's layout starts a new allocation unit where the declared type's
/// size changes, which puts `fixed_unsigned` at bit 32 rather than 8. Read for
/// that target, the accessors read it from bit 32 and the generated assertion
/// holds them to clang's bit; the build is not run, as the host compiler
/// cannot become that target.
#[test]
fn test_layout_microsoft_bitfield_placement_is_asserted() {
    let hdr = indoc! {"
        struct lt_M {
            unsigned plain_unsigned : 4;
            int plain_int : 4;
            unsigned char fixed_unsigned : 3;
            signed char fixed_signed : 3;
            bool flag : 1;
            unsigned long long counted : 5;
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {},
        directives_from_lists(&[], &["lt_M"], None),
        make_bindgen_only_clang_arg_adder(&["--target=x86_64-pc-windows-msvc"]),
        Some(make_checks_without_building(vec![make_rust_code_finder(
            vec![
                quote! {
                    autocxx::layout::assert_bit_offset(
                        "lt_M",
                        "fixed_unsigned",
                        ::core::mem::offset_of!(lt_M, _bitfield_1) * 8 + 32usize,
                        32usize,
                    );
                },
                quote! {
                    autocxx::layout::assert_bit_offset(
                        "lt_M",
                        "counted",
                        ::core::mem::offset_of!(lt_M, _bitfield_1) * 8 + 64usize,
                        64usize,
                    );
                },
            ],
        )])),
        None,
    );
}

/// The compiler building the C++ is held to the struct layout rules clang
/// read the headers by, through structs of autocxx's own, wherever Rust reads
/// members of a by-value type in place.
#[test]
fn test_layout_rules_are_asserted() {
    let hdr = indoc! {"
        #include <cstdint>
        struct lt_S { int32_t a; int32_t b; };
        inline lt_S lt_make() { lt_S d{}; d.b = 4; return d; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::lt_make().b, 4);
        },
        directives_from_lists(&["lt_make"], &["lt_S"], None),
        None,
        Some(Box::new(CppMatcher::new(
            &[
                "static_assert(offsetof(autocxx_layout_rules_packing_0x",
                "static_assert(offsetof(autocxx_layout_rules_double_0x",
                "static_assert(sizeof(autocxx_layout_rules_bitfields_0x",
            ],
            &[],
        ))),
        None,
    );
}

/// `generate_all!` binds everything clang read but the layout rules probes.
#[test]
fn test_layout_rules_probes_are_not_bound_by_generate_all() {
    let hdr = indoc! {"
        #include <cstdint>
        struct lt_S { int32_t a; int32_t b; };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let _ = ffi::lt_S::new().within_unique_ptr();
        },
        quote! {
            generate_all!()
        },
        None,
        Some(make_checks(vec![
            make_string_absence_finder(vec!["autocxx_layout_rules".into()]),
            Box::new(CppMatcher::new(&[], &["autocxx_layout_rules"])),
        ])),
        None,
    );
}

/// Each block's probes are its own, so the checks of two blocks read in one
/// translation unit stand side by side.
#[test]
fn test_layout_rules_are_asserted_per_block() {
    let hdr = indoc! {"
        #include <cstdint>
        struct lt_A { int32_t a; };
        inline lt_A lt_make_a() { lt_A d{}; d.a = 5; return d; }
        struct lt_B { int32_t b; };
        inline lt_B lt_make_b() { lt_B d{}; d.b = 8; return d; }
    "};
    let cxx = indoc! {"
        #include \"autocxxgen_ffi.h\"
        #include \"autocxxgen_ffi2.h\"
    "};
    let hexathorpe = Token![#](Span::call_site());
    let rs = quote! {
        use autocxx::prelude::*;
        include_cpp! {
            #hexathorpe include "input.h"
            safety!(unsafe_ffi)
            generate_pod!("lt_A")
            generate!("lt_make_a")
        }
        include_cpp! {
            #hexathorpe include "input.h"
            name!(ffi2)
            safety!(unsafe_ffi)
            generate_pod!("lt_B")
            generate!("lt_make_b")
        }
        fn main() {
            assert_eq!(ffi::lt_make_a().a, 5);
            assert_eq!(ffi2::lt_make_b().b, 8);
        }
    };
    do_run_test_manual(cxx, hdr, rs, None, None).expect("both blocks should build");
}

/// A type Rust holds only behind a pointer has no members read in place, so
/// no rules are asserted for it.
#[test]
fn test_layout_rules_are_not_asserted_for_opaque_types() {
    let hdr = indoc! {"
        #include <cstdint>
        class lt_O { public: lt_O() {} int32_t get() const { return a; } private: int32_t a = 3; };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::lt_O::new().within_unique_ptr().get(), 3);
        },
        directives_from_lists(&["lt_O"], &[], None),
        None,
        Some(Box::new(CppMatcher::new(
            &[],
            &["autocxx_layout_rules_packing"],
        ))),
        None,
    );
}

/// Packing given to clang and not to the C++ compiler moves every member
/// after a smaller one, private ones too, which no member's assertion could
/// name. The rules check stops the build.
#[test]
fn test_layout_packing_given_to_clang_alone_fails_the_build() {
    let hdr = indoc! {"
        #include <cstdint>
        struct lt_S { int32_t a; int32_t b; };
        inline lt_S lt_make() { lt_S d{}; return d; }
    "};
    let Some(err) = do_run_test(
        "",
        hdr,
        quote! {
            let _ = ffi::lt_make();
        },
        directives_from_lists(&["lt_make"], &["lt_S"], None),
        make_bindgen_only_clang_arg_adder(&["-fpack-struct=1"]),
        None,
        None,
        "unsafe_ffi",
        None,
    )
    .expect_failure("the rules check should have stopped the build") else {
        return;
    };
    let reported = format!("{err:?}");
    assert!(
        reported.contains("clang put a long long after a char at byte 1;"),
        "expected the packing check to be what failed, but it was: {reported}"
    );
}

/// Bitfield rules given to clang and not to the C++ compiler move bitfields,
/// which C++ cannot name the bit of. The rules check stops the build. MinGW
/// lays bitfields out by Microsoft's rules unless told otherwise, so there
/// clang is given the Itanium ones. cl.exe follows Microsoft's rules whatever
/// it is given, so on its target there is no flag to tell the two apart.
/// The flag giving clang the bitfield rules the target's compiler does not
/// follow by default, and the size clang then measures.
#[cfg(not(target_env = "msvc"))]
const OTHER_BITFIELD_RULES: (&str, usize) = if cfg!(windows) {
    ("-mno-ms-bitfields", 4)
} else {
    ("-mms-bitfields", 8)
};

#[test]
#[cfg(not(target_env = "msvc"))]
fn test_layout_ms_bitfields_given_to_clang_alone_fails_the_build() {
    let hdr = indoc! {"
        #include <cstdint>
        struct lt_S { int32_t a; int32_t b; };
        inline lt_S lt_make() { lt_S d{}; return d; }
    "};
    let Some(err) = do_run_test(
        "",
        hdr,
        quote! {
            let _ = ffi::lt_make();
        },
        directives_from_lists(&["lt_make"], &["lt_S"], None),
        make_bindgen_only_clang_arg_adder(&[OTHER_BITFIELD_RULES.0]),
        None,
        None,
        "unsafe_ffi",
        None,
    )
    .expect_failure("the rules check should have stopped the build") else {
        return;
    };
    let reported = format!("{err:?}");
    let expected = format!(
        "clang laid out bitfields of different types in {} bytes;",
        OTHER_BITFIELD_RULES.1
    );
    assert!(
        reported.contains(&expected),
        "expected the bitfield rules check to be what failed, but it was: {reported}"
    );
}

/// `-malign-double` changes where a `double` after a `char` goes on 32-bit
/// x86, and clang's measurement under it is what the C++ compiler is held
/// to. Read for that target; the build is not run, as the host compiler
/// cannot become it.
#[test]
fn test_layout_double_alignment_is_measured() {
    let hdr = indoc! {"
        struct lt_S { int a; int b; };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {},
        directives_from_lists(&[], &["lt_S"], None),
        make_bindgen_only_clang_arg_adder(&["--target=i686-unknown-linux-gnu", "-malign-double"]),
        Some(make_checks_without_building(vec![Box::new(
            CppMatcher::new(
                &[
                    "\"clang put a double after a char at byte 8;",
                    "\"clang put a long long after a char at byte 8;",
                ],
                &[],
            ),
        )])),
        None,
    );
}

/// A class overriding a virtual function of a base instantiated from a
/// partial specialization shares that base's vtable pointer. bindgen cannot
/// read the base's members, so the bytes in front of the class's own are
/// opaque. An explicit specialization bindgen reads, and shares already.
#[test]
fn test_layout_partially_specialized_polymorphic_base_shares_its_vtable_pointer() {
    let hdr = indoc! {"
        #include <cstdint>
        template <class T> struct lt_P {};
        template <class T> struct lt_P<T*> { virtual ~lt_P() {} virtual void take(T*) = 0; };
        struct lt_D : lt_P<int32_t*> {
            lt_D() {}
            void take(int32_t*) override {}
            int32_t get() const { return 7; }
        };
        template <class T> struct lt_R {};
        template <> struct lt_R<int32_t*> { virtual ~lt_R() {} virtual void take(int32_t*) = 0; };
        struct lt_X : lt_R<int32_t*> {
            lt_X() {}
            void take(int32_t*) override {}
            int32_t get() const { return 8; }
        };
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::lt_D::new().within_unique_ptr().get(), 7);
            assert_eq!(ffi::lt_X::new().within_unique_ptr().get(), 8);
        },
        &["lt_D", "lt_X"],
        &[],
    );
}

/// The same where the partial specialization is polymorphic through a base of
/// its own, named outright or through a template parameter.
#[test]
fn test_layout_partially_specialized_base_polymorphic_through_its_base() {
    let hdr = indoc! {"
        #include <cstdint>
        struct lt_I { virtual ~lt_I() {} };
        template <class T> struct lt_P {};
        template <class T> struct lt_P<T*> : lt_I {};
        template <class T, class B> struct lt_Q {};
        template <class T, class B> struct lt_Q<T*, B> : B {};
        struct lt_D : lt_P<int32_t*> {
            lt_D() {}
            virtual int32_t get() const { return 7; }
        };
        struct lt_E : lt_Q<int32_t*, lt_I> {
            lt_E() {}
            virtual int32_t get() const { return 8; }
        };
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::lt_D::new().within_unique_ptr().get(), 7);
            assert_eq!(ffi::lt_E::new().within_unique_ptr().get(), 8);
        },
        &["lt_D", "lt_E"],
        &[],
    );
}

/// A partially specialized base with no virtual function leaves the class a
/// vtable pointer of its own, which the opaque bytes hold as well, and a
/// member after either stays where C++ puts it.
#[test]
fn test_layout_partially_specialized_base_keeps_the_class_vtable_pointer() {
    let hdr = indoc! {"
        #include <cstdint>
        template <class T> struct lt_P {};
        template <class T> struct lt_P<T*> { T* p = nullptr; };
        template <class T> struct lt_Q {};
        template <class T> struct lt_Q<T*> { virtual ~lt_Q() {} int64_t q = 0; };
        struct lt_D : lt_P<int32_t*> {
            lt_D() {}
            virtual ~lt_D() {}
            virtual int32_t get() const { return 7; }
        };
        struct lt_E : lt_Q<int32_t*> {
            lt_E() {}
            virtual int64_t get() const { return r; }
            int64_t r = 8;
        };
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::lt_D::new().within_unique_ptr().get(), 7);
            assert_eq!(ffi::lt_E::new().within_unique_ptr().get(), 8);
        },
        &["lt_D", "lt_E"],
        &[],
    );
}

/// Such a class is polymorphic, so it has no by-value form, whichever base
/// supplies its vtable pointer.
#[test]
fn test_layout_partially_specialized_polymorphic_base_is_refused_by_value() {
    let hdr = indoc! {"
        #include <cstdint>
        template <class T> struct lt_P {};
        template <class T> struct lt_P<T*> { virtual ~lt_P() {} virtual void take(T*) = 0; };
        struct lt_D : lt_P<int32_t*> { lt_D() {} void take(int32_t*) override {} };
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {
            let _ = ffi::lt_D::new();
        },
        &[],
        &["lt_D"],
        "Type lt_D could not be POD because it has virtual functions.",
    );
}

/// The same where the vtable pointer is the class's own and a member follows.
#[test]
fn test_layout_partially_specialized_base_with_own_vtable_pointer_is_refused_by_value() {
    let hdr = indoc! {"
        #include <cstdint>
        template <class T> struct lt_P {};
        template <class T> struct lt_P<T*> { T* p = nullptr; };
        struct lt_D : lt_P<int32_t*> { lt_D() {} virtual ~lt_D() {} int64_t r = 8; };
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {
            let _ = ffi::lt_D::new();
        },
        &[],
        &["lt_D"],
        "Type lt_D could not be POD because it has virtual functions.",
    );
}

/// Packing lowers the class's alignment below a pointer's, an alignment on a
/// packed class raises it again, and an empty base bindgen cannot see into
/// may come first; the bytes in front of the class's members follow each.
/// The alignment pads the class, which cl.exe warns of.
#[test]
fn test_layout_partially_specialized_base_packed_or_after_an_empty_base() {
    let hdr = indoc! {"
        #include <cstdint>
        template <class T> struct lt_P {};
        #pragma pack(push, 2)
        template <class T> struct lt_P<T*> { virtual ~lt_P() {} virtual int32_t get() const { return 1; } };
        struct lt_D : lt_P<int32_t*> { lt_D() {} int32_t get() const override { return 7; } };
        #pragma pack(pop)
        template <class T> struct lt_Q {};
        template <class T> struct lt_Q<T*> { virtual ~lt_Q() {} virtual int32_t get() const { return 1; } };
        template <int> struct lt_E {};
        struct lt_X : lt_E<0>, lt_Q<int32_t*> { lt_X() {} int32_t get() const override { return 8; } };
        #pragma pack(push, 1)
        struct alignas(4) lt_Y : lt_Q<char*> {
            lt_Y() {}
            int32_t get() const override { return b; }
            char a = 0;
            short b = 9;
        };
        struct alignas(8) lt_Z : lt_Q<short*> {
            lt_Z() {}
            int32_t get() const override { return 10; }
        };
        #pragma pack(pop)
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::lt_D::new().within_unique_ptr().get(), 7);
            assert_eq!(ffi::lt_X::new().within_unique_ptr().get(), 8);
            assert_eq!(ffi::lt_Y::new().within_unique_ptr().get(), 9);
            assert_eq!(ffi::lt_Z::new().within_unique_ptr().get(), 10);
        },
        directives_from_lists(&["lt_D", "lt_X", "lt_Y", "lt_Z"], &[], None),
        make_msvc_warning_scope(&[4324]),
        None,
        None,
    );
}
