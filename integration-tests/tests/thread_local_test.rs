// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Variables C++ declares `thread_local`, each reached through an accessor
//! returning a pointer to the calling thread's object.

use crate::code_checkers::{make_string_finder, CppMatcher};
use autocxx_integration_tests::{
    directives_from_lists, run_test, run_test_ex, run_test_expect_fail_with_error,
};
use indoc::indoc;
use quote::quote;

const HDR: &str = indoc! {"
    #include <cstdint>
    #include <string>
    extern thread_local int32_t tl_count;
    extern const thread_local int32_t tl_limit;
    extern int32_t tl_shared;
    inline int32_t tl_read() { return tl_count; }
    namespace tl {
    extern thread_local std::string name;
    }
"};

const CPP: &str = indoc! {"
    thread_local int32_t tl_count = 4;
    const thread_local int32_t tl_limit = 6;
    int32_t tl_shared = 5;
    namespace tl {
    thread_local std::string name = \"initial\";
    }
"};

/// Each thread reaches its own object: a write on one thread is not seen on
/// another, and C++ on the calling thread sees the calling thread's.
#[test]
fn test_thread_local_variable_is_per_thread() {
    let rs = quote! {
        let mine: *mut i32 = ffi::tl_count();
        unsafe { *mine = 10 };
        assert_eq!(ffi::tl_read(), 10);
        let theirs = std::thread::spawn(|| {
            let theirs = ffi::tl_count();
            let before = unsafe { *theirs };
            unsafe { *theirs = 20 };
            (before, ffi::tl_read())
        })
        .join()
        .expect("the thread finishes");
        assert_eq!(theirs, (4, 20));
        assert_eq!(unsafe { *mine }, 10);
        assert_eq!(unsafe { ffi::tl_shared }, 5);
    };
    run_test(CPP, HDR, rs, &["tl_count", "tl_read", "tl_shared"], &[]);
}

/// A `const` one comes back as a `*const`.
#[test]
fn test_const_thread_local_variable() {
    let rs = quote! {
        let accessor: fn() -> *const i32 = ffi::tl_limit;
        let limit = accessor();
        assert_eq!(unsafe { *limit }, 6);
    };
    run_test(CPP, HDR, rs, &["tl_limit"], &[]);
}

/// One of non-POD type comes back as a pointer to the opaque type.
#[test]
fn test_non_pod_thread_local_variable_in_a_namespace() {
    let rs = quote! {
        let name = unsafe { &*ffi::tl::name() };
        assert_eq!(name.to_str().expect("UTF-8"), "initial");
    };
    run_test(CPP, HDR, rs, &["tl::name"], &[]);
}

/// A function pointer is read through a getter, as any variable of function
/// pointer type is, which returns the calling thread's value.
#[test]
fn test_thread_local_function_pointer() {
    let hdr = indoc! {"
        #include <cstdint>
        inline int32_t one() { return 1; }
        inline int32_t two() { return 2; }
        extern thread_local int32_t (*tl_pick)();
        inline void tl_pick_two() { tl_pick = &two; }
    "};
    let rs = quote! {
        let theirs = std::thread::spawn(|| {
            ffi::tl_pick_two();
            let pick = unsafe { ffi::tl_pick() }.expect("a function");
            unsafe { pick() }
        })
        .join()
        .expect("the thread finishes");
        assert_eq!(theirs, 2);
        let mine = unsafe { ffi::tl_pick() }.expect("a function");
        assert_eq!(unsafe { mine() }, 1);
    };
    run_test(
        "thread_local int32_t (*tl_pick)() = &one;",
        hdr,
        rs,
        &["tl_pick", "tl_pick_two"],
        &[],
    );
}

/// A `static thread_local` function pointer constant is read through a
/// `static` getter, as the constant is.
#[test]
fn test_static_thread_local_function_pointer_constant() {
    let hdr = indoc! {"
        #include <cstdint>
        inline int32_t three() { return 3; }
        using Getter = int32_t (*)();
        inline Getter choose() { return &three; }
        static const thread_local Getter local_pick = choose();
    "};
    let rs = quote! {
        let pick = ffi::local_pick().expect("a function");
        assert_eq!(unsafe { pick() }, 3);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["local_pick"], &[], None),
        None,
        Some(Box::new(CppMatcher::new(
            &["static inline void* local_pick_autocxx_wrapper"],
            &[],
        ))),
        None,
    );
}

/// A `static thread_local` constant is the generated file's, one for each
/// thread, and its accessor is `static` as the constant is.
#[test]
fn test_static_thread_local_constant() {
    let hdr = indoc! {"
        #include <cstdint>
        inline int32_t compute() { return 3; }
        static const thread_local int32_t local_limit = compute();
    "};
    let rs = quote! {
        assert_eq!(unsafe { *ffi::local_limit() }, 3);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["local_limit"], &[], None),
        None,
        Some(Box::new(CppMatcher::new(
            &["static inline const ::int32_t* local_limit_autocxx_wrapper"],
            &[],
        ))),
        None,
    );
}

/// A `static thread_local` one C++ may write is turned down, as any other
/// variable with internal linkage C++ may write is.
#[test]
fn test_mutable_static_thread_local_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        static thread_local int32_t local_count = 0;
        inline int32_t next_local_count() { return ++local_count; }
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &["local_count"],
        &[],
        "The C++ variable local_count has internal linkage and is not `const`",
    );
}

/// A `thread_local` static data member has an accessor on its class.
#[test]
fn test_thread_local_static_data_member() {
    let cxx = indoc! {"
        thread_local int32_t Anna::per_thread = 7;
    "};
    let hdr = indoc! {"
        #include <cstdint>
        struct Anna {
            uint32_t a;
            static thread_local int32_t per_thread;
        };
        inline int32_t read_per_thread() { return Anna::per_thread; }
    "};
    let rs = quote! {
        let mine = ffi::Anna::per_thread();
        unsafe { *mine = 8 };
        assert_eq!(ffi::read_per_thread(), 8);
        let theirs = std::thread::spawn(|| unsafe { *ffi::Anna::per_thread() })
            .join()
            .expect("the thread finishes");
        assert_eq!(theirs, 7);
    };
    run_test_ex(
        cxx,
        hdr,
        rs,
        directives_from_lists(&["Anna", "read_per_thread"], &[], None),
        None,
        Some(make_string_finder(vec![
            "calling thread's object of the C++".to_string(),
        ])),
        None,
    );
}
