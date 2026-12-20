// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Functions with internal linkage: `static` at namespace scope, or declared
//! in an anonymous namespace. Each is called through a wrapper in the
//! generated C++ file, which includes the header and so has its own copy.

use crate::code_checkers::{make_string_finder, CppMatcher};
use autocxx_integration_tests::{do_run_test_manual, run_test, run_test_ex};
use indoc::indoc;
use proc_macro2::Span;
use quote::quote;
use syn::Token;

#[test]
fn test_static_function() {
    let hdr = indoc! {"
        #include <cstdint>
        static int32_t add(int32_t a, int32_t b) { return a + b; }
    "};
    let cxx = indoc! {"
        int32_t add_in_the_cc_file() { return add(2, 3); }
    "};
    // `static` too, so that each file including the generated header calls
    // its own copy.
    run_test_ex(
        cxx,
        hdr,
        quote! { assert_eq!(ffi::add(2, 3), 5); },
        quote! { generate!("add") },
        None,
        Some(Box::new(CppMatcher::new(
            &["static inline int32_t add_autocxx_wrapper"],
            &[],
        ))),
        None,
    );
}

#[test]
fn test_static_inline_function() {
    let hdr = indoc! {"
        #include <cstdint>
        static inline int32_t twice(int32_t a) { return a * 2; }
    "};
    run_test(
        "",
        hdr,
        quote! { assert_eq!(ffi::twice(4), 8); },
        &["twice"],
        &[],
    );
}

/// The counter is the generated file's: each call through the wrapper reaches
/// the same copy of the function, and C++ in another file counts with its own.
#[test]
fn test_static_inline_function_with_local_static() {
    let hdr = indoc! {"
        #include <cstdint>
        static inline int32_t next() {
            static int32_t counter = 0;
            return ++counter;
        }
        int32_t next_in_the_cc_file();
    "};
    let cxx = indoc! {"
        int32_t next_in_the_cc_file() { return next(); }
    "};
    let rs = quote! {
        assert_eq!(ffi::next(), 1);
        assert_eq!(ffi::next(), 2);
        assert_eq!(ffi::next_in_the_cc_file(), 1);
        assert_eq!(ffi::next(), 3);
    };
    run_test(cxx, hdr, rs, &["next", "next_in_the_cc_file"], &[]);
}

/// The constant read is the generated file's copy of it, at another address
/// than the copy C++ in another file reads.
#[test]
fn test_static_function_reading_a_header_constant() {
    let hdr = indoc! {"
        #include <cstdint>
        const int32_t BASE = 40;
        static int32_t from_base(int32_t a) { return BASE + a; }
        static bool is_this_files_base(const int32_t* base) { return base == &BASE; }
        const int32_t* base_in_the_cc_file();
    "};
    let cxx = indoc! {"
        const int32_t* base_in_the_cc_file() { return &BASE; }
        bool from_base_in_the_cc_file() { return is_this_files_base(&BASE) && from_base(2) == 42; }
    "};
    let rs = quote! {
        assert_eq!(ffi::from_base(2), 42);
        assert!(!unsafe { ffi::is_this_files_base(ffi::base_in_the_cc_file()) });
    };
    run_test(
        cxx,
        hdr,
        rs,
        &["from_base", "is_this_files_base", "base_in_the_cc_file"],
        &[],
    );
}

#[test]
fn test_static_function_in_a_namespace() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace outer {
        namespace inner {
        static int32_t square(int32_t a) { return a * a; }
        }
        }
    "};
    let cxx = indoc! {"
        int32_t square_in_the_cc_file() { return outer::inner::square(2); }
    "};
    run_test(
        cxx,
        hdr,
        quote! { assert_eq!(ffi::outer::inner::square(7), 49); },
        &["outer::inner::square"],
        &[],
    );
}

#[test]
fn test_static_function_overloads() {
    let hdr = indoc! {"
        #include <cstdint>
        static int32_t pick(int32_t a) { return a; }
        static int32_t pick(int32_t a, int32_t b) { return a + b; }
    "};
    let cxx = indoc! {"
        int32_t pick_in_the_cc_file() { return pick(1) + pick(1, 2); }
    "};
    let rs = quote! {
        assert_eq!(ffi::pick(1), 1);
        assert_eq!(ffi::pick1(1, 2), 3);
    };
    run_test(cxx, hdr, rs, &["pick"], &[]);
}

#[test]
fn test_static_function_by_reference_and_by_value() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <string>
        struct Thing {
            int32_t v;
        };
        static int32_t read_ref(const Thing& t) { return t.v; }
        static void write_ref(Thing& t, int32_t v) { t.v = v; }
        static Thing make_thing(int32_t v) { return Thing{v}; }
        static uint32_t length(std::string s) { return static_cast<uint32_t>(s.size()); }
    "};
    let cxx = indoc! {"
        uint32_t things_in_the_cc_file() {
            Thing t = make_thing(1);
            write_ref(t, 2);
            return static_cast<uint32_t>(read_ref(t)) + length(\"ab\");
        }
    "};
    let rs = quote! {
        let mut t = ffi::make_thing(3);
        assert_eq!(ffi::read_ref(&t), 3);
        ffi::write_ref(std::pin::Pin::new(&mut t), 9);
        assert_eq!(t.v, 9);
        assert_eq!(ffi::length(ffi::make_string("four")), 4);
    };
    run_test(
        cxx,
        hdr,
        rs,
        &["read_ref", "write_ref", "make_thing", "length"],
        &["Thing"],
    );
}

#[test]
fn test_static_function_noexcept() {
    let hdr = indoc! {"
        #include <cstdint>
        static int32_t quiet(int32_t a) noexcept { return a + 1; }
    "};
    let cxx = indoc! {"
        int32_t quiet_in_the_cc_file() { return quiet(1); }
    "};
    run_test(
        cxx,
        hdr,
        quote! { assert_eq!(ffi::quiet(1), 2); },
        &["quiet"],
        &[],
    );
}

#[test]
fn test_static_function_throwing() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <stdexcept>
        static int32_t checked(int32_t a) {
            if (a < 0) {
                throw std::runtime_error(\"negative\");
            }
            return a;
        }
    "};
    let cxx = indoc! {"
        int32_t checked_in_the_cc_file() { return checked(1); }
    "};
    let rs = quote! {
        assert!(matches!(ffi::checked(2), Ok(2)));
        assert!(ffi::checked(-1).is_err());
    };
    run_test_ex(
        cxx,
        hdr,
        rs,
        quote! {
            generate!("checked")
            throws!("checked")
        },
        None,
        None,
        None,
    );
}

/// One in an anonymous namespace is turned down, an operator included, with a
/// note saying why. The rest of the header is unaffected.
#[test]
fn test_function_in_an_anonymous_namespace_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace {
        int32_t hidden(int32_t a) { return a + 10; }
        }
        namespace outer {
        namespace {
        int32_t hidden_too(int32_t a) { return a + 20; }
        }
        }
        inline int32_t visible(int32_t a) { return hidden(a) + outer::hidden_too(a); }
        struct Value {
            int32_t n;
        };
        namespace {
        bool operator==(const Value& a, const Value& b) { return a.n == b.n; }
        }
        inline bool same(const Value& a, const Value& b) { return a == b; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! { assert_eq!(ffi::visible(1), 32); },
        quote! { generate_all!() },
        None,
        Some(make_string_finder(vec![
            "hidden is declared in an anonymous namespace".to_string(),
            "hidden_too is declared in an anonymous namespace".to_string(),
        ])),
        None,
    );
}

/// Each `include_cpp!` block's generated file has its own copy of the
/// function, and so of its local static.
#[test]
fn test_static_inline_function_has_a_copy_per_block() {
    let hexathorpe = Token![#](Span::call_site());
    let rs = quote! {
        use autocxx::prelude::*;
        include_cpp! {
            #hexathorpe include "input.h"
            name!(ffi2)
            safety!(unsafe_ffi)
            generate!("next")
        }
        include_cpp! {
            #hexathorpe include "input.h"
            safety!(unsafe_ffi)
            generate!("next")
        }
        fn main() {
            assert_eq!(ffi::next(), 1);
            assert_eq!(ffi::next(), 2);
            assert_eq!(ffi2::next(), 1);
            assert_eq!(ffi::next(), 3);
        }
    };
    let hdr = indoc! {"
        #include <cstdint>
        static inline int32_t next() {
            static int32_t counter = 0;
            return ++counter;
        }
    "};
    do_run_test_manual("", hdr, rs, None, None).expect("the test passes");
}
