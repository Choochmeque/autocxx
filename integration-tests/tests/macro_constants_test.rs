// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Constants `#define`d by the headers.

use crate::builder_modifiers::{make_clang_arg_adder, make_conforming_msvc_adder};
use crate::code_checkers::make_string_absence_finder;
use autocxx_integration_tests::{
    directives_from_lists, run_test, run_test_ex, CodeCheckerFns, TestError,
};
use indoc::indoc;
use quote::{quote, ToTokens};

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

/// A macro defined again after `#undef` takes its last definition, the one
/// code after the headers sees ([cpp.scope]), with the type of that one's
/// value: a string in place of a number, a negative number in place of one
/// only a `u64` holds and the reverse. A macro naming another is read with
/// that one's last definition, though it is written before it.
///
/// `MR_B`, repeated word for word, and `MR_S`, defined again in a skipped
/// `#if` block, are pins: their first value was and is the right one.
#[test]
fn test_macro_defined_again_takes_its_last_definition() {
    let hdr = indoc! {"
        #define MR_A 1
        #undef MR_A
        #define MR_A -1
        #define MR_B 2
        #define MR_B 2
        #define MR_E 5
        #undef MR_E
        #define MR_E \"five\"
        #define MR_G 7
        #define MR_H (MR_G + 1)
        #undef MR_G
        #define MR_G 70
        #define MR_S 1
        #if 0
        #undef MR_S
        #define MR_S 2
        #endif
        #define MR_U 0xffffffffffffffffULL
        #undef MR_U
        #define MR_U -1
        #define MR_V -1
        #undef MR_V
        #define MR_V 0xffffffffffffffffULL
    "};
    run_test(
        "",
        hdr,
        quote! {
            let a: i32 = ffi::MR_A;
            assert_eq!(a, -1);
            assert_eq!(ffi::MR_B, 2);
            assert_eq!(ffi::MR_E, b"five\0");
            assert_eq!(ffi::MR_G, 70);
            assert_eq!(ffi::MR_H, 71);
            assert_eq!(ffi::MR_S, 1);
            let u: i32 = ffi::MR_U;
            assert_eq!(u, -1);
            let v: u64 = ffi::MR_V;
            assert_eq!(v, u64::MAX);
        },
        &[
            "MR_A", "MR_B", "MR_E", "MR_G", "MR_H", "MR_S", "MR_U", "MR_V",
        ],
        &[],
    );
}

/// A macro another names is replaced by its tokens, not by its value
/// ([cpp.rescan]/1): `(MR_SUM * 3)` is `(1 + 2 * 3)`. The order the two are
/// defined in does not matter, as neither is expanded before it is used.
#[test]
fn test_macro_naming_another_is_expanded_token_by_token() {
    let hdr = indoc! {"
        #define MR_SUM 1 + 2
        #define MR_AFTER (MR_SUM * 3)
        #define MR_BEFORE (MR_LATER * 3)
        #define MR_LATER 1 + 2
        #define MR_ALIAS MR_FOUR
        #define MR_FOUR 4
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::MR_SUM, 3);
            assert_eq!(ffi::MR_AFTER, 7);
            assert_eq!(ffi::MR_BEFORE, 7);
            assert_eq!(ffi::MR_ALIAS, 4);
        },
        &["MR_SUM", "MR_AFTER", "MR_BEFORE", "MR_ALIAS"],
        &[],
    );
}

/// Insists these strings are in the generated Rust in this order.
struct InOrder(&'static [&'static str]);

impl CodeCheckerFns for InOrder {
    fn check_rust(&self, rs: syn::File) -> Result<(), TestError> {
        let rust = rs.to_token_stream().to_string();
        let mut rest = rust.as_str();
        for text in self.0 {
            let Some((_, after)) = rest.split_once(text) else {
                return Err(TestError::RsCodeExaminationFail(format!(
                    "'{text}' is missing or out of order"
                )));
            };
            rest = after;
        }
        Ok(())
    }
}

/// The constants come before the declarations, in the order the macros are
/// first defined.
#[test]
fn test_macro_constants_precede_the_declarations() {
    let hdr = indoc! {"
        #define MR_FIRST 1
        #undef MR_FIRST
        struct mr_Middle { int f; };
        #define MR_SECOND 2
        #define MR_FIRST 3
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::MR_FIRST, 3);
            assert_eq!(ffi::MR_SECOND, 2);
        },
        quote! { generate_all!() },
        None,
        Some(Box::new(InOrder(&[
            "const MR_FIRST",
            "const MR_SECOND",
            "struct mr_Middle",
        ]))),
        None,
    );
}

/// Floating-point macros naming others, one of them not a number, which
/// equals nothing, itself included.
#[test]
fn test_floating_point_macros_naming_others() {
    let hdr = indoc! {"
        #define MR_HALF (MR_WHOLE / 2.0)
        #define MR_WHOLE 3.0
        #define MR_NAN (0.0 / 0.0)
        #define MR_NAN_TOO (MR_NAN + 1.0)
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::MR_HALF, 1.5);
            assert!(ffi::MR_NAN.is_nan());
            assert!(ffi::MR_NAN_TOO.is_nan());
        },
        &["MR_HALF", "MR_NAN", "MR_NAN_TOO"],
        &[],
    );
}

