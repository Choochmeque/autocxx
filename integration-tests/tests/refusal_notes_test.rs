// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The notes standing in for what could not be generated.

use crate::code_checkers::{make_checks, make_string_absence_finder, make_string_finder};
use autocxx_integration_tests::run_test_ex;
use indoc::indoc;
use quote::quote;

/// A reference return the lifetime of which cannot be worked out is noted
/// under the C++ name a directive would use, and the note names the
/// directive which settles it.
#[test]
fn test_lifetime_note_names_the_directive() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace ln_ns {
            struct Notes {
                const int32_t& pick(const int32_t& a, const int32_t& b) const { return a < b ? a : b; }
                int32_t value() const { return 1; }
            };
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::ln_ns::Notes::new().within_unique_ptr().value(), 1);
        },
        quote! { generate!("ln_ns::Notes") },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "Function ln_ns::Notes::pick has a reference return value".to_string(),
            "returns_borrow_from!(".to_string(),
        ])])),
        None,
    );
}

/// The note for a member function template cites no upstream pull request as
/// if it were an issue.
#[test]
fn test_member_function_template_note_cites_nothing() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Tmpl {
            template <typename T> T same(T t) const { return t; }
            int32_t value() const { return 2; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::Tmpl::new().within_unique_ptr().value(), 2);
        },
        quote! { generate!("Tmpl") },
        None,
        Some(make_checks(vec![
            make_string_finder(vec!["This is a member function template".to_string()]),
            make_string_absence_finder(vec!["issues/109".to_string()]),
        ])),
        None,
    );
}

/// The note for a type bindgen could not name points at the book instead of
/// listing every cause.
#[test]
fn test_opaque_blob_note_points_at_the_book() {
    let hdr = indoc! {"
        #include <cstdint>
        template <int N> struct BlobBuf { char b[N]; };
        struct BlobHolder {
            void take(const BlobBuf<16>&) const {}
            int32_t value() const { return 3; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::BlobHolder::new().within_unique_ptr().value(), 3);
        },
        quote! { generate!("BlobHolder") },
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "replaced it with an opaque blob of bytes".to_string(),
                "https://autocxx.dev/cpp_types.html#types-bindgen-cannot-name".to_string(),
            ]),
            make_string_absence_finder(vec!["Buffer<16>".to_string()]),
        ])),
        None,
    );
}
