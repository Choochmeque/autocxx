// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! What autocxx does with the attributes C++ writes on declarations.
//!
//! A fixture writes a compiler's own attributes only where that compiler is
//! the one reading it, with a plain declaration of the same signature for the
//! others: GCC and MSVC warn about an attribute they do not know, and the
//! fixtures build with warnings as errors.

use crate::builder_modifiers::{make_cpp17_adder, make_cpp20_adder};
use crate::code_checkers::make_string_finder;
use autocxx_integration_tests::{
    directives_from_lists, do_run_test, run_test, run_test_ex, run_test_expect_fail_with_error_ex,
    run_test_expect_fail_with_error_modified, ExpectFailure,
};
use indoc::indoc;
use quote::quote;

/// Attributes which say something about code generation, optimisation or
/// symbols but nothing a binding has to honour: each function binds and is
/// called as if it carried none. GNU spellings, so MSVC gets the plain
/// declarations.
#[test]
fn test_inert_gnu_function_attributes_bind() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <cstdlib>
        #if defined(__GNUC__)
        __attribute__((pure)) inline uint32_t ia_pure(uint32_t a) { return a + 1; }
        __attribute__((const)) inline uint32_t ia_const(uint32_t a) { return a + 2; }
        __attribute__((cold)) inline uint32_t ia_cold(uint32_t a) { return a + 3; }
        __attribute__((hot)) inline uint32_t ia_hot(uint32_t a) { return a + 4; }
        __attribute__((noinline)) inline uint32_t ia_noinline(uint32_t a) { return a + 5; }
        __attribute__((always_inline)) inline uint32_t ia_always_inline(uint32_t a) { return a + 6; }
        __attribute__((used)) inline uint32_t ia_used(uint32_t a) { return a + 7; }
        inline uint32_t ia_unused_param(__attribute__((unused)) uint32_t a) { return 8; }
        __attribute__((flatten)) inline uint32_t ia_flatten(uint32_t a) { return ia_pure(a) + 8; }
        __attribute__((visibility(\"default\"))) inline uint32_t ia_default_visibility(uint32_t a) { return a + 10; }
        __attribute__((nonnull)) inline uint32_t ia_nonnull(const uint32_t* p) { return *p + 11; }
        __attribute__((returns_nonnull)) inline const uint32_t* ia_returns_nonnull(const uint32_t* p) { return p; }
        __attribute__((malloc)) inline void* ia_malloc(uint32_t n) { return std::malloc(n); }
        inline void ia_free(void* p) { std::free(p); }
        #else
        inline uint32_t ia_pure(uint32_t a) { return a + 1; }
        inline uint32_t ia_const(uint32_t a) { return a + 2; }
        inline uint32_t ia_cold(uint32_t a) { return a + 3; }
        inline uint32_t ia_hot(uint32_t a) { return a + 4; }
        inline uint32_t ia_noinline(uint32_t a) { return a + 5; }
        inline uint32_t ia_always_inline(uint32_t a) { return a + 6; }
        inline uint32_t ia_used(uint32_t a) { return a + 7; }
        inline uint32_t ia_unused_param(uint32_t) { return 8; }
        inline uint32_t ia_flatten(uint32_t a) { return ia_pure(a) + 8; }
        inline uint32_t ia_default_visibility(uint32_t a) { return a + 10; }
        inline uint32_t ia_nonnull(const uint32_t* p) { return *p + 11; }
        inline const uint32_t* ia_returns_nonnull(const uint32_t* p) { return p; }
        inline void* ia_malloc(uint32_t n) { return std::malloc(n); }
        inline void ia_free(void* p) { std::free(p); }
        #endif
    "};
    let rs = quote! {
        assert_eq!(ffi::ia_pure(1), 2);
        assert_eq!(ffi::ia_const(1), 3);
        assert_eq!(ffi::ia_cold(1), 4);
        assert_eq!(ffi::ia_hot(1), 5);
        assert_eq!(ffi::ia_noinline(1), 6);
        assert_eq!(ffi::ia_always_inline(1), 7);
        assert_eq!(ffi::ia_used(1), 8);
        assert_eq!(ffi::ia_unused_param(1), 8);
        assert_eq!(ffi::ia_flatten(1), 10);
        assert_eq!(ffi::ia_default_visibility(1), 11);
        let value = 4u32;
        // SAFETY: `value` outlives both calls, which only read it.
        unsafe {
            assert_eq!(ffi::ia_nonnull(&value), 15);
            assert_eq!(*ffi::ia_returns_nonnull(&value), 4);
            let block = ffi::ia_malloc(8);
            assert!(!block.is_null());
            ffi::ia_free(block);
        }
    };
    run_test(
        "",
        hdr,
        rs,
        &[
            "ia_pure",
            "ia_const",
            "ia_cold",
            "ia_hot",
            "ia_noinline",
            "ia_always_inline",
            "ia_used",
            "ia_unused_param",
            "ia_flatten",
            "ia_default_visibility",
            "ia_nonnull",
            "ia_returns_nonnull",
            "ia_malloc",
            "ia_free",
        ],
        &[],
    );
}

/// The same for attributes only clang has; GCC and MSVC get the plain
/// declarations. `enable_if` on a free function and `diagnose_if` in its
/// warning form leave a call through a variable alone.
#[test]
fn test_inert_clang_function_attributes_bind() {
    let hdr = indoc! {"
        #include <cstdint>
        #if defined(__clang__)
        __attribute__((annotate(\"tag\"))) inline uint32_t ic_annotate(uint32_t a) { return a + 1; }
        inline uint32_t ic_noescape(__attribute__((noescape)) const uint32_t* p) { return *p + 2; }
        inline uint32_t ic_enable_if(uint32_t a) __attribute__((enable_if(true, \"always\"))) { return a + 3; }
        inline uint32_t ic_diagnose_if(uint32_t a) __attribute__((diagnose_if(a > 100, \"large\", \"warning\"))) { return a + 4; }
        class ic_Reinit {
        public:
            ic_Reinit() : v(3) {}
            [[clang::reinitializes]] void clear() { v = 0; }
            uint32_t get() const { return v; }
        private:
            uint32_t v;
        };
        #else
        inline uint32_t ic_annotate(uint32_t a) { return a + 1; }
        inline uint32_t ic_noescape(const uint32_t* p) { return *p + 2; }
        inline uint32_t ic_enable_if(uint32_t a) { return a + 3; }
        inline uint32_t ic_diagnose_if(uint32_t a) { return a + 4; }
        class ic_Reinit {
        public:
            ic_Reinit() : v(3) {}
            void clear() { v = 0; }
            uint32_t get() const { return v; }
        private:
            uint32_t v;
        };
        #endif
    "};
    let rs = quote! {
        assert_eq!(ffi::ic_annotate(1), 2);
        let value = 5u32;
        // SAFETY: `value` outlives the call, which only reads it.
        assert_eq!(unsafe { ffi::ic_noescape(&value) }, 7);
        assert_eq!(ffi::ic_enable_if(1), 4);
        assert_eq!(ffi::ic_diagnose_if(1), 5);
        let mut r = ffi::ic_Reinit::new().within_unique_ptr();
        assert_eq!(r.get(), 3);
        r.pin_mut().clear();
        assert_eq!(r.get(), 0);
    };
    run_test(
        "",
        hdr,
        rs,
        &[
            "ic_annotate",
            "ic_noescape",
            "ic_enable_if",
            "ic_diagnose_if",
            "ic_Reinit",
        ],
        &[],
    );
}

/// Standard attributes with nothing for a binding to do: `[[maybe_unused]]`
/// on a function and a parameter, and `[[fallthrough]]` inside a body.
#[test]
fn test_inert_standard_attributes_bind() {
    let hdr = indoc! {"
        #include <cstdint>
        [[maybe_unused]] inline uint32_t is_maybe_unused(uint32_t a, [[maybe_unused]] uint32_t b) { return a + 1; }
        inline uint32_t is_fallthrough(uint32_t a) {
            uint32_t r = 0;
            switch (a) {
            case 1:
                r += 1;
                [[fallthrough]];
            case 2:
                r += 2;
                break;
            default:
                break;
            }
            return r;
        }
    "};
    let rs = quote! {
        assert_eq!(ffi::is_maybe_unused(1, 9), 2);
        assert_eq!(ffi::is_fallthrough(1), 3);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["is_maybe_unused", "is_fallthrough"], &[], None),
        make_cpp17_adder(),
        None,
        None,
    );
}

/// Attributes written by macros which the same header defines and then uses
/// many times, as compiler and library headers do: each use is read as the
/// attribute alone rather than with the header between the macro's definition
/// and the use. Every function binds and works, and a deprecation message
/// longer than the stretch first read for an attribute reaches Rust whole.
#[test]
fn test_attribute_macros_used_in_their_own_header() {
    let long = format!("{}end", "sm long ".repeat(40));
    let hdr = format!(
        "{}{}{}",
        indoc! {"
            #include <cstdint>
            #define SM_DISCARD [[nodiscard]]
            #define SM_OLD [[deprecated(\"sm old\")]]
        "},
        format_args!("#define SM_LONG [[deprecated(\"{long}\")]]\n"),
        indoc! {"
            #if defined(__clang__)
            #define SM_SCOPED [[clang::warn_unused_result]]
            #elif defined(__GNUC__)
            #define SM_SCOPED [[gnu::warn_unused_result]]
            #else
            #define SM_SCOPED [[nodiscard]]
            #endif
            // Between the definitions and their uses, as far apart as in any
            // header which uses its own attribute macros: more than the first
            // stretch read for an attribute.
            inline uint32_t sm_plain_1(uint32_t a) { return a + 100; }
            inline uint32_t sm_plain_2(uint32_t a) { return a + 200; }
            inline uint32_t sm_plain_3(uint32_t a) { return a + 300; }
            inline uint32_t sm_plain_4(uint32_t a) { return a + 400; }
            inline uint32_t sm_plain_5(uint32_t a) { return a + 500; }
            SM_DISCARD inline uint32_t sm_discard_1(uint32_t a) { return a + 1; }
            SM_DISCARD inline uint32_t sm_discard_2(uint32_t a) { return a + 2; }
            SM_DISCARD inline uint32_t sm_discard_3(uint32_t a) { return a + 3; }
            SM_SCOPED inline uint32_t sm_scoped_1(uint32_t a) { return a + 4; }
            SM_SCOPED inline uint32_t sm_scoped_2(uint32_t a) { return a + 5; }
            SM_OLD inline uint32_t sm_old_1(uint32_t a) { return a + 6; }
            SM_OLD inline uint32_t sm_old_2(uint32_t a) { return a + 7; }
            SM_LONG inline uint32_t sm_long_1(uint32_t a) { return a + 8; }
            SM_LONG inline uint32_t sm_long_2(uint32_t a) { return a + 9; }
            struct sm_S {
                SM_DISCARD uint32_t get() const { return v; }
                SM_OLD uint32_t old() const { return v + 1; }
                uint32_t v;
            };
        "}
    );
    let rs = quote! {
        #[allow(deprecated)]
        fn calls_them() {
            assert_eq!(ffi::sm_plain_1(0), 100);
            assert_eq!(ffi::sm_discard_1(0), 1);
            assert_eq!(ffi::sm_discard_2(0), 2);
            assert_eq!(ffi::sm_discard_3(0), 3);
            assert_eq!(ffi::sm_scoped_1(0), 4);
            assert_eq!(ffi::sm_scoped_2(0), 5);
            assert_eq!(ffi::sm_old_1(0), 6);
            assert_eq!(ffi::sm_old_2(0), 7);
            assert_eq!(ffi::sm_long_1(0), 8);
            assert_eq!(ffi::sm_long_2(0), 9);
            let s = ffi::sm_S { v: 10 };
            assert_eq!(s.get(), 10);
            assert_eq!(s.old(), 11);
        }
        calls_them();
    };
    run_test_ex(
        "",
        &hdr,
        rs,
        directives_from_lists(
            &[
                "sm_plain_1",
                "sm_discard_1",
                "sm_discard_2",
                "sm_discard_3",
                "sm_scoped_1",
                "sm_scoped_2",
                "sm_old_1",
                "sm_old_2",
                "sm_long_1",
                "sm_long_2",
            ],
            &["sm_S"],
            None,
        ),
        make_cpp17_adder(),
        Some(make_string_finder(vec!["sm old".to_string(), long])),
        None,
    );
}

/// Attributes on types which change nothing a binding sees: the type binds
/// by value with the layout clang gives it, and a function taking it works.
#[test]
fn test_inert_type_attributes_bind() {
    let hdr = indoc! {"
        #include <cstdint>
        #if defined(__GNUC__)
        struct __attribute__((may_alias)) it_Alias { uint32_t v; };
        #else
        struct it_Alias { uint32_t v; };
        #endif
        #if defined(__clang__)
        enum __attribute__((flag_enum)) it_Flags : uint32_t { it_A = 1, it_B = 2 };
        enum __attribute__((enum_extensibility(closed))) it_Closed : uint32_t { it_C = 1 };
        #else
        enum it_Flags : uint32_t { it_A = 1, it_B = 2 };
        enum it_Closed : uint32_t { it_C = 1 };
        #endif
        inline uint32_t it_read(it_Alias a) { return a.v; }
        inline uint32_t it_flags(it_Flags f) { return static_cast<uint32_t>(f); }
        inline uint32_t it_closed(it_Closed c) { return static_cast<uint32_t>(c); }
    "};
    let rs = quote! {
        assert_eq!(ffi::it_read(ffi::it_Alias { v: 6 }), 6);
        assert_eq!(ffi::it_flags(ffi::it_Flags::it_B), 2);
        assert_eq!(ffi::it_closed(ffi::it_Closed::it_C), 1);
    };
    run_test(
        "",
        hdr,
        rs,
        &["it_read", "it_flags", "it_closed", "it_Flags", "it_Closed"],
        &["it_Alias"],
    );
}

/// The class shared by the `[[clang::trivial_abi]]` tests, and its twin
/// without the attribute, each counting the copies, moves and destructions
/// C++ makes of it. `trivial_abi` changes how C++ passes the class by value,
/// in registers with the callee destroying it, so autocxx has to pass it the
/// way C++ does or not at all; the counts say both twins take the same path.
const TRIVIAL_ABI_HDR: &str = indoc! {"
    #include <cstdint>
    #if defined(__clang__)
    #define TA_ATTRIBUTE [[clang::trivial_abi]]
    #else
    #define TA_ATTRIBUTE
    #endif
    struct ta_Counts { uint32_t copies; uint32_t moves; uint32_t drops; };
    inline ta_Counts& ta_counts() { static ta_Counts c{0, 0, 0}; return c; }
    struct TA_ATTRIBUTE ta_T {
        uint32_t v;
        explicit ta_T(uint32_t x) : v(x) {}
        ta_T(const ta_T& o) : v(o.v) { ta_counts().copies++; }
        ta_T(ta_T&& o) : v(o.v) { ta_counts().moves++; }
        ~ta_T() { ta_counts().drops++; }
    };
    struct ta_N {
        uint32_t v;
        explicit ta_N(uint32_t x) : v(x) {}
        ta_N(const ta_N& o) : v(o.v) { ta_counts().copies++; }
        ta_N(ta_N&& o) : v(o.v) { ta_counts().moves++; }
        ~ta_N() { ta_counts().drops++; }
    };
    inline uint32_t ta_copies() { return ta_counts().copies; }
    inline uint32_t ta_moves() { return ta_counts().moves; }
    inline uint32_t ta_drops() { return ta_counts().drops; }
    inline void ta_reset() { ta_counts() = ta_Counts{0, 0, 0}; }
"};

/// By value both ways: the `trivial_abi` class takes the same path as its
/// twin, through a wrapper which lets C++ make the argument and the result.
#[test]
fn test_trivial_abi_class_by_value() {
    let hdr = format!(
        "{TRIVIAL_ABI_HDR}{}",
        indoc! {"
            inline uint32_t ta_take(ta_T t) { return t.v; }
            inline uint32_t tn_take(ta_N t) { return t.v; }
            inline ta_T ta_make(uint32_t x) { return ta_T(x); }
            inline ta_N tn_make(uint32_t x) { return ta_N(x); }
        "}
    );
    let rs = quote! {
        let counts = || (ffi::ta_copies(), ffi::ta_moves(), ffi::ta_drops());
        ffi::ta_reset();
        assert_eq!(ffi::ta_take(ffi::ta_T::new(9).within_unique_ptr()), 9);
        let ta = counts();
        ffi::ta_reset();
        assert_eq!(ffi::tn_take(ffi::ta_N::new(9).within_unique_ptr()), 9);
        assert_eq!(counts(), ta);
        ffi::ta_reset();
        assert_eq!(ffi::ta_make(3).within_unique_ptr().v(), 3);
        let ta = counts();
        ffi::ta_reset();
        assert_eq!(ffi::tn_make(3).within_unique_ptr().v(), 3);
        assert_eq!(counts(), ta);
    };
    run_test(
        "",
        &hdr,
        rs,
        &[
            "ta_take",
            "tn_take",
            "ta_make",
            "tn_make",
            "ta_T",
            "ta_N",
            "ta_copies",
            "ta_moves",
            "ta_drops",
            "ta_reset",
        ],
        &[],
    );
}

/// A virtual function taking and returning the `trivial_abi` class by value,
/// overridden in Rust and called from C++.
#[test]
fn test_trivial_abi_class_by_value_in_a_subclass() {
    let hdr = format!(
        "{TRIVIAL_ABI_HDR}{}",
        indoc! {"
            class ta_Obs {
            public:
                virtual uint32_t see(ta_T t) const = 0;
                virtual ta_T give(uint32_t x) const = 0;
                virtual ~ta_Obs() {}
            };
            inline uint32_t ta_drive(const ta_Obs& o) { return o.see(ta_T(3)) + o.give(4).v; }
        "}
    );
    let rs = quote! {
        let obs = MyObs::default_rust_owned();
        assert_eq!(ffi::ta_drive(obs.as_ref().borrow().as_ref()), 7);
    };
    run_test_ex(
        "",
        &hdr,
        rs,
        quote! {
            generate!("ta_drive")
            generate!("ta_T")
            subclass!("ta_Obs", MyObs)
        },
        None,
        None,
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            #[derive(Default)]
            pub struct MyObs;
            impl ffi::ta_Obs_methods for MyObs {
                fn see(&self, t: cxx::UniquePtr<ffi::ta_T>) -> u32 {
                    t.v()
                }
                fn give(&self, x: u32) -> cxx::UniquePtr<ffi::ta_T> {
                    ffi::ta_T::new(x).within_unique_ptr()
                }
            }
        }),
    );
}

/// The class by value in a function pointer's or a `std::function`'s
/// signature is refused, as any class is there: the C++ side would call
/// through the pointer with the class in registers, and Rust's side of the
/// function would expect it the way C passes it.
#[test]
fn test_trivial_abi_class_by_value_in_function_types_is_refused() {
    let hdr = format!(
        "{TRIVIAL_ABI_HDR}{}",
        indoc! {"
            #include <functional>
            typedef uint32_t (*ta_fp)(ta_T);
            inline uint32_t ta_call_fp(ta_fp f) { return f(ta_T(5)); }
            inline uint32_t ta_call_fn(std::function<uint32_t(ta_T)> f) { return f(ta_T(7)); }
        "}
    );
    run_test_expect_fail_with_error_ex(
        "",
        &hdr,
        quote! {},
        quote! { generate!("ta_call_fp") },
        "UnsupportedFunctionPointerSignature(\"parameter 1 takes a class or enum by value",
    );
    run_test_expect_fail_with_error_ex(
        "",
        &hdr,
        quote! {},
        quote! { generate!("ta_call_fn") },
        "UnsupportedClosureSignature(\"parameter 1 takes a class or enum by value",
    );
}

/// The same signature named by `callback!` stops the build, as the directive
/// asked for a binding which cannot exist.
#[test]
fn test_trivial_abi_class_by_value_in_a_callback_is_refused() {
    let hdr = format!(
        "{TRIVIAL_ABI_HDR}{}",
        indoc! {"
            typedef void (*ta_cb)(void*, ta_T);
            inline void ta_each(ta_cb cb, void* data) { cb(data, ta_T(6)); }
        "}
    );
    run_test_expect_fail_with_error_ex(
        "",
        &hdr,
        quote! {},
        quote! {
            generate!("ta_each")
            callback!("ta_each", scope = call)
        },
        "parameter 2 takes a class or enum by value",
    );
}

/// Declarations C++ marks `unavailable`, in each spelling, which naming is an
/// error: a function, a method, a class and an alias of it, a function taking
/// the class. Only clang knows the attribute everywhere, so the others build
/// the plain declarations; bindgen reads the header as clang does, so what is
/// bound is the same on every target.
const UNAVAILABLE_HDR: &str = indoc! {"
    #include <cstdint>
    #if defined(__clang__)
    #define UA_GONE(msg) __attribute__((unavailable(msg)))
    inline uint32_t ua_fn() __attribute__((unavailable(\"use ua_ok\"))) { return 1; }
    inline uint32_t ua_macro() UA_GONE(\"by macro\") { return 2; }
    class ua_Cls {
    public:
        ua_Cls() {}
        uint32_t gone() const __attribute__((unavailable(\"no\"))) { return 3; }
        uint32_t kept() const { return 4; }
    };
    struct __attribute__((unavailable(\"old type\"))) ua_T { uint32_t v; };
    enum __attribute__((unavailable(\"old enum\"))) ua_E { ua_X };
    struct ua_Holder { uint32_t v; };
    extern ua_Holder ua_var __attribute__((unavailable(\"old variable\")));
    #else
    inline uint32_t ua_fn() { return 1; }
    inline uint32_t ua_macro() { return 2; }
    class ua_Cls {
    public:
        ua_Cls() {}
        uint32_t gone() const { return 3; }
        uint32_t kept() const { return 4; }
    };
    struct ua_T { uint32_t v; };
    enum ua_E { ua_X };
    struct ua_Holder { uint32_t v; };
    extern ua_Holder ua_var;
    #endif
    inline uint32_t ua_ok() { return 5; }
"};

/// A function marked `unavailable` named by a directive is refused with the
/// attribute's message, rather than bound into C++ which cannot compile.
#[test]
fn test_unavailable_function_is_refused() {
    run_test_expect_fail_with_error_ex(
        "",
        UNAVAILABLE_HDR,
        quote! {},
        quote! { generate!("ua_fn") },
        "C++ marks it `unavailable` (\"use ua_ok\")",
    );
}

/// Under `generate_all!` every unavailable declaration is left out with a
/// note, a macro's spelling too, and everything else binds: the class with
/// its available method, and a function beside them.
#[test]
fn test_unavailable_declarations_under_generate_all() {
    let rs = quote! {
        assert_eq!(ffi::ua_ok(), 5);
        assert_eq!(ffi::ua_Cls::new().within_unique_ptr().kept(), 4);
    };
    run_test_ex(
        "",
        UNAVAILABLE_HDR,
        rs,
        quote! { generate_all!() },
        None,
        Some(make_string_finder(vec![
            "marks it `unavailable` (\\\"use ua_ok\\\")".to_string(),
            "marks it `unavailable` (\\\"by macro\\\")".to_string(),
            "marks it `unavailable` (\\\"no\\\")".to_string(),
            "marks it `unavailable` (\\\"old type\\\")".to_string(),
            "marks it `unavailable` (\\\"old enum\\\")".to_string(),
            "marks it `unavailable` (\\\"old variable\\\")".to_string(),
        ])),
        None,
    );
}

/// Variables reached through accessors rather than a symbol, each marked
/// `unavailable`: a `thread_local` one, a `thread_local` static member and a
/// constant with internal linkage computed at run time. Each is left out with
/// a note, and a constant beside them binds. Only clang knows the attribute
/// everywhere, so the others build the plain declarations.
#[test]
fn test_unavailable_variables_reached_through_accessors_are_left_out() {
    let hdr = indoc! {"
        #include <cstdint>
        inline int32_t uv_compute() { return 7; }
        #if defined(__clang__)
        extern thread_local int32_t uv_tl __attribute__((unavailable(\"old per-thread\")));
        struct uv_S {
            static thread_local int32_t m __attribute__((unavailable(\"old member per-thread\")));
        };
        static const int32_t uv_COMPUTED __attribute__((unavailable(\"old file copy\"))) = uv_compute();
        #else
        extern thread_local int32_t uv_tl;
        struct uv_S {
            static thread_local int32_t m;
        };
        static const int32_t uv_COMPUTED = uv_compute();
        #endif
        static const int32_t uv_KEPT = uv_compute() + 1;
    "};
    let cxx = indoc! {"
        thread_local int32_t uv_tl = 1;
        thread_local int32_t uv_S::m = 2;
    "};
    run_test_ex(
        cxx,
        hdr,
        quote! { assert_eq!(ffi::uv_KEPT(), 8); },
        quote! { generate_all!() },
        None,
        Some(make_string_finder(vec![
            "marks it `unavailable` (\\\"old per-thread\\\")".to_string(),
            "marks it `unavailable` (\\\"old member per-thread\\\")".to_string(),
            "marks it `unavailable` (\\\"old file copy\\\")".to_string(),
        ])),
        None,
    );
}

/// A class marked `unavailable` named by a directive is refused. C++ lets
/// nothing but another unavailable declaration name it, so nothing else can
/// depend on it.
#[test]
fn test_unavailable_class_is_refused() {
    run_test_expect_fail_with_error_ex(
        "",
        UNAVAILABLE_HDR,
        quote! {},
        quote! { generate!("ua_T") },
        "C++ marks it `unavailable` (\"old type\")",
    );
}

/// `availability` makes a declaration unavailable for one platform only:
/// refused where the target is that platform, bound everywhere else.
#[test]
fn test_unavailable_for_the_target_platform() {
    let hdr = indoc! {"
        #include <cstdint>
        #if defined(__clang__)
        inline uint32_t ua_not_mac() __attribute__((availability(macos, unavailable))) { return 6; }
        inline uint32_t ua_gone_on_mac()
            __attribute__((availability(ios, obsoleted=2.0, message=\"gone on ios\")))
            __attribute__((availability(macos, obsoleted=10.1, message=\"gone on mac\"))) {
            return 7;
        }
        #else
        inline uint32_t ua_not_mac() { return 6; }
        inline uint32_t ua_gone_on_mac() { return 7; }
        #endif
        inline uint32_t ua_ok() { return 5; }
    "};
    let (rs, checker) = if cfg!(target_os = "macos") {
        (
            quote! { assert_eq!(ffi::ua_ok(), 5); },
            Some(make_string_finder(vec![
                "marks it `unavailable` (\\\"gone on mac\\\")".to_string(),
            ])),
        )
    } else {
        (
            quote! {
                assert_eq!(ffi::ua_not_mac(), 6);
                assert_eq!(ffi::ua_gone_on_mac(), 7);
            },
            None,
        )
    };
    run_test_ex("", hdr, rs, quote! { generate_all!() }, None, checker, None);
}

/// One declaration of every kind autocxx binds, each `[[deprecated]]` with a
/// message of its own: a by-value class with a deprecated member, a class
/// held by pointer with one, an enum, an enumerator, a constant, an alias, a
/// variable, a class deprecated on a redeclaration only, and a namespace,
/// which deprecates what it declares in each of its openings. C++17, for the
/// attributes on an enumerator and on a namespace. The header names none of
/// them, as naming one is a warning in C++ too.
const DEPRECATED_HDR: &str = indoc! {"
    #include <cstdint>
    struct [[deprecated(\"old pod\")]] dp_Pod { uint32_t v; };
    class [[deprecated(\"old class\")]] dp_Cls {
    public:
        uint32_t get() const { return 3; }
    };
    struct dp_Mem { uint32_t a; [[deprecated(\"old member\")]] uint32_t b; };
    class dp_MemN {
    public:
        uint32_t a = 1;
        [[deprecated(\"old member of a class\")]] uint32_t b = 2;
        uint32_t sum() const { return a + 1; }
        ~dp_MemN() {}
    };
    enum class [[deprecated(\"old enum\")]] dp_E { one, two };
    enum dp_F { dp_ok, dp_old [[deprecated(\"old enumerator\")]] };
    [[deprecated(\"old constant\")]] constexpr uint32_t dp_K = 5;
    using dp_Al [[deprecated(\"old alias\")]] = uint32_t;
    [[deprecated(\"old variable\")]] extern uint32_t dp_var;
    struct dp_Re;
    struct [[deprecated(\"old redeclaration\")]] dp_Re;
    struct dp_Re { uint32_t v; };
    namespace [[deprecated(\"old namespace\")]] dp_ns {
        inline uint32_t dp_f() { return 4; }
    }
    namespace dp_ns {
        struct dp_S { uint32_t v; };
        class dp_NsCls {
        public:
            uint32_t m() const { return 5; }
        };
    }
    enum dp_Kw { dp_kw_ok, type [[deprecated(\"old keyword\")]] };
    enum class dp_G { a, b };
    using dp_OldE [[deprecated(\"old enum alias\")]] = dp_G;
    [[deprecated]] uint32_t dp_twice();
    [[deprecated(\"second says why\")]] inline uint32_t dp_twice() { return 1; }
"};

const DEPRECATED_CXX: &str = "uint32_t dp_var = 7;\n";

/// What every test of [`DEPRECATED_HDR`] binds, by value where C++ allows.
fn deprecated_directives() -> proc_macro2::TokenStream {
    directives_from_lists(
        &[
            "dp_Cls",
            "dp_MemN",
            "dp_E",
            "dp_F",
            "dp_K",
            "dp_Al",
            "dp_var",
            "dp_ns::dp_f",
            "dp_ns::dp_NsCls",
            "dp_Kw",
            "dp_G",
            "dp_OldE",
            "dp_twice",
        ],
        &["dp_Pod", "dp_Mem", "dp_Re", "dp_ns::dp_S"],
        None,
    )
}

/// Each deprecated declaration warns the Rust which names it, with C++'s
/// message.
#[test]
fn test_deprecated_declarations_warn_their_rust_users() {
    let rs = quote! {
        #[deny(deprecated)]
        fn names_them() {
            let _ = ffi::dp_Pod { v: 1 };
            let _ = ffi::dp_Cls::new().within_unique_ptr();
            let m = ffi::dp_Mem { a: 1, b: 2 };
            let _ = m.b;
            let n = ffi::dp_MemN::new().within_unique_ptr();
            let _ = n.b();
            let _ = ffi::dp_E::one;
            let _ = ffi::dp_F::dp_old;
            let _ = ffi::dp_K;
            let _: ffi::dp_Al = 1;
            let _ = unsafe { ffi::dp_var };
            let _ = ffi::dp_Re { v: 1 };
            let _ = ffi::dp_ns::dp_f();
            let _ = ffi::dp_ns::dp_S { v: 1 };
            let c = ffi::dp_ns::dp_NsCls::new().within_unique_ptr();
            let _ = c.m();
            let _ = ffi::dp_Kw::type_;
            let _: ffi::dp_OldE = ffi::dp_G::a;
            let _ = ffi::dp_twice();
        }
        names_them();
    };
    let Some(err) = do_run_test(
        DEPRECATED_CXX,
        DEPRECATED_HDR,
        rs,
        deprecated_directives(),
        make_cpp17_adder(),
        None,
        None,
        "unsafe_ffi",
        None,
    )
    .expect_failure("naming a deprecated declaration should be an error under deny(deprecated)") else {
        return;
    };
    let reported = format!("{err:?}");
    // Nothing but the lint fails the build.
    assert!(!reported.contains("error[E"), "{reported}");
    for expected in [
        "dp_Pod`: old pod",
        "dp_Cls`: old class",
        "dp_Mem::b`: old member",
        "`: old member of a class",
        "dp_E`: old enum",
        "dp_old`: old enumerator",
        "dp_K`: old constant",
        "dp_Al`: old alias",
        "dp_var`: old variable",
        "dp_Re`: old redeclaration",
        "dp_f`: old namespace",
        "dp_S`: old namespace",
        "m`: old namespace",
        "type_`: old keyword",
        "dp_OldE`: old enum alias",
        "dp_twice`: second says why",
    ] {
        assert!(reported.contains(expected), "no `{expected}` in {reported}");
    }
}

/// The same declarations bound and used where the Rust allows it: the
/// generated code itself names each of them without tripping
/// `#![deny(deprecated)]`, and each works.
#[test]
fn test_deprecated_declarations_bind_and_work() {
    let rs = quote! {
        #[allow(deprecated)]
        fn uses_them() {
            assert_eq!(ffi::dp_Pod { v: 1 }.v, 1);
            assert_eq!(ffi::dp_Cls::new().within_unique_ptr().get(), 3);
            assert_eq!(ffi::dp_Mem { a: 1, b: 2 }.b, 2);
            let n = ffi::dp_MemN::new().within_unique_ptr();
            assert_eq!(n.b(), 2);
            assert_eq!(n.sum(), 2);
            assert!(ffi::dp_E::one != ffi::dp_E::two);
            assert!(ffi::dp_F::dp_ok != ffi::dp_F::dp_old);
            assert_eq!(ffi::dp_K, 5);
            let al: ffi::dp_Al = 6;
            assert_eq!(al, 6);
            assert_eq!(unsafe { ffi::dp_var }, 7);
            assert_eq!(ffi::dp_Re { v: 8 }.v, 8);
            assert_eq!(ffi::dp_ns::dp_f(), 4);
            assert_eq!(ffi::dp_ns::dp_S { v: 9 }.v, 9);
            assert_eq!(ffi::dp_ns::dp_NsCls::new().within_unique_ptr().m(), 5);
            assert!(ffi::dp_Kw::type_ != ffi::dp_Kw::dp_kw_ok);
            let e: ffi::dp_OldE = ffi::dp_G::b;
            assert!(e == ffi::dp_G::b);
            assert_eq!(ffi::dp_twice(), 1);
        }
        uses_them();
    };
    do_run_test(
        DEPRECATED_CXX,
        DEPRECATED_HDR,
        rs,
        deprecated_directives(),
        make_cpp17_adder(),
        None,
        None,
        "unsafe_ffi",
        Some(quote! {
            #![deny(deprecated)]
        }),
    )
    .expect("the bindings should build without tripping their own deprecation");
}

/// The same under `generate_all!`, which binds every declaration the header
/// makes, each deprecated one included.
#[test]
fn test_deprecated_declarations_under_generate_all() {
    let rs = quote! {
        #[allow(deprecated)]
        fn uses_them() {
            assert_eq!(ffi::dp_ns::dp_f(), 4);
            assert_eq!(ffi::dp_K, 5);
        }
        uses_them();
    };
    do_run_test(
        DEPRECATED_CXX,
        DEPRECATED_HDR,
        rs,
        quote! { generate_all!() },
        make_cpp17_adder(),
        Some(make_string_finder(
            ["old pod", "old class", "old enum", "old namespace"]
                .map(str::to_string)
                .to_vec(),
        )),
        None,
        "unsafe_ffi",
        Some(quote! {
            #![deny(deprecated)]
        }),
    )
    .expect("the bindings should build without tripping their own deprecation");
}

/// The declarations autocxx reaches Rust through a binding of its own making
/// rather than bindgen's, each `[[deprecated]]`: a constant and a variable
/// which are static members, a variable of a class type, a bitfield, a class
/// held only by pointer for being abstract, and an alias of a template
/// instantiation, and the second of two one-bit bitfields. Beside them,
/// neither deprecated, the first of those bits, a bitfield whose setter is
/// named like a deprecated field and an enumerator named like a deprecated one
/// with `_` appended.
const DEPRECATED_SHAPES_HDR: &str = indoc! {"
    #include <cstdint>
    struct dp_Statics {
        [[deprecated(\"old member constant\")]] static constexpr uint32_t k = 6;
        [[deprecated(\"old member variable\")]] static uint32_t v;
    };
    class dp_Big {
    public:
        uint32_t get() const { return 8; }
        ~dp_Big() {}
    };
    [[deprecated(\"old class variable\")]] extern dp_Big dp_big;
    struct dp_Bits { uint32_t a : 3; [[deprecated(\"old bitfield\")]] uint32_t b : 5; };
    struct dp_Pair { uint32_t a : 1; [[deprecated(\"old second bit\")]] uint32_t b : 1; };
    class [[deprecated(\"old abstract\")]] dp_Abs {
    public:
        virtual uint32_t f() const = 0;
        virtual ~dp_Abs() {}
    };
    template <typename T> struct dp_Box { T v; };
    using dp_BoxU [[deprecated(\"old instantiation\")]] = dp_Box<uint32_t>;
    struct dp_Flags { uint32_t flag : 1; [[deprecated(\"old field\")]] uint32_t set_flag; };
    enum dp_Tr { dp_tr [[deprecated(\"old trailing\")]], dp_tr_ };
"};

/// GCC warns where a deprecated variable of class type is defined, and MSVC
/// may wherever one is.
const DEPRECATED_SHAPES_CXX: &str = indoc! {"
    uint32_t dp_Statics::v = 7;
    #if defined(__GNUC__)
    #pragma GCC diagnostic push
    #pragma GCC diagnostic ignored \"-Wdeprecated-declarations\"
    #elif defined(_MSC_VER)
    #pragma warning(push)
    #pragma warning(disable : 4996)
    #endif
    dp_Big dp_big;
    #if defined(__GNUC__)
    #pragma GCC diagnostic pop
    #elif defined(_MSC_VER)
    #pragma warning(pop)
    #endif
"};

fn deprecated_shapes_directives() -> proc_macro2::TokenStream {
    directives_from_lists(
        &[
            "dp_Statics",
            "dp_Big",
            "dp_big",
            "dp_Abs",
            "dp_BoxU",
            "dp_Tr",
        ],
        &["dp_Bits", "dp_Pair", "dp_Flags"],
        None,
    )
}

/// Each binds and works where the Rust allows it, and the generated code
/// names each without tripping `#![deny(deprecated)]`.
#[test]
fn test_deprecated_declarations_bound_through_autocxx_work() {
    let rs = quote! {
        #[allow(deprecated)]
        fn uses_them() {
            assert_eq!(ffi::dp_Statics::k, 6);
            assert_eq!(unsafe { ffi::dp_Statics::v() }, 7);
            assert_eq!(unsafe { (*ffi::dp_big().get()).get() }, 8);
            let mut bits = ffi::dp_Bits::default();
            bits.set_b(4);
            assert_eq!(bits.b(), 4);
            let _: Option<&ffi::dp_Abs> = None;
            let _: Option<&ffi::dp_BoxU> = None;
        }
        uses_them();
        // Named like deprecated members, and not deprecated themselves.
        let mut flags = ffi::dp_Flags::default();
        flags.set_flag(1);
        assert_eq!(flags.flag(), 1);
        let _ = ffi::dp_Tr::dp_tr_;
        // Beside a deprecated bitfield of the same width and unit.
        let mut pair = ffi::dp_Pair::default();
        pair.set_a(1);
        assert_eq!(pair.a(), 1);
        unsafe { ffi::dp_Pair::set_a_raw(&mut pair, 0) };
        assert_eq!(unsafe { ffi::dp_Pair::a_raw(&pair) }, 0);
    };
    do_run_test(
        DEPRECATED_SHAPES_CXX,
        DEPRECATED_SHAPES_HDR,
        rs,
        deprecated_shapes_directives(),
        make_cpp17_adder(),
        None,
        None,
        "unsafe_ffi",
        Some(quote! {
            #![deny(deprecated)]
        }),
    )
    .expect("the bindings should build without tripping their own deprecation");
}

/// Each warns the Rust which names it.
#[test]
fn test_deprecated_declarations_bound_through_autocxx_warn() {
    let cxx = DEPRECATED_SHAPES_CXX;
    let rs = quote! {
        #[deny(deprecated)]
        fn names_them() {
            let _ = ffi::dp_Statics::k;
            let _ = unsafe { ffi::dp_Statics::v() };
            let _ = ffi::dp_big();
            let mut bits = ffi::dp_Bits::default();
            let _ = bits.b();
            let _ = unsafe { ffi::dp_Bits::b_raw(&bits) };
            unsafe { ffi::dp_Bits::set_b_raw(&mut bits, 1) };
            let mut pair = ffi::dp_Pair::default();
            pair.set_b(1);
            let _: Option<&ffi::dp_Abs> = None;
            let _: Option<&ffi::dp_BoxU> = None;
        }
        names_them();
    };
    let Some(err) = do_run_test(
        cxx,
        DEPRECATED_SHAPES_HDR,
        rs,
        deprecated_shapes_directives(),
        make_cpp17_adder(),
        None,
        None,
        "unsafe_ffi",
        None,
    )
    .expect_failure("naming a deprecated declaration should be an error under deny(deprecated)") else {
        return;
    };
    let reported = format!("{err:?}");
    // Nothing but the lint fails the build.
    assert!(!reported.contains("error[E"), "{reported}");
    for expected in [
        "k`: old member constant",
        "`: old member variable",
        "dp_big`: old class variable",
        "b`: old bitfield",
        "b_raw`: old bitfield",
        "set_b_raw`: old bitfield",
        "set_b`: old second bit",
        "dp_Abs`: old abstract",
        "dp_BoxU`: old instantiation",
    ] {
        assert!(reported.contains(expected), "no `{expected}` in {reported}");
    }
}

/// Variables reached through accessors rather than a symbol, each
/// `[[deprecated]]`: a `thread_local` one, a `thread_local` static member and
/// a constant with internal linkage computed at run time.
const DEPRECATED_REACHED_HDR: &str = indoc! {"
    #include <cstdint>
    inline int32_t dv_compute() { return 7; }
    [[deprecated(\"old per-thread\")]] extern thread_local int32_t dv_tl;
    struct dv_S {
        [[deprecated(\"old member per-thread\")]] static thread_local int32_t m;
    };
    [[deprecated(\"old file copy\")]] static const int32_t dv_COMPUTED = dv_compute();
"};

const DEPRECATED_REACHED_CXX: &str = indoc! {"
    thread_local int32_t dv_tl = 1;
    thread_local int32_t dv_S::m = 2;
"};

/// Each accessor works, and the generated code names each without tripping
/// `#![deny(deprecated)]`.
#[test]
fn test_deprecated_variables_reached_through_accessors_work() {
    let rs = quote! {
        #[allow(deprecated)]
        fn uses_them() {
            assert_eq!(unsafe { *ffi::dv_tl() }, 1);
            assert_eq!(unsafe { *ffi::dv_S::m() }, 2);
            assert_eq!(ffi::dv_COMPUTED(), 7);
        }
        uses_them();
    };
    do_run_test(
        DEPRECATED_REACHED_CXX,
        DEPRECATED_REACHED_HDR,
        rs,
        quote! {
            generate!("dv_tl")
            generate!("dv_S")
            generate!("dv_COMPUTED")
        },
        None,
        None,
        None,
        "unsafe_ffi",
        Some(quote! {
            #![deny(deprecated)]
        }),
    )
    .expect("the bindings should build without tripping their own deprecation");
}

/// Each accessor warns the Rust which calls it.
#[test]
fn test_deprecated_variables_reached_through_accessors_warn() {
    let rs = quote! {
        #[deny(deprecated)]
        fn names_them() {
            let _ = ffi::dv_tl();
            let _ = ffi::dv_S::m();
            let _ = ffi::dv_COMPUTED();
        }
        names_them();
    };
    let Some(err) = do_run_test(
        DEPRECATED_REACHED_CXX,
        DEPRECATED_REACHED_HDR,
        rs,
        quote! {
            generate!("dv_tl")
            generate!("dv_S")
            generate!("dv_COMPUTED")
        },
        None,
        None,
        None,
        "unsafe_ffi",
        None,
    )
    .expect_failure("calling a deprecated accessor should be an error under deny(deprecated)") else {
        return;
    };
    let reported = format!("{err:?}");
    assert!(!reported.contains("error[E"), "{reported}");
    for expected in [
        "dv_tl`: old per-thread",
        "m`: old member per-thread",
        "dv_COMPUTED`: old file copy",
    ] {
        assert!(reported.contains(expected), "no `{expected}` in {reported}");
    }
}

/// A constant `type` C++ marks unavailable beside one it spells `type_`, both
/// of which bindgen generates as `type_`: the one spelled `type_` binds and
/// `type` is left out with a note, as their C++ names tell them apart.
#[test]
fn test_unavailable_keyword_constant_beside_its_escape() {
    let hdr = indoc! {"
        #include <cstdint>
        #if defined(__clang__)
        constexpr int32_t type __attribute__((unavailable(\"old keyword\"))) = 1;
        #else
        constexpr int32_t type = 1;
        #endif
        constexpr int32_t type_ = 2;
    "};
    run_test_ex(
        "",
        hdr,
        quote! { assert_eq!(ffi::type_, 2); },
        quote! { generate_all!() },
        None,
        Some(make_string_finder(vec![
            "marks it `unavailable` (\\\"old keyword\\\")".to_string(),
        ])),
        None,
    );
}

/// Variables `type` and `type_`, only `type` deprecated, both of which bindgen
/// generates as `type_`: the deprecation goes with `type`, numbered `type_1`,
/// and not with `type_`, as their C++ names tell them apart.
#[test]
fn test_deprecated_keyword_variable_beside_its_escape() {
    let cxx = indoc! {"
        #include <cstdint>
        int32_t type = 1;
        int32_t type_ = 2;
    "};
    let hdr = indoc! {"
        #include <cstdint>
        [[deprecated(\"old keyword variable\")]] extern int32_t type;
        extern int32_t type_;
    "};
    let Some(err) = do_run_test(
        cxx,
        hdr,
        quote! {
            #[deny(deprecated)]
            fn names_them() {
                let _ = unsafe { ffi::type_ };
                let _ = unsafe { ffi::type_1 };
            }
            names_them();
        },
        quote! {
            generate!("type")
            generate!("type_")
        },
        None,
        None,
        None,
        "unsafe_ffi",
        None,
    )
    .expect_failure("naming the deprecated variable should be an error under deny(deprecated)") else {
        return;
    };
    let reported = format!("{err:?}");
    assert!(!reported.contains("error[E"), "{reported}");
    assert!(
        reported.contains("type_1`: old keyword variable"),
        "{reported}"
    );
    assert!(
        !reported.contains("type_`: old keyword variable"),
        "{reported}"
    );
}

/// A constant marked `unavailable` is left out with a note, as a variable is:
/// its value is Rust's own once bound, so nothing else would stop Rust using
/// what C++ forbids naming.
#[test]
fn test_unavailable_constant_is_left_out() {
    let hdr = indoc! {"
        #include <cstdint>
        #if defined(__clang__)
        constexpr uint32_t ua_K __attribute__((unavailable(\"old constant\"))) = 5;
        struct ua_S {
            static constexpr uint32_t k __attribute__((unavailable(\"old member constant\"))) = 6;
        };
        #else
        constexpr uint32_t ua_K = 5;
        struct ua_S {
            static constexpr uint32_t k = 6;
        };
        #endif
        constexpr uint32_t ua_kept = 7;
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::ua_kept, 7);
        },
        quote! { generate_all!() },
        None,
        Some(make_string_finder(vec![
            "marks it `unavailable` (\\\"old constant\\\")".to_string(),
            "marks it `unavailable` (\\\"old member constant\\\")".to_string(),
        ])),
        None,
    );
}

/// `noreturn` in each spelling C++ compilers accept: the standard one, GNU's
/// written before and after the declarator and with its scope, and MSVC's
/// `__declspec(noreturn)`, which MSVC targets read in place of GNU's. MSVC has
/// no spelling after the declarator, so there the forward declaration says it
/// before. Every function throws, so that a test can call one and see it not
/// return.
const NORETURN_HDR: &str = indoc! {"
    #include <cstdint>
    #include <stdexcept>
    #include <string>
    #if defined(_MSC_VER)
    #define NR_GNU __declspec(noreturn)
    #define NR_GNU_SCOPED [[noreturn]]
    #define NR_LEADING [[noreturn]]
    #define NR_TRAILING
    #else
    #define NR_GNU __attribute__((noreturn))
    #define NR_GNU_SCOPED [[gnu::noreturn]]
    #define NR_LEADING
    #define NR_TRAILING __attribute__((noreturn))
    #endif
    [[noreturn]] inline void nr_std(uint32_t v) { throw std::runtime_error(std::to_string(v)); }
    NR_GNU inline void nr_gnu(uint32_t v) { throw std::runtime_error(std::to_string(v)); }
    NR_GNU_SCOPED inline void nr_scoped(uint32_t v) { throw std::runtime_error(std::to_string(v)); }
    NR_LEADING void nr_trailing(uint32_t v) NR_TRAILING;
    inline void nr_trailing(uint32_t v) { throw std::runtime_error(std::to_string(v)); }
    class nr_Cls {
    public:
        nr_Cls() {}
        [[noreturn]] void stop(uint32_t v) const { throw std::runtime_error(std::to_string(v)); }
        NR_GNU void halt(uint32_t v) const { throw std::runtime_error(std::to_string(v)); }
    };
    [[noreturn]] inline uint32_t nr_value(uint32_t v) { throw std::runtime_error(std::to_string(v)); }
"};

const NORETURN_FUNCTIONS: [&str; 6] = [
    "nr_std",
    "nr_gnu",
    "nr_scoped",
    "nr_trailing",
    "nr_Cls",
    "nr_value",
];

/// Each `void` function returns `!` to Rust, whichever spelling C++ used; one
/// C++ declares to return a value keeps it.
#[test]
fn test_noreturn_functions_return_never() {
    let rs = quote! {
        let _: fn(u32) -> ! = ffi::nr_std;
        let _: fn(u32) -> ! = ffi::nr_gnu;
        let _: fn(u32) -> ! = ffi::nr_scoped;
        let _: fn(u32) -> ! = ffi::nr_trailing;
        let _: fn(&ffi::nr_Cls, u32) -> ! = ffi::nr_Cls::stop;
        let _: fn(&ffi::nr_Cls, u32) -> ! = ffi::nr_Cls::halt;
        let _: fn(u32) -> u32 = ffi::nr_value;
    };
    run_test("", NORETURN_HDR, rs, &NORETURN_FUNCTIONS, &[]);
}

/// The same under `generate_all!`, which binds each of them rather than
/// leaving any out. Without the standard library headers, which
/// `generate_all!` would bind too: each function loops instead of throwing.
#[test]
fn test_noreturn_functions_under_generate_all() {
    let hdr = NORETURN_HDR
        .replace("#include <stdexcept>\n#include <string>\n", "")
        .replace(
            "throw std::runtime_error(std::to_string(v));",
            "for (;;) { (void)v; }",
        );
    let rs = quote! {
        let _: fn(u32) -> ! = ffi::nr_std;
        let _: fn(u32) -> ! = ffi::nr_gnu;
        let _: fn(u32) -> ! = ffi::nr_scoped;
        let _: fn(u32) -> ! = ffi::nr_trailing;
        let _: fn(&ffi::nr_Cls, u32) -> ! = ffi::nr_Cls::halt;
    };
    run_test_ex("", &hdr, rs, quote! { generate_all!() }, None, None, None);
}

/// A `noreturn` function `throws!` makes fallible can only fail: it returns
/// `Result<Infallible, autocxx::Exception>`, and calling one hands back what
/// C++ threw.
#[test]
fn test_noreturn_functions_which_throw() {
    let rs = quote! {
        let r: Result<::core::convert::Infallible, autocxx::Exception> = ffi::nr_std(1);
        assert_eq!(r.expect_err("C++ threw").what(), "1");
        assert_eq!(ffi::nr_gnu(2).expect_err("C++ threw").what(), "2");
        assert_eq!(ffi::nr_scoped(3).expect_err("C++ threw").what(), "3");
        assert_eq!(ffi::nr_trailing(4).expect_err("C++ threw").what(), "4");
        let c = ffi::nr_Cls::new().within_unique_ptr();
        assert_eq!(c.stop(5).expect_err("C++ threw").what(), "5");
        assert_eq!(c.halt(6).expect_err("C++ threw").what(), "6");
        assert_eq!(ffi::nr_value(7).expect_err("C++ threw").what(), "7");
    };
    run_test_ex(
        "",
        NORETURN_HDR,
        rs,
        quote! {
            generate!("nr_std")
            generate!("nr_gnu")
            generate!("nr_scoped")
            generate!("nr_trailing")
            generate!("nr_Cls")
            generate!("nr_value")
            throws!("nr_std")
            throws!("nr_gnu")
            throws!("nr_scoped")
            throws!("nr_trailing")
            throws!("nr_Cls::stop")
            throws!("nr_Cls::halt")
            throws!("nr_value")
        },
        None,
        None,
        None,
    );
}

/// A virtual function C++ declares `nothrow`, in GNU's spelling or MSVC's,
/// overridden in Rust: the override autocxx writes in C++ is `noexcept`, as
/// C++ requires of an override of a function which may not throw, and a
/// `noreturn` virtual function keeps the plain shape every override shares.
/// The Rust override of that one returns, which C++ cannot handle, so the
/// call into it aborts after it.
#[test]
fn test_nothrow_and_noreturn_virtual_functions_in_a_subclass() {
    let hdr = indoc! {"
        #include <cstdint>
        #if defined(_MSC_VER)
        #define NT_ATTR __declspec(nothrow)
        #else
        #define NT_ATTR __attribute__((nothrow))
        #endif
        class nt_Obs {
        public:
            NT_ATTR virtual uint32_t see(uint32_t x) const = 0;
            [[noreturn]] virtual void quit() const = 0;
            virtual ~nt_Obs() {}
        };
        inline uint32_t nt_drive(const nt_Obs& o) { return o.see(3); }
    "};
    let rs = quote! {
        let obs = MyObs::default_rust_owned();
        assert_eq!(ffi::nt_drive(obs.as_ref().borrow().as_ref()), 4);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            generate!("nt_drive")
            subclass!("nt_Obs", MyObs)
        },
        None,
        Some(make_string_finder(vec![
            "; :: std :: process :: abort ()".to_owned()
        ])),
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            #[derive(Default)]
            pub struct MyObs;
            impl ffi::nt_Obs_methods for MyObs {
                fn see(&self, x: u32) -> u32 {
                    x + 1
                }
                fn quit(&self) {}
            }
        }),
    );
}

/// A Rust subclass's override of a `noreturn` virtual function which returns
/// aborts the process where C++ calls it, before C++ could go on from a call
/// it declared never to return. The fixture prints before the call, which
/// says the build went through and the run reached it. Rust aborts with
/// `SIGABRT` off Windows, and on Windows with the fail-fast status
/// `0xc0000409`.
#[test]
fn test_noreturn_override_which_returns_aborts() {
    // GCC reads no `noreturn` into a virtual call, so `nr_quit` ends with an
    // exit whose status is not the abort's.
    let hdr = indoc! {"
        #include <cstdlib>
        class nr_Obs {
        public:
            [[noreturn]] virtual void quit() const = 0;
            virtual ~nr_Obs() {}
        };
        [[noreturn]] inline void nr_quit(const nr_Obs& o) { o.quit(); std::_Exit(3); }
    "};
    let Some(err) = do_run_test(
        "",
        hdr,
        quote! {
            let obs = MyObs::default_rust_owned();
            println!("before quit");
            ffi::nr_quit(obs.as_ref().borrow().as_ref());
        },
        quote! {
            generate!("nr_quit")
            subclass!("nr_Obs", MyObs)
        },
        None,
        None,
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            #[derive(Default)]
            pub struct MyObs;
            impl ffi::nr_Obs_methods for MyObs {
                fn quit(&self) {}
            }
        }),
        "unsafe_ffi",
        None,
    )
    .expect_failure("an override of a noreturn function which returns should abort") else {
        return;
    };
    let reported = format!("{err:?}");
    assert!(reported.contains("failed at runtime"), "{reported}");
    assert!(reported.contains("before quit"), "{reported}");
    let status = if cfg!(windows) {
        "0xc0000409"
    } else {
        "SIGABRT"
    };
    assert!(reported.contains(status), "no {status} in {reported}");
}

/// Attributes which forbid taking a function's address, which cxx does to
/// bind one: `enable_if` on a member function, here with a condition C++
/// evaluates without the arguments, and `pass_object_size` on a parameter.
/// Each goes through a C++ wrapper, which calls it by name. clang spellings,
/// so GCC and MSVC get the plain declarations.
const ADDRESS_HDR: &str = indoc! {"
    #include <cstddef>
    #include <cstdint>
    #if defined(__clang__)
    class af_Cls {
    public:
        af_Cls() {}
        uint32_t pos(uint32_t a) const __attribute__((enable_if(sizeof(uint32_t) == 4, \"four bytes\"))) { return a + 1; }
    };
    inline uint32_t af_size(const char* const p __attribute__((pass_object_size(0)))) { return p ? 2 : 3; }
    #else
    class af_Cls {
    public:
        af_Cls() {}
        uint32_t pos(uint32_t a) const { return a + 1; }
    };
    inline uint32_t af_size(const char* const p) { return p ? 2 : 3; }
    #endif
"};

#[test]
fn test_address_forbidding_attributes_bind_through_a_wrapper() {
    let rs = quote! {
        assert_eq!(ffi::af_Cls::new().within_unique_ptr().pos(4), 5);
        assert_eq!(unsafe { ffi::af_size(std::ptr::null()) }, 3);
    };
    run_test("", ADDRESS_HDR, rs, &["af_Cls", "af_size"], &[]);
}

/// A function whose `enable_if` condition names its parameters is refused
/// with the condition's message: C++ may call it only with constant arguments
/// meeting the condition, and a call from Rust, even through a wrapper, passes
/// none.
#[test]
fn test_enable_if_on_arguments_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        #if defined(__clang__)
        class ea_Cls {
        public:
            ea_Cls() {}
            uint32_t pos(uint32_t a) const __attribute__((enable_if(a > 0, \"positive\"))) { return a + 1; }
        };
        inline uint32_t ea_fn(uint32_t a) __attribute__((enable_if(a > 0, \"positive\"))) { return a + 1; }
        #else
        class ea_Cls {
        public:
            ea_Cls() {}
            uint32_t pos(uint32_t a) const { return a + 1; }
        };
        inline uint32_t ea_fn(uint32_t a) { return a + 1; }
        #endif
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let _ = ffi::ea_Cls::new().within_unique_ptr();
        },
        quote! { generate_all!() },
        None,
        Some(make_string_finder(vec![
            "its `enable_if` condition (\\\"positive\\\") names its parameters".to_string(),
        ])),
        None,
    );
    run_test_expect_fail_with_error_ex(
        "",
        hdr,
        quote! {},
        quote! { generate!("ea_fn") },
        "ConditionOnArguments",
    );
}

/// An `enable_if` written by a function-like macro, whose condition is read
/// as the macro's definition spells it, by a variadic one, named in GNU's way
/// or not, and one whose condition names an object-like macro which names a
/// parameter, in a definition since replaced, or a macro which pastes tokens:
/// none says whether it names the function's parameters, so each function is
/// refused with the macro named. So is one whose condition names a constant
/// spelled like a parameter of a macro which writes `enable_if`, as the
/// condition's text cannot tell the two apart. clang's `-pedantic` warns of
/// the GNU named variadic macro, which is the case tested.
#[test]
fn test_enable_if_through_a_macro_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        #if defined(__clang__)
        #define EM_REQUIRE(c) __attribute__((enable_if(c, \"positive\")))
        #define EM_REQUIRE_ALL(...) __attribute__((enable_if(__VA_ARGS__, \"all\")))
        #define EM_REQUIRE_NAMED(d...) __attribute__((enable_if(d, \"named\")))
        #define EM_POSITIVE b > 0
        #define EM_CHECK b > 0
        #define EM_PASTE(p) (p ## unt > 0)
        constexpr bool d = true;
        inline uint32_t em_fn(uint32_t a) EM_REQUIRE(a > 0) { return a + 1; }
        inline uint32_t em_all(uint32_t a) EM_REQUIRE_ALL(a > 0) { return a + 1; }
        inline uint32_t em_named(uint32_t a) EM_REQUIRE_NAMED(a > 0) { return a + 1; }
        inline uint32_t em_obj(uint32_t b) __attribute__((enable_if(EM_POSITIVE, \"positive\"))) { return b + 1; }
        inline uint32_t em_redef(uint32_t b) __attribute__((enable_if(EM_CHECK, \"redefined\"))) { return b + 1; }
        #undef EM_CHECK
        #define EM_CHECK 1
        inline uint32_t em_paste(uint32_t count) __attribute__((enable_if(EM_PASTE(co), \"pasted\"))) { return count + 1; }
        inline uint32_t em_like(uint32_t a) __attribute__((enable_if(d, \"named like\"))) { return a + 1; }
        #else
        inline uint32_t em_fn(uint32_t a) { return a + 1; }
        inline uint32_t em_all(uint32_t a) { return a + 1; }
        inline uint32_t em_named(uint32_t a) { return a + 1; }
        inline uint32_t em_obj(uint32_t b) { return b + 1; }
        inline uint32_t em_redef(uint32_t b) { return b + 1; }
        inline uint32_t em_paste(uint32_t count) { return count + 1; }
        inline uint32_t em_like(uint32_t a) { return a + 1; }
        #endif
        inline uint32_t em_kept(uint32_t a) { return a + 2; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::em_kept(1), 3);
        },
        quote! { generate_all!() },
        None,
        Some(make_string_finder(vec![
            "condition (\\\"positive\\\") goes through the macro `c`".to_string(),
            "condition (\\\"all\\\") goes through the macro `__VA_ARGS__`".to_string(),
            "condition (\\\"named\\\") goes through the macro `d`".to_string(),
            "condition (\\\"positive\\\") goes through the macro `EM_POSITIVE`".to_string(),
            "condition (\\\"redefined\\\") goes through the macro `EM_CHECK`".to_string(),
            "condition (\\\"pasted\\\") goes through the macro `EM_PASTE`".to_string(),
            "condition (\\\"named like\\\") goes through the macro `d`".to_string(),
        ])),
        None,
    );
    run_test_expect_fail_with_error_ex(
        "",
        hdr,
        quote! {},
        quote! { generate!("em_fn") },
        "ConditionThroughMacro",
    );
}

/// `enable_if` conditions spelled through macros which name none of the
/// function's parameters: an object-like macro standing for a constant, a
/// function-like one given it, and a type named like a parameter of a macro
/// which writes no `enable_if`.
/// Each binds through a wrapper. clang spellings, so GCC and MSVC get the
/// plain declarations.
#[test]
fn test_enable_if_through_a_macro_naming_no_parameter_binds() {
    let hdr = indoc! {"
        #include <cstdint>
        #define EB_ID(EB_T) EB_T
        #define EB_LIMIT 10
        #define EB_TWICE(x) ((x) * 2)
        struct EB_T { uint32_t v; };
        #if defined(__clang__)
        inline uint32_t eb_sized(uint32_t a) __attribute__((enable_if(sizeof(EB_T) > 0, \"sized\"))) { return a + 1; }
        inline uint32_t eb_limited(uint32_t a) __attribute__((enable_if(EB_LIMIT > 0, \"limit\"))) { return a + 2; }
        inline uint32_t eb_twice(uint32_t a) __attribute__((enable_if(EB_TWICE(EB_LIMIT) > 0, \"twice\"))) { return a + 3; }
        #else
        inline uint32_t eb_sized(uint32_t a) { return a + 1; }
        inline uint32_t eb_limited(uint32_t a) { return a + 2; }
        inline uint32_t eb_twice(uint32_t a) { return a + 3; }
        #endif
    "};
    let rs = quote! {
        assert_eq!(ffi::eb_sized(1), 2);
        assert_eq!(ffi::eb_limited(1), 3);
        assert_eq!(ffi::eb_twice(1), 4);
    };
    run_test("", hdr, rs, &["eb_sized", "eb_limited", "eb_twice"], &[]);
}

/// A function carrying an attribute autocxx does not know goes through a C++
/// wrapper, which works whatever the attribute says about the function's
/// address.
#[test]
fn test_unknown_attribute_binds_through_a_wrapper() {
    let hdr = indoc! {"
        #include <cstdint>
        #if defined(__GNUC__)
        __attribute__((no_instrument_function)) inline uint32_t un_fn(uint32_t a) { return a + 1; }
        #else
        inline uint32_t un_fn(uint32_t a) { return a + 1; }
        #endif
    "};
    let rs = quote! {
        assert_eq!(ffi::un_fn(1), 2);
    };
    // MSVC reads the plain declaration, which needs no wrapper.
    let checker = (!cfg!(target_env = "msvc"))
        .then(|| make_string_finder(vec!["un_fn_autocxx_wrapper".to_string()]));
    run_test_ex(
        "",
        hdr,
        rs,
        quote! { generate!("un_fn") },
        None,
        checker,
        None,
    );
}

/// `diagnose_if` in its error form binds: a wrapper's call passes its
/// arguments on, which no condition on their values can be checked against.
/// And a function `availability` says was introduced after the deployment
/// target binds without the generated C++ warning about its unguarded use.
#[test]
fn test_diagnose_if_and_availability_introduced_bind() {
    let hdr = indoc! {"
        #include <cstdint>
        #if defined(__clang__)
        inline uint32_t dg_fn(uint32_t a) __attribute__((diagnose_if(a == 0, \"zero\", \"error\"))) { return a + 1; }
        __attribute__((availability(macos, introduced = 99))) inline uint32_t av_new(uint32_t a) { return a + 2; }
        __attribute__((availability(ios, introduced = 99))) inline uint32_t av_ios(uint32_t a) { return a + 3; }
        #else
        inline uint32_t dg_fn(uint32_t a) { return a + 1; }
        inline uint32_t av_new(uint32_t a) { return a + 2; }
        inline uint32_t av_ios(uint32_t a) { return a + 3; }
        #endif
    "};
    let rs = quote! {
        assert_eq!(ffi::dg_fn(1), 2);
        assert_eq!(ffi::av_new(1), 3);
        assert_eq!(ffi::av_ios(1), 4);
    };
    run_test("", hdr, rs, &["dg_fn", "av_new", "av_ios"], &[]);
}

/// `[[nodiscard]]`, with and without a message, and GNU's
/// `warn_unused_result`, on functions, a method, a constructor, a class and an
/// enum. C++20, for `nodiscard`'s message.
const NODISCARD_HDR: &str = indoc! {"
    #include <cstdint>
    [[nodiscard]] inline uint32_t nd_plain() { return 1; }
    [[nodiscard(\"check the count\")]] inline uint32_t nd_msg() { return 2; }
    #if defined(__GNUC__)
    __attribute__((warn_unused_result)) inline uint32_t nd_gnu() { return 3; }
    #else
    [[nodiscard]] inline uint32_t nd_gnu() { return 3; }
    #endif
    class nd_Cls {
    public:
        [[nodiscard(\"made for keeping\")]] nd_Cls() {}
        [[nodiscard(\"read the size\")]] uint32_t size() const { return 4; }
        ~nd_Cls() {}
    };
    struct [[nodiscard(\"a status\")]] nd_Status { uint32_t code; };
    inline nd_Status nd_status() { return nd_Status{5}; }
    enum class [[nodiscard(\"an outcome\")]] nd_Outcome { good, bad };
    inline nd_Outcome nd_outcome() { return nd_Outcome::good; }
    class [[nodiscard(\"a handle\")]] nd_Handle {
    public:
        nd_Handle() {}
        ~nd_Handle() {}
        uint32_t id() const { return 6; }
    };
    inline nd_Handle nd_handle() { return nd_Handle(); }
"};

fn nodiscard_directives() -> proc_macro2::TokenStream {
    directives_from_lists(
        &[
            "nd_plain",
            "nd_msg",
            "nd_gnu",
            "nd_Cls",
            "nd_status",
            "nd_Outcome",
            "nd_outcome",
            "nd_Handle",
            "nd_handle",
        ],
        &["nd_Status"],
        None,
    )
}

/// Each result Rust drops is reported with C++'s message, and a constructor's
/// recipe says both what C++ wrote and that it constructs nothing yet.
#[test]
fn test_nodiscard_results_must_be_used() {
    let rs = quote! {
        #[deny(unused_must_use)]
        fn drops_them() {
            ffi::nd_plain();
            ffi::nd_msg();
            ffi::nd_gnu();
            ffi::nd_Cls::new();
            ffi::nd_Cls::new().within_unique_ptr().size();
            ffi::nd_status();
            ffi::nd_outcome();
        }
        drops_them();
    };
    let Some(err) = do_run_test(
        "",
        NODISCARD_HDR,
        rs,
        nodiscard_directives(),
        make_cpp20_adder(),
        None,
        None,
        "unsafe_ffi",
        None,
    )
    .expect_failure("dropping a nodiscard result should be an error under deny(unused_must_use)") else {
        return;
    };
    let reported = format!("{err:?}");
    // Nothing but the lint fails the build.
    assert!(!reported.contains("error[E"), "{reported}");
    for expected in [
        "`nd_plain` that must be used",
        "`nd_msg` that must be used",
        "note: check the count",
        "`nd_gnu` that must be used",
        "note: made for keeping; this is a recipe for constructing a C++ object",
        "size` that must be used",
        "note: read the size",
        "`root::nd_Status` that must be used",
        "note: a status",
        "`root::nd_Outcome` that must be used",
        "note: an outcome",
    ] {
        assert!(reported.contains(expected), "no `{expected}` in {reported}");
    }
}

/// The same used where they must be: the generated code drops none of them.
#[test]
fn test_nodiscard_results_used() {
    let rs = quote! {
        assert_eq!(ffi::nd_plain(), 1);
        assert_eq!(ffi::nd_msg(), 2);
        assert_eq!(ffi::nd_gnu(), 3);
        let c = ffi::nd_Cls::new().within_unique_ptr();
        assert_eq!(c.size(), 4);
        assert_eq!(ffi::nd_status().code, 5);
        assert!(ffi::nd_outcome() == ffi::nd_Outcome::good);
        assert_eq!(ffi::nd_handle().within_unique_ptr().id(), 6);
    };
    do_run_test(
        "",
        NODISCARD_HDR,
        rs,
        nodiscard_directives(),
        make_cpp20_adder(),
        None,
        None,
        "unsafe_ffi",
        Some(quote! {
            #![deny(unused_must_use)]
        }),
    )
    .expect("the bindings should build without dropping a result of their own");
}

const HIDDEN_HDR: &str = indoc! {"
    #include <cstdint>
    #if defined(_WIN32)
    #define HV_HIDDEN
    #else
    #define HV_HIDDEN __attribute__((visibility(\"hidden\")))
    #endif
    HV_HIDDEN inline uint32_t hv_inline() { return 1; }
    HV_HIDDEN uint32_t hv_elsewhere();
    class HV_HIDDEN hv_Cls {
    public:
        hv_Cls() {}
        uint32_t get() const { return 2; }
        uint32_t far() const;
        static inline uint32_t k = 3;
        static uint32_t far_k;
        static const uint32_t kc = 8;
        static thread_local uint32_t tl_far;
    };
    HV_HIDDEN extern thread_local uint32_t hv_tl;
    #if !defined(_WIN32)
    #pragma GCC visibility push(hidden)
    #endif
    inline uint32_t hv_pushed() { return 4; }
    #if !defined(_WIN32)
    #pragma GCC visibility pop
    #endif
"};

const HIDDEN_CXX: &str = indoc! {"
    uint32_t hv_elsewhere() { return 5; }
    uint32_t hv_Cls::far() const { return 6; }
    uint32_t hv_Cls::far_k = 7;
    thread_local uint32_t hv_Cls::tl_far = 9;
    thread_local uint32_t hv_tl = 10;
"};

const HIDDEN_NOTE: &str = "C++ gives it hidden visibility and declares it without defining it, so only the binary which defines it can link to it";

/// What C++ defines in the header binds whatever its visibility: the inline
/// function, the class's methods and inline static member, and a function
/// under `#pragma GCC visibility`. What it only declares hidden is left out
/// with a note, as nothing outside the binary defining it can link to it.
/// Windows has no visibility, so there everything binds.
#[test]
fn test_hidden_visibility_declarations_under_generate_all() {
    let rs = if cfg!(windows) {
        quote! {
            assert_eq!(ffi::hv_inline(), 1);
            let c = ffi::hv_Cls::new().within_unique_ptr();
            assert_eq!(c.get(), 2);
            assert_eq!(c.far(), 6);
            assert_eq!(unsafe { ffi::hv_Cls::k() }, 3);
            assert_eq!(ffi::hv_pushed(), 4);
            assert_eq!(ffi::hv_elsewhere(), 5);
            assert_eq!(unsafe { ffi::hv_Cls::far_k() }, 7);
            assert_eq!(unsafe { *ffi::hv_Cls::tl_far() }, 9);
            assert_eq!(unsafe { *ffi::hv_tl() }, 10);
        }
    } else {
        quote! {
            assert_eq!(ffi::hv_inline(), 1);
            assert_eq!(ffi::hv_Cls::new().within_unique_ptr().get(), 2);
            assert_eq!(unsafe { ffi::hv_Cls::k() }, 3);
            assert_eq!(ffi::hv_Cls::kc, 8);
            assert_eq!(ffi::hv_pushed(), 4);
        }
    };
    let checker = (!cfg!(windows))
        .then(|| -> autocxx_integration_tests::CodeChecker { Box::new(HiddenNotes) });
    run_test_ex(
        HIDDEN_CXX,
        HIDDEN_HDR,
        rs,
        quote! { generate_all!() },
        make_cpp17_adder(),
        checker,
        None,
    );
}

/// A note on each of the hidden declarations only declared: `hv_elsewhere`,
/// `hv_Cls::far`, `hv_Cls::far_k`, `hv_Cls::tl_far` and `hv_tl`.
struct HiddenNotes;

impl autocxx_integration_tests::CodeCheckerFns for HiddenNotes {
    fn check_rust(&self, rs: syn::File) -> Result<(), autocxx_integration_tests::TestError> {
        use quote::ToTokens;
        let text = rs.to_token_stream().to_string();
        // Each note is the doc of the item standing in for the declaration:
        // `pub struct name` or `const fn name`.
        let noted: Vec<&str> = text
            .match_indices(HIDDEN_NOTE)
            .filter_map(|(at, _)| {
                let after = text.get(at..)?;
                let item = after.find("struct ").map(|i| i + 7);
                let function = after.find("fn ").map(|i| i + 3);
                let start = item.into_iter().chain(function).min()?;
                after.get(start..)?.split_whitespace().next()
            })
            .collect();
        let missing: Vec<&str> = ["hv_elsewhere", "far", "far_k", "tl_far", "hv_tl"]
            .into_iter()
            .filter(|name| !noted.contains(name))
            .collect();
        if missing.is_empty() {
            Ok(())
        } else {
            Err(autocxx_integration_tests::TestError::RsCodeExaminationFail(
                format!("no hidden-visibility note for {missing:?}, only for {noted:?}"),
            ))
        }
    }
}

/// A hidden function declared without a definition named by a directive is
/// refused with the note, rather than bound into a link which fails.
#[test]
fn test_hidden_function_defined_elsewhere_is_refused() {
    if cfg!(windows) {
        do_run_test(
            HIDDEN_CXX,
            HIDDEN_HDR,
            quote! { assert_eq!(ffi::hv_elsewhere(), 5); },
            quote! { generate!("hv_elsewhere") },
            make_cpp17_adder(),
            None,
            None,
            "unsafe_ffi",
            None,
        )
        .expect("Windows has no hidden visibility, so the function binds");
    } else {
        run_test_expect_fail_with_error_modified(
            HIDDEN_CXX,
            HIDDEN_HDR,
            quote! {},
            quote! { generate!("hv_elsewhere") },
            make_cpp17_adder(),
            HIDDEN_NOTE,
        );
    }
}

const NO_UNIQUE_ADDRESS_HDR: &str = indoc! {"
    #include <cstdint>
    #if defined(_MSC_VER)
    #define NU_OVERLAP [[msvc::no_unique_address]]
    #else
    #define NU_OVERLAP [[no_unique_address]]
    #endif
    struct nu_Empty {};
    struct nu_Pod {
        NU_OVERLAP nu_Empty e;
        uint32_t x;
    };
    inline nu_Pod nu_pod() { return nu_Pod{{}, 9}; }
    class nu_Cls {
    public:
        nu_Cls() : x(8) {}
        uint32_t get() const { return x; }
        NU_OVERLAP nu_Empty e;
        uint32_t x;
        ~nu_Cls() {}
    };
    struct nu_Head {
        nu_Head() : i(1), c(2) {}
        uint32_t i;
        uint8_t c;
    };
    class nu_Tail {
    public:
        nu_Tail() : d(3) {}
        uint8_t get() const { return d; }
        NU_OVERLAP nu_Head h;
        uint8_t d;
    };
    class nu_Outer : public nu_Tail {
    public:
        uint32_t inner() const { return held.get(); }
        nu_Cls held;
    };
    inline uint32_t nu_cls_size() { return sizeof(nu_Cls); }
    inline uint32_t nu_outer_size() { return sizeof(nu_Outer); }
    inline uint32_t nu_tail_size() { return sizeof(nu_Tail); }
    inline uint32_t nu_tail_align() { return alignof(nu_Tail); }
"};

fn no_unique_address_directives() -> proc_macro2::TokenStream {
    directives_from_lists(
        &[
            "nu_Pod",
            "nu_pod",
            "nu_Cls",
            "nu_Tail",
            "nu_cls_size",
            "nu_tail_size",
            "nu_tail_align",
            "nu_Outer",
            "nu_outer_size",
        ],
        &[],
        None,
    )
}

/// A class with a `[[no_unique_address]]` member binds opaque with the size
/// and alignment C++ gives it, an empty member taking no room and another's
/// tail padding holding the next member; so does one holding such a class as
/// a member or a base.
#[test]
fn test_no_unique_address_members_keep_the_cpp_layout() {
    let rs = quote! {
        let c = ffi::nu_Cls::new().within_unique_ptr();
        assert_eq!(c.get(), 8);
        assert_eq!(std::mem::size_of::<ffi::nu_Cls>(), ffi::nu_cls_size() as usize);
        assert_eq!(std::mem::align_of::<ffi::nu_Cls>(), 4);
        let t = ffi::nu_Tail::new().within_unique_ptr();
        assert_eq!(t.get(), 3);
        assert_eq!(std::mem::size_of::<ffi::nu_Tail>(), ffi::nu_tail_size() as usize);
        assert_eq!(std::mem::align_of::<ffi::nu_Tail>(), ffi::nu_tail_align() as usize);
        let o = ffi::nu_Outer::new().within_unique_ptr();
        assert_eq!(o.inner(), 8);
        assert_eq!(std::mem::size_of::<ffi::nu_Outer>(), ffi::nu_outer_size() as usize);
        moveit! { let m = ffi::nu_Cls::new(); }
        assert_eq!(m.get(), 8);
        let p = ffi::nu_pod().within_unique_ptr();
        assert_eq!(p.x(), 9);
    };
    run_test_ex(
        "",
        NO_UNIQUE_ADDRESS_HDR,
        rs,
        no_unique_address_directives(),
        make_cpp20_adder(),
        None,
        None,
    );
}

/// A class holding such classes keeps C++'s layout where nothing else names
/// them.
#[test]
fn test_no_unique_address_holder_alone_keeps_the_cpp_layout() {
    let rs = quote! {
        let o = ffi::nu_Outer::new().within_unique_ptr();
        assert_eq!(o.inner(), 8);
        assert_eq!(std::mem::size_of::<ffi::nu_Outer>(), ffi::nu_outer_size() as usize);
    };
    run_test_ex(
        "",
        NO_UNIQUE_ADDRESS_HDR,
        rs,
        quote! { generate!("nu_Outer") generate!("nu_outer_size") },
        make_cpp20_adder(),
        None,
        None,
    );
}

/// The same member in a struct asked for as POD is refused with a note: no
/// Rust field can sit where C++ may place it.
#[test]
fn test_no_unique_address_member_is_refused_in_a_pod() {
    run_test_expect_fail_with_error_modified(
        "",
        NO_UNIQUE_ADDRESS_HDR,
        quote! {},
        quote! { generate_pod!("nu_Pod") generate!("nu_pod") },
        make_cpp20_adder(),
        "Type nu_Pod could not be POD because its member `e` is `[[no_unique_address]]`",
    );
}

const LIFETIME_HDR: &str = indoc! {"
    #include <cstdint>
    #if defined(__clang__)
    #define LB [[clang::lifetimebound]]
    #else
    #define LB
    #endif
    #define LB_ALIAS LB
    #define LB_NOT noexcept(sizeof(\"lifetimebound\") > 0)
    #define LB_LATER
    #if defined(__clang__) && __has_cpp_attribute(clang::lifetime_capture_by)
    #define LB_CAPTURE(x) [[clang::lifetime_capture_by(x)]]
    constexpr uint32_t lb_capture_seen = 1;
    #else
    #define LB_CAPTURE(x)
    constexpr uint32_t lb_capture_seen = 0;
    #endif
    class lb_Cls {
    public:
        lb_Cls() : v(7) {}
        const uint32_t& pick(const uint32_t& a LB, const uint32_t& b) const {
            (void)b;
            return a;
        }
        const uint32_t& choose(const uint32_t& a) const LB {
            (void)a;
            return v;
        }
        const uint32_t& nested(const uint32_t& a) const LB_ALIAS {
            (void)a;
            return v;
        }
        const uint32_t& ternary(const uint32_t& a) const noexcept(true ? true : false) LB {
            (void)a;
            return v;
        }
        const uint32_t& not_marked(const uint32_t& a) const LB_NOT {
            return a;
        }
        const uint32_t& later(const uint32_t& a) const LB_LATER {
            return a;
        }
    #if defined(__clang__)
        const uint32_t& spelled(const uint32_t& a) const [[clang::lifetimebound]] {
            (void)a;
            return v;
        }
        const uint32_t& in_using(const uint32_t& a) const [[using clang: lifetimebound]] {
            (void)a;
            return v;
        }
    #pragma clang diagnostic push
    #pragma clang diagnostic ignored \"-Wunknown-attributes\"
        const uint32_t& vendor(const uint32_t& a) const [[vendor::lifetimebound]] {
            return a;
        }
        const uint32_t& late_scope(const uint32_t& a) const [[using lb_late: lifetimebound]] {
            return a;
        }
    #pragma clang diagnostic pop
    #else
        const uint32_t& spelled(const uint32_t& a) const {
            (void)a;
            return v;
        }
        const uint32_t& in_using(const uint32_t& a) const {
            (void)a;
            return v;
        }
        const uint32_t& vendor(const uint32_t& a) const {
            return a;
        }
        const uint32_t& late_scope(const uint32_t& a) const {
            return a;
        }
    #endif
        uint32_t v;
    };
    #undef LB_LATER
    #define LB_LATER LB
    #define lb_late clang
    inline const uint32_t& lb_pick(const uint32_t& a LB, const uint32_t& b) {
        (void)b;
        return a;
    }
    inline const uint32_t& lb_either(const uint32_t& a LB, const uint32_t& b LB, bool first) {
        return first ? a : b;
    }
    class lb_Keeper {
    public:
        lb_Keeper() : p(nullptr) {}
        void keep(const uint32_t& x LB_CAPTURE(this)) { p = &x; }
        uint32_t read() const { return *p; }
    private:
        const uint32_t* p;
    };
"};

fn lifetime_directives() -> proc_macro2::TokenStream {
    directives_from_lists(
        &[
            "lb_Cls",
            "lb_pick",
            "lb_either",
            "lb_Keeper",
            "lb_capture_seen",
        ],
        &[],
        None,
    )
}

/// `[[clang::lifetimebound]]` says which references a returned one borrows
/// from, where several are passed: a parameter, `this` or both of two, spelled
/// out, in a `using clang:` list or through macros. The result outlives every
/// other argument.
#[test]
fn test_lifetimebound_says_what_a_reference_borrows_from() {
    let rs = quote! {
        let c = ffi::lb_Cls::new().within_unique_ptr();
        let a = 1u32;
        let picked = {
            let b = 2u32;
            ffi::lb_pick(&a, &b)
        };
        assert_eq!(*picked, 1);
        let b = 2u32;
        assert_eq!(*ffi::lb_either(&a, &b, false), 2);
        let member = {
            let b = 2u32;
            c.pick(&a, &b)
        };
        assert_eq!(*member, 1);
        let chosen = {
            let a = 3u32;
            c.choose(&a)
        };
        assert_eq!(*chosen, 7);
        let spelled = {
            let a = 3u32;
            c.spelled(&a)
        };
        assert_eq!(*spelled, 7);
        let nested = {
            let a = 3u32;
            c.nested(&a)
        };
        assert_eq!(*nested, 7);
        let ternary = {
            let a = 3u32;
            c.ternary(&a)
        };
        assert_eq!(*ternary, 7);
        let in_using = {
            let a = 3u32;
            c.in_using(&a)
        };
        assert_eq!(*in_using, 7);
    };
    // `lifetimebound` in a string, another vendor's, from a macro defined
    // again after the method or under a scope a later macro names says
    // nothing.
    run_test_ex(
        "",
        LIFETIME_HDR,
        rs,
        lifetime_directives(),
        make_cpp17_adder(),
        Some(make_string_finder(
            ["not_marked", "vendor", "later", "late_scope"]
                .iter()
                .map(|method| {
                    format!(
                        "lb_Cls::{method} has a reference return value, but >1 input reference parameters"
                    )
                })
                .collect(),
        )),
        None,
    );
}

/// The returned reference borrows from nothing but what C++ marks: holding
/// it past the marked argument does not compile.
#[test]
fn test_lifetimebound_result_does_not_outlive_its_source() {
    let rs = quote! {
        let b = 2u32;
        let picked = {
            let a = 1u32;
            ffi::lb_pick(&a, &b)
        };
        assert_eq!(*picked, 1);
    };
    let Some(err) = do_run_test(
        "",
        LIFETIME_HDR,
        rs,
        lifetime_directives(),
        make_cpp17_adder(),
        None,
        None,
        "unsafe_ffi",
        None,
    )
    .expect_failure("a reference borrowed from `a` cannot outlive it") else {
        return;
    };
    let reported = format!("{err:?}");
    assert!(reported.contains("error[E0597]"), "{reported}");
}

/// Under libclang which knows `[[clang::lifetime_capture_by]]` the function
/// is `unsafe`, saying what its caller promises; with an older one C++ wrote
/// nothing and the function binds as it always did.
struct CaptureChecker;

impl autocxx_integration_tests::CodeCheckerFns for CaptureChecker {
    fn check_rust(&self, rs: syn::File) -> Result<(), autocxx_integration_tests::TestError> {
        use quote::ToTokens;
        let generated = rs.to_token_stream().to_string();
        // The constant the header defines as libclang evaluates it.
        let seen = generated
            .split("lb_capture_seen :")
            .nth(1)
            .and_then(|rest| rest.split(';').next())
            .is_some_and(|definition| definition.trim_end().ends_with("= 1"));
        let marked = generated.contains("unsafe fn keep")
            && generated.contains("keeps a reference to an argument");
        if seen == marked {
            Ok(())
        } else {
            Err(autocxx_integration_tests::TestError::RsCodeExaminationFail(
                format!("lifetime_capture_by seen: {seen}, keep marked unsafe: {marked}"),
            ))
        }
    }
}

#[test]
fn test_lifetime_capture_by_makes_the_function_unsafe() {
    let rs = quote! {
        let mut k = ffi::lb_Keeper::new().within_unique_ptr();
        let x = 5u32;
        unsafe { k.pin_mut().keep(&x) };
        assert_eq!(k.read(), 5);
    };
    run_test_ex(
        "",
        LIFETIME_HDR,
        rs,
        lifetime_directives(),
        make_cpp17_adder(),
        Some(Box::new(CaptureChecker)),
        None,
    );
}

/// Clang's nullability qualifiers leave a pointer a raw pointer, which Rust
/// lets be null whatever C++ promises, as `nonnull` does.
#[test]
fn test_nullability_qualifiers_leave_pointers_raw() {
    let hdr = indoc! {"
        #include <cstdint>
        #if defined(__clang__)
        #define NN_NONNULL _Nonnull
        #define NN_NULLABLE _Nullable
        #else
        #define NN_NONNULL
        #define NN_NULLABLE
        #endif
        inline uint32_t nn_read(const uint32_t* NN_NONNULL p) { return *p; }
        inline const uint32_t* NN_NULLABLE nn_maybe(const uint32_t* NN_NULLABLE p) { return p; }
    "};
    let rs = quote! {
        let value = 6u32;
        assert_eq!(unsafe { ffi::nn_read(&value) }, 6);
        assert!(unsafe { ffi::nn_maybe(std::ptr::null()) }.is_null());
    };
    run_test("", hdr, rs, &["nn_read", "nn_maybe"], &[]);
}
