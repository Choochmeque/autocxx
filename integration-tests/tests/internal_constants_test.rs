// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Variables at namespace scope with internal linkage, and the external
//! linkage cells beside them. A constant whose value the compiler knows is a
//! Rust `const`; any other constant is read through a getter in the generated
//! C++ file, which reads that file's copy.

use crate::code_checkers::{make_string_finder, CppMatcher};
use autocxx_integration_tests::{
    directives_from_lists, do_run_test_manual, run_test, run_test_ex,
    run_test_expect_fail_with_error,
};
use indoc::indoc;
use proc_macro2::Span;
use quote::quote;
use syn::Token;

/// A constant the compiler can evaluate stays a Rust `const`, `static` or not.
#[test]
fn test_static_const_with_known_value_is_a_rust_const() {
    let hdr = indoc! {"
        #include <cstdint>
        static const int32_t KNOWN = 4;
        const int32_t ALSO_KNOWN = 5;
    "};
    let rs = quote! {
        const SUM: i32 = ffi::KNOWN + ffi::ALSO_KNOWN;
        assert_eq!(SUM, 9);
    };
    run_test("", hdr, rs, &["KNOWN", "ALSO_KNOWN"], &[]);
}

const COMPUTED_HDR: &str = indoc! {"
    #include <cstdint>
    inline int32_t compute() { return 7; }
    enum class Mode : int32_t { Off, On };
    inline Mode pick() { return Mode::On; }
    static const int32_t STATIC_COMPUTED = compute();
    const int32_t CONST_COMPUTED = compute() + 1;
    const double RATIO = compute() / 2.0;
    const Mode MODE = pick();
    extern int32_t pointee;
    const int32_t* const POINTER = &pointee;
    namespace outer {
    const int32_t NESTED = compute() * 2;
    }
"};

/// A scalar, enumeration or pointer constant whose value the compiler cannot
/// know is read as a copy, safely: C++ cannot write it.
#[test]
fn test_computed_scalar_constants_are_read_by_getters() {
    let rs = quote! {
        assert_eq!(ffi::STATIC_COMPUTED(), 7);
        assert_eq!(ffi::CONST_COMPUTED(), 8);
        assert!((ffi::RATIO() - 3.5).abs() < f64::EPSILON);
        assert!(ffi::MODE() == ffi::Mode::On);
        assert_eq!(unsafe { *ffi::POINTER() }, 11);
        assert_eq!(ffi::outer::NESTED(), 14);
    };
    // Each getter is `static`, as the constant it reads is.
    run_test_ex(
        "int32_t pointee = 11;",
        COMPUTED_HDR,
        rs,
        directives_from_lists(
            &[
                "STATIC_COMPUTED",
                "CONST_COMPUTED",
                "RATIO",
                "MODE",
                "POINTER",
                "outer::NESTED",
                "Mode",
            ],
            &[],
            None,
        ),
        None,
        Some(Box::new(CppMatcher::new(
            &["static inline ::int32_t STATIC_COMPUTED_autocxx_wrapper"],
            &[],
        ))),
        None,
    );
}

/// A constant of POD class type is read as a copy, which is `unsafe` as for a
/// static data member: C++ may write a `mutable` member of it.
#[test]
fn test_pod_constant_with_internal_linkage_is_read_by_a_getter() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Bob {
            uint32_t a;
        };
        inline Bob make_bob() { return Bob{10}; }
        const Bob BOB = make_bob();
    "};
    let rs = quote! {
        let bob = unsafe { ffi::BOB() };
        assert_eq!(bob.a, 10);
    };
    run_test("", hdr, rs, &["BOB"], &["Bob"]);
}

/// A constant of non-POD type is read through the holder an extern variable
/// of that type is, which refers to the generated file's copy, at another
/// address than the copy C++ in another file sees.
#[test]
fn test_non_pod_constant_with_internal_linkage_is_read_by_a_getter() {
    let hdr = indoc! {"
        #include <string>
        struct Bob {
            std::string a;
            explicit Bob(const char* s) : a(s) {}
            const std::string& get() const { return a; }
        };
        const Bob BOB(\"hello\");
        namespace ns {
        static const Bob OTHER(\"there\");
        }
        const Bob* bob_in_the_cc_file();
    "};
    let cxx = indoc! {"
        const Bob* bob_in_the_cc_file() { return &BOB; }
    "};
    let rs = quote! {
        let bob = ffi::BOB();
        let bob = bob.as_ref().expect("a holder").get();
        assert_ne!(bob, ffi::bob_in_the_cc_file());
        let bob = unsafe { &*bob };
        assert_eq!(bob.get().to_str().expect("UTF-8"), "hello");
        let other = ffi::ns::OTHER();
        let other = unsafe { &*other.as_ref().expect("a holder").get() };
        assert_eq!(other.get().to_str().expect("UTF-8"), "there");
    };
    run_test(
        cxx,
        hdr,
        rs,
        &["BOB", "ns::OTHER", "Bob", "bob_in_the_cc_file"],
        &[],
    );
}

const STAMP_HDR: &str = indoc! {"
    #include <cstdint>
    int32_t next_stamp();
    const int32_t STAMP = next_stamp();
    int32_t stamp_seen_by_the_cc_file();
"};

const STAMP_CXX: &str = indoc! {"
    int32_t next_stamp() {
        static int32_t stamps = 0;
        return ++stamps;
    }
    int32_t stamp_seen_by_the_cc_file() { return STAMP; }
"};

/// Every file including the header runs the initializer for its own copy, so
/// the generated file's copy need not hold what another file's does.
#[test]
fn test_constant_initialized_at_run_time_is_the_generated_files_copy() {
    let rs = quote! {
        assert_ne!(ffi::STAMP(), ffi::stamp_seen_by_the_cc_file());
    };
    run_test(
        STAMP_CXX,
        STAMP_HDR,
        rs,
        &["STAMP", "stamp_seen_by_the_cc_file"],
        &[],
    );
}

/// Each `include_cpp!` block's generated file has its own copy.
#[test]
fn test_constant_has_a_copy_per_block() {
    let hexathorpe = Token![#](Span::call_site());
    let rs = quote! {
        use autocxx::prelude::*;
        include_cpp! {
            #hexathorpe include "input.h"
            name!(ffi2)
            safety!(unsafe_ffi)
            generate!("STAMP")
        }
        include_cpp! {
            #hexathorpe include "input.h"
            safety!(unsafe_ffi)
            generate!("STAMP")
        }
        fn main() {
            assert_eq!(ffi::STAMP(), ffi::STAMP());
            assert_ne!(ffi::STAMP(), ffi2::STAMP());
        }
    };
    do_run_test_manual(STAMP_CXX, STAMP_HDR, rs, None, None).expect("the test passes");
}

/// A mutable one is turned down: a write through the generated file's copy
/// would be seen by no other file.
#[test]
fn test_mutable_variable_with_internal_linkage_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        static int32_t counter = 0;
        inline int32_t next_count() { return ++counter; }
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &["counter"],
        &[],
        "The C++ variable counter has internal linkage and is not `const`",
    );
}

/// One in an anonymous namespace has internal linkage like a `static` one,
/// and is named by the enclosing scope: a computed constant is read by a
/// getter, a mutable one is turned down for the same reason as a `static`
/// one, and the rest of the header is unaffected.
#[test]
fn test_variables_in_an_anonymous_namespace_are_read_by_getters() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Bob {
            explicit Bob(int32_t v) : a(v) {}
            int32_t a;
        };
        inline int32_t compute() { return 3; }
        namespace {
        const Bob HIDDEN_BOB(4);
        const int32_t HIDDEN_COMPUTED = compute();
        int32_t hidden_counter = 0;
        }
        inline int32_t visible() { return HIDDEN_COMPUTED + hidden_counter; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::visible(), 3);
            assert_eq!(ffi::HIDDEN_COMPUTED(), 3);
        },
        quote! { generate_all!() },
        None,
        Some(make_string_finder(vec![
            "The C++ variable hidden_counter has internal linkage and is not `const`".to_string(),
        ])),
        None,
    );
}

/// A variable declared in an `extern "C"` block has a symbol like any other
/// with external linkage, and is re-exported.
#[test]
fn test_extern_c_variable_is_reexported() {
    let cxx = indoc! {"
        extern \"C\" {
        int32_t c_counter = 3;
        const int32_t c_limit = 9;
        }
    "};
    let hdr = indoc! {"
        #include <cstdint>
        extern \"C\" {
        extern int32_t c_counter;
        extern const int32_t c_limit;
        }
    "};
    let rs = quote! {
        assert_eq!(unsafe { ffi::c_counter }, 3);
        assert_eq!(unsafe { ffi::c_limit }, 9);
    };
    run_test(cxx, hdr, rs, &["c_counter", "c_limit"], &[]);
}

/// A function pointer constant is read through the accessor a function
/// pointer variable has, `static` as the constant is.
#[test]
fn test_function_pointer_constant_with_internal_linkage() {
    let hdr = indoc! {"
        #include <cstdint>
        inline int32_t twice(int32_t a) { return a * 2; }
        using Doubler = int32_t (*)(int32_t);
        inline Doubler choose() { return &twice; }
        const Doubler PICK = choose();
    "};
    let rs = quote! {
        let pick = ffi::PICK().expect("a function");
        assert_eq!(unsafe { pick(4) }, 8);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["PICK"], &[], None),
        None,
        Some(Box::new(CppMatcher::new(
            &["static inline void* PICK_autocxx_wrapper"],
            &[],
        ))),
        None,
    );
}

/// A variable the header defines with external linkage is defined in the
/// generated file, which is its one definition while nothing else includes the
/// header: a known value is a Rust `const`, another is reached through its
/// symbol.
#[test]
fn test_extern_constant_defined_in_the_header() {
    let hdr = indoc! {"
        #include <cstdint>
        inline int32_t compute() { return 7; }
        extern const int32_t EXT_KNOWN = 5;
        extern const int32_t EXT_COMPUTED = compute();
        inline const int32_t* ext_computed_here() { return &EXT_COMPUTED; }
    "};
    let rs = quote! {
        assert_eq!(ffi::EXT_KNOWN, 5);
        assert_eq!(unsafe { ffi::EXT_COMPUTED }, 7);
        assert_eq!(
            unsafe { std::ptr::addr_of!(ffi::EXT_COMPUTED) },
            ffi::ext_computed_here()
        );
    };
    run_test(
        "",
        hdr,
        rs,
        &["EXT_KNOWN", "EXT_COMPUTED", "ext_computed_here"],
        &[],
    );
}
