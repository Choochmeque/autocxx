// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Integer constants `#define`d by the headers.

use autocxx_integration_tests::run_test;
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
