// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Integer constants `#define`d by the headers.

use crate::builder_modifiers::make_conforming_msvc_adder;
use crate::code_checkers::make_string_absence_finder;
use autocxx_integration_tests::{directives_from_lists, run_test, run_test_ex};
use indoc::indoc;
use quote::quote;

/// A literal above the largest signed 64-bit integer is a `u64`, whatever
/// base it is written in and with digit separators too; one within it keeps
/// the type its value gives it.
#[test]
fn test_macro_literals_beyond_i64_are_u64() {
    let hdr = indoc! {"
        #define MC_ALL_ONES 0xffffffffffffffffULL
        #define MC_TOP_BIT (0x8000000000000000ull)
        #define MC_DECIMAL 18446744073709551615u
        #define MC_OCTAL 01000000000000000000000
        #define MC_LARGEST_SIGNED 9223372036854775807
        #define MC_SMALL 5u
        #define MC_SEPARATED 0xffff'ffff'ffff'ffffULL
        #define MC_BINARY 0b1000000000000000000000000000000000000000000000000000000000000000ULL
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::MC_ALL_ONES, u64::MAX);
            assert_eq!(ffi::MC_TOP_BIT, 1u64 << 63);
            assert_eq!(ffi::MC_DECIMAL, u64::MAX);
            assert_eq!(ffi::MC_OCTAL, 1u64 << 63);
            assert_eq!(ffi::MC_LARGEST_SIGNED, 9_223_372_036_854_775_807u64);
            assert_eq!(ffi::MC_SMALL, 5u32);
            assert_eq!(ffi::MC_SEPARATED, u64::MAX);
            assert_eq!(ffi::MC_BINARY, 1u64 << 63);
        },
        &[
            "MC_ALL_ONES",
            "MC_TOP_BIT",
            "MC_DECIMAL",
            "MC_OCTAL",
            "MC_LARGEST_SIGNED",
            "MC_SMALL",
            "MC_SEPARATED",
            "MC_BINARY",
        ],
        &[],
    );
}

