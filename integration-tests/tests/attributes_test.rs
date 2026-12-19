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

use crate::builder_modifiers::make_cpp17_adder;
use crate::code_checkers::make_string_finder;
use autocxx_integration_tests::{
    directives_from_lists, run_test, run_test_ex, run_test_expect_fail_with_error_ex,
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