/// A macro taking arguments gives no constant, also where it replaces a
/// definition which would. `MR_R`, which replaces a macro taking arguments,
/// is a pin: it always gave its constant.
#[test]
fn test_macro_defined_again_with_or_without_arguments() {
    let hdr = indoc! {"
        #define MR_F 6
        #undef MR_F
        #define MR_F(x) (x)
        #define MR_R(x) (x)
        #undef MR_R
        #define MR_R 9
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::MR_R, 9);
        },
        quote! { generate_all!() },
        None,
        Some(make_string_absence_finder(vec!["MR_F".to_string()])),
        None,
    );
}

/// A pin: the parser does not see `#undef`, so a macro undefined and not
/// defined again keeps its last definition, for itself and for the macros
/// naming it.
#[test]
fn test_macro_undefined_and_not_defined_again_keeps_its_last_definition() {
    let hdr = indoc! {"
        #define MR_D 4
        #define MR_NAMES_D (MR_D + 1)
        #define MR_NAMES_Z MR_Z
        #define MR_Z 6
        #undef MR_D
        #undef MR_Z
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::MR_D, 4);
            assert_eq!(ffi::MR_NAMES_D, 5);
            assert_eq!(ffi::MR_NAMES_Z, 6);
        },
        &["MR_D", "MR_NAMES_D", "MR_NAMES_Z"],
        &[],
    );
}

/// A macro may name one the compiler or its command line defines. Those give
/// no constant of their own.
#[test]
fn test_macro_naming_a_predefined_one() {
    let hdr = indoc! {"
        #define MP_LARGEST __INT_MAX__
        #define MP_GIVEN_TWICE (MP_GIVEN * 2)
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::MP_LARGEST as i64, i64::from(i32::MAX));
            assert_eq!(ffi::MP_GIVEN_TWICE, 42);
        },
        quote! { generate_all!() },
        make_clang_arg_adder(&["-DMP_GIVEN=21"]),
        Some(make_string_absence_finder(vec![
            "__INT_MAX__".to_string(),
            "MP_GIVEN :".to_string(),
        ])),
        None,
    );
}

/// The limits of the standard headers, some of which end up defined as one of
/// the compiler's own macros, have their values and types.
#[test]
fn test_limits_macros_have_their_values() {
    let hdr = indoc! {"
        #include <climits>
        #include <cstdint>
        inline unsigned long ml_ulong_max() { return ULONG_MAX; }
        inline long ml_long_max() { return LONG_MAX; }
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::INT_MAX as i64, i64::from(i32::MAX));
            assert_eq!(ffi::INT_MIN as i64, i64::from(i32::MIN));
            let uint_max: u32 = ffi::UINT_MAX;
            assert_eq!(uint_max, u32::MAX);
            assert_eq!(ffi::ULONG_MAX as u64, u64::from(ffi::ml_ulong_max().0));
            assert_eq!(ffi::LONG_MAX as i64, i64::from(ffi::ml_long_max().0));
            let ullong_max: u64 = ffi::ULLONG_MAX;
            assert_eq!(ullong_max, u64::MAX);
        },
        &[
            "INT_MAX",
            "INT_MIN",
            "UINT_MAX",
            "ULONG_MAX",
            "LONG_MAX",
            "ULLONG_MAX",
            "ml_ulong_max",
            "ml_long_max",
        ],
        &[],
    );
}

/// A pin: an expansion longer than 16384 tokens, here that of `ML_D14`, stands
/// as the value it has, as if it were parenthesized. C++ gives `ML_MIXED` the
/// value 16383, as only the last 1 of `ML_D14` is multiplied by 0. Here it is
/// 0, so `ML_INVERSE` has no constant.
#[test]
fn test_macro_of_a_very_long_expansion_stands_as_its_value() {
    let mut hdr = String::from("#define ML_D0 1\n");
    for step in 1..15 {
        let before = step - 1;
        hdr.push_str(&format!("#define ML_D{step} ML_D{before} + ML_D{before}\n"));
    }
    hdr.push_str(indoc! {"
        #define ML_SUM 1 + 2
        #define ML_VALUE ML_SUM * 3
        #define ML_MIXED (ML_D14 * 0 + ML_VALUE - 7)
        #define ML_INVERSE (1 / ML_MIXED)
    "});
    run_test_ex(
        "",
        &hdr,
        quote! {
            assert_eq!(ffi::ML_D13, 8192);
            assert_eq!(ffi::ML_D14, 16384);
            assert_eq!(ffi::ML_VALUE, 7);
            assert_eq!(ffi::ML_MIXED, 0);
        },
        quote! { generate_all!() },
        None,
        Some(make_string_absence_finder(vec!["ML_INVERSE".to_string()])),
        None,
    );
}