/// An expression has the value and the type C++ gives it: the literals' types
/// come from their suffix, base and value ([lex.icon]) and the usual
/// arithmetic conversions do the rest ([expr.arith.conv]). C++ evaluates each
/// of them here too.
#[test]
fn test_macro_integer_expressions_have_their_cpp_values() {
    let hdr = indoc! {"
        #define ME_TOP_BIT (1ULL << 63)
        #define ME_ALL_ONES (~0ULL)
        #define ME_ULONG_MAX (9223372036854775807ULL * 2ULL + 1ULL)
        #define ME_ALIAS ME_ALL_ONES
        #define ME_HALF (ME_ALL_ONES / 2)
        #define ME_SHIFTED (ME_ALL_ONES >> 60)
        #define ME_REMAINDER (ME_ALL_ONES % 10)
        #define ME_SEPARATED (0xffff'ffff'ffff'0000 | 0xffff)
        #define ME_UNSIGNED (~0U)
        #define ME_UNSIGNED_WRAPS (0xffffffff + 1)
        #define ME_DECIMAL_IS_WIDE (4294967295 + 1)
        #define ME_UNSIGNED_LONG (~0UL)
        #define ME_NEGATIVE (-7 / 2)
        #define ME_LOWEST (-2147483647 - 1)
        #define ME_SIGN_BIT (1 << 31)
        #define ME_LOWEST_LONG (-9223372036854775807LL - 1)
        inline unsigned long long me_top_bit() { return ME_TOP_BIT; }
        inline unsigned long long me_all_ones() { return ME_ALL_ONES; }
        inline unsigned long long me_ulong_max() { return ME_ULONG_MAX; }
        inline unsigned long long me_alias() { return ME_ALIAS; }
        inline unsigned long long me_half() { return ME_HALF; }
        inline unsigned long long me_shifted() { return ME_SHIFTED; }
        inline unsigned long long me_remainder() { return ME_REMAINDER; }
        inline unsigned long long me_separated() { return ME_SEPARATED; }
        inline unsigned long long me_unsigned() { return ME_UNSIGNED; }
        inline unsigned long long me_unsigned_wraps() { return ME_UNSIGNED_WRAPS; }
        inline unsigned long long me_unsigned_long() { return ME_UNSIGNED_LONG; }
        inline long long me_decimal_is_wide() { return ME_DECIMAL_IS_WIDE; }
        inline long long me_negative() { return ME_NEGATIVE; }
        inline long long me_lowest() { return ME_LOWEST; }
        inline long long me_sign_bit() { return ME_SIGN_BIT; }
        inline long long me_lowest_long() { return ME_LOWEST_LONG; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let top_bit: u64 = ffi::ME_TOP_BIT;
            assert_eq!(top_bit, 1u64 << 63);
            assert_eq!(top_bit, u64::from(ffi::me_top_bit()));
            let all_ones: u64 = ffi::ME_ALL_ONES;
            assert_eq!(all_ones, u64::MAX);
            assert_eq!(all_ones, u64::from(ffi::me_all_ones()));
            let ulong_max: u64 = ffi::ME_ULONG_MAX;
            assert_eq!(ulong_max, u64::from(ffi::me_ulong_max()));
            let alias: u64 = ffi::ME_ALIAS;
            assert_eq!(alias, u64::from(ffi::me_alias()));
            let separated: u64 = ffi::ME_SEPARATED;
            assert_eq!(separated, u64::from(ffi::me_separated()));
            assert_eq!(ffi::ME_HALF as u64, u64::from(ffi::me_half()));
            assert_eq!(ffi::ME_SHIFTED as u64, u64::from(ffi::me_shifted()));
            assert_eq!(ffi::ME_REMAINDER as u64, u64::from(ffi::me_remainder()));
            let unsigned: u32 = ffi::ME_UNSIGNED;
            assert_eq!(unsigned, u32::MAX);
            assert_eq!(u64::from(unsigned), u64::from(ffi::me_unsigned()));
            assert_eq!(ffi::ME_UNSIGNED_WRAPS as u64, u64::from(ffi::me_unsigned_wraps()));
            assert_eq!(ffi::ME_UNSIGNED_LONG as u64, u64::from(ffi::me_unsigned_long()));
            assert_eq!(ffi::ME_DECIMAL_IS_WIDE, 4_294_967_296u64);
            assert_eq!(ffi::ME_DECIMAL_IS_WIDE as i64, i64::from(ffi::me_decimal_is_wide()));
            assert_eq!(ffi::ME_NEGATIVE as i64, i64::from(ffi::me_negative()));
            assert_eq!(ffi::ME_LOWEST as i64, i64::from(ffi::me_lowest()));
            assert_eq!(ffi::ME_SIGN_BIT as i64, i64::from(ffi::me_sign_bit()));
            assert_eq!(ffi::ME_LOWEST_LONG as i64, i64::from(ffi::me_lowest_long()));
        },
        directives_from_lists(
            &[
                "ME_TOP_BIT",
                "ME_ALL_ONES",
                "ME_ULONG_MAX",
                "ME_ALIAS",
                "ME_HALF",
                "ME_SHIFTED",
                "ME_REMAINDER",
                "ME_SEPARATED",
                "ME_UNSIGNED",
                "ME_UNSIGNED_WRAPS",
                "ME_DECIMAL_IS_WIDE",
                "ME_UNSIGNED_LONG",
                "ME_NEGATIVE",
                "ME_LOWEST",
                "ME_SIGN_BIT",
                "ME_LOWEST_LONG",
                "me_top_bit",
                "me_all_ones",
                "me_ulong_max",
                "me_alias",
                "me_half",
                "me_shifted",
                "me_remainder",
                "me_separated",
                "me_unsigned",
                "me_unsigned_wraps",
                "me_unsigned_long",
                "me_decimal_is_wide",
                "me_negative",
                "me_lowest",
                "me_sign_bit",
                "me_lowest_long",
            ],
            &[],
            None,
        ),
        make_conforming_msvc_adder(),
        None,
        None,
    );
}

/// C++ has no value for an integer divided by zero, which is an error only
/// where the macro is used.
#[test]
fn test_macro_dividing_by_zero_has_no_constant() {
    let hdr = indoc! {"
        #define MZ_ZERO 0
        #define MZ_DIVIDED (1 / MZ_ZERO)
        #define MZ_REMAINDER (1 % MZ_ZERO)
        #define MZ_AFTER 3
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::MZ_ZERO, 0);
            assert_eq!(ffi::MZ_AFTER, 3);
        },
        &["MZ_ZERO", "MZ_AFTER"],
        &[],
    );
}

/// `%` takes no floating-point operand ([expr.mul]/2), so a macro using it on
/// one has no value.
#[test]
fn test_macro_with_a_floating_point_remainder_has_no_constant() {
    let hdr = indoc! {"
        #define MF_QUOTIENT (5.5 / 2)
        #define MF_REMAINDER (5.5 % 2)
        #define MF_DIVISOR (5 % 2.0)
        #define MF_INTEGER (5 % 2)
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::MF_QUOTIENT, 2.75);
            assert_eq!(ffi::MF_INTEGER, 1);
        },
        quote! { generate_all!() },
        None,
        Some(make_string_absence_finder(vec![
            "MF_REMAINDER".to_string(),
            "MF_DIVISOR".to_string(),
        ])),
        None,
    );
}
