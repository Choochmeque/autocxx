// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The notes standing in for what could not be generated.

use crate::code_checkers::{make_checks, make_string_absence_finder, make_string_finder};
use autocxx_integration_tests::{run_test_ex, run_test_expect_fail_with_errors_ex};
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

/// A form leaving out a defaulted argument of a function refused for a type
/// it depends on is refused for the same type, and its note points at the
/// full function's rather than repeating it.
#[test]
fn test_omitted_argument_form_of_refused_function_points_at_it() {
    let hdr = indoc! {"
        #include <cstdint>
        struct om__Inner { int32_t v; };
        typedef om__Inner OmReserved;
        struct OmHolder {
            int32_t take(const OmReserved* r, int32_t extra = 1) const { return r ? extra : 0; }
            int32_t value() const { return 4; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::OmHolder::new().within_unique_ptr().value(), 4);
        },
        quote! { generate!("OmHolder") },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "This form of take, leaving out arguments C++ has defaults for, depends on OmReserved"
                .to_string(),
        ])])),
        None,
    );
}

/// A union with a bitfield member, which bindgen writes as a Rust `union`,
/// is noted under its own name instead of vanishing.
#[test]
fn test_union_with_bitfield_is_noted() {
    let hdr = indoc! {"
        #include <cstdint>
        union rn_Bits {
            uint32_t low : 3;
            uint32_t high : 5;
        };
        inline uint32_t rn_keep(uint32_t x) { return x; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::rn_keep(3), 3);
        },
        quote! { generate_all!() },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "rn_Bits is a union with a bitfield member".to_string(),
            "pub struct rn_Bits".to_string(),
        ])])),
        None,
    );
}

/// A directive naming a union with a bitfield member hears why nothing was
/// generated for it.
#[test]
fn test_generate_of_union_with_bitfield_says_why() {
    let hdr = indoc! {"
        #include <cstdint>
        union rn_Packed {
            uint32_t low : 3;
            uint32_t high : 5;
        };
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! { generate!("rn_Packed") },
        None,
        &[
            "UnionWithBitfield",
            "rn_Packed is a union with a bitfield member",
        ],
    );
}

/// A constant hiding a union with a bitfield member of the same name keeps
/// the name: the union's note is the one which yields.
#[test]
fn test_constant_beside_union_with_bitfield_keeps_its_name() {
    let hdr = indoc! {"
        #include <cstdint>
        union rn_Shared {
            uint32_t low : 3;
        };
        constexpr uint32_t rn_Shared = 7;
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::rn_Shared, 7);
        },
        quote! { generate!("rn_Shared") },
        None,
        None,
        None,
    );
}

/// A union with a bitfield member nested in a class is found by the name C++
/// gives it.
#[test]
fn test_generate_of_nested_union_with_bitfield_says_why() {
    let hdr = indoc! {"
        #include <cstdint>
        struct rn_Holder {
            union Bits {
                uint32_t low : 3;
                uint32_t high : 5;
            };
            uint32_t value;
        };
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! { generate!("rn_Holder::Bits") },
        None,
        &[
            "UnionWithBitfield",
            "rn_Holder::Bits is a union with a bitfield member",
        ],
    );
}

/// A `generate!` naming a declaration bindgen skips without a word is told
/// which declarations those are, rather than only that the name may be
/// mis-spelled.
#[test]
fn test_generate_of_unreported_declaration_names_the_kinds() {
    let hdr = indoc! {"
        #include <cstdint>
        struct rn_Friendly {
            uint32_t v;
            friend uint32_t rn_peek(const rn_Friendly& f) { return f.v; }
        };
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! { generate!("rn_peek") },
        None,
        &[
            "DidNotGenerateAnything(\"rn_peek\")",
            "a friend function defined only inside its class",
            "a function-like macro",
        ],
    );
}

/// The stub for a nested type names the C++ type it stands for, which is not
/// the flattened name the stub goes under.
#[test]
fn test_nested_type_note_names_the_cpp_type() {
    let hdr = indoc! {"
        #include <cstdint>
        struct rn_Outer {
            struct Abstract {
                virtual ~Abstract() {}
                virtual uint32_t get() const = 0;
            };
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {},
        quote! { generate_all!() },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            " C++: `rn_Outer::Abstract`, noted as `rn_Outer_Abstract`.".to_string(),
        ])])),
        None,
    );
}

/// The stub for a refused overload, numbered after the first, names the C++
/// function it stands for.
#[test]
fn test_numbered_overload_note_names_the_cpp_function() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace rn_ns {
            inline uint32_t rn_over(uint32_t x) { return x; }
            inline void rn_over(volatile uint32_t** p) { (void)p; }
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::rn_ns::rn_over(2), 2);
        },
        quote! { generate_ns!("rn_ns") },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            " C++: `rn_ns::rn_over`, noted as `rn_over1`.".to_string(),
        ])])),
        None,
    );
}

/// A stub under the C++ name itself carries no second line. The standard
/// library's own overloaded internals are numbered and carry one, so the
/// check names the stub.
#[test]
fn test_note_under_the_cpp_name_adds_nothing() {
    let hdr = indoc! {"
        #include <cstdint>
        inline void rn_take(volatile uint32_t** p) { (void)p; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {},
        quote! { generate_all!() },
        None,
        Some(make_checks(vec![
            make_string_finder(vec!["autocxx bindings couldn't be generated".to_string()]),
            make_string_absence_finder(vec![" C++: `rn_take".to_string()]),
        ])),
        None,
    );
}
