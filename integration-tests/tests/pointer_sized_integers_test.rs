// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The pointer-sized integer typedefs, which bind as Rust's `isize` and
//! `usize`. `isize` is as wide as a pointer on every target, as `ptrdiff_t` and
//! `intptr_t` are, so nothing here depends on the width.

use autocxx_integration_tests::run_test;
use indoc::indoc;
use quote::quote;

/// `ptrdiff_t`, `intptr_t` and `uintptr_t` as a parameter, a return type, a
/// pointer, a reference and a `generate_pod!` field.
#[test]
fn test_pointer_sized_integers_in_every_position() {
    let hdr = indoc! {"
        #include <stddef.h>
        #include <stdint.h>
        inline ptrdiff_t pz_advance(ptrdiff_t d) { return d - 1; }
        inline intptr_t pz_negate(intptr_t v) { return -v; }
        inline uintptr_t pz_twice(uintptr_t v) { return v * 2; }
        inline ptrdiff_t* pz_bump(ptrdiff_t* p) { *p += 1; return p; }
        inline intptr_t pz_read(const intptr_t& r) { return r; }
        inline intptr_t* pz_bump_i(intptr_t* p) { *p += 2; return p; }
        inline uintptr_t* pz_bump_u(uintptr_t* p) { *p += 3; return p; }
        inline ptrdiff_t pz_read_d(const ptrdiff_t& r) { return r; }
        inline uintptr_t pz_read_u(const uintptr_t& r) { return r; }
        struct pz_Pod { ptrdiff_t d; intptr_t i; uintptr_t u; };
        inline intptr_t pz_sum(pz_Pod p) {
            return p.d + p.i + static_cast<intptr_t>(p.u);
        }
    "};
    let rs = quote! {
        let d: isize = -3;
        let advanced: isize = ffi::pz_advance(d);
        assert_eq!(advanced, -4);
        let negated: isize = ffi::pz_negate(5);
        assert_eq!(negated, -5);
        let twice: usize = ffi::pz_twice(21);
        assert_eq!(twice, 42);
        let mut v: isize = 1;
        let bumped: *mut isize = unsafe { ffi::pz_bump(&mut v) };
        assert_eq!(unsafe { *bumped }, 2);
        let r: isize = 9;
        assert_eq!(ffi::pz_read(&r), 9);
        assert_eq!(ffi::pz_read_d(&r), 9);
        let bumped: *mut isize = unsafe { ffi::pz_bump_i(&mut v) };
        assert_eq!(unsafe { *bumped }, 4);
        let mut u: usize = 1;
        let bumped: *mut usize = unsafe { ffi::pz_bump_u(&mut u) };
        assert_eq!(unsafe { *bumped }, 4);
        assert_eq!(ffi::pz_read_u(&u), 4);
        let pod = ffi::pz_Pod { d: 1, i: 2, u: 3 };
        assert_eq!(ffi::pz_sum(pod), 6);
    };
    run_test(
        "",
        hdr,
        rs,
        &[
            "pz_advance",
            "pz_negate",
            "pz_twice",
            "pz_bump",
            "pz_read",
            "pz_bump_i",
            "pz_bump_u",
            "pz_read_d",
            "pz_read_u",
            "pz_sum",
        ],
        &["pz_Pod"],
    );
}

/// `ssize_t` is POSIX and binds as `isize` too. The MSVC library declares
/// none, so a header using it does not compile there and the test does not
/// run; MinGW declares it and binds it the same way.
#[test]
#[cfg(not(target_env = "msvc"))]
fn test_ssize_t_binds_as_isize() {
    let hdr = indoc! {"
        #include <sys/types.h>
        inline ssize_t pz_count_of(ssize_t n) { return n + 1; }
        struct pz_PodS { ssize_t s; };
        inline ssize_t pz_get(pz_PodS p) { return p.s; }
    "};
    let rs = quote! {
        let n: isize = -2;
        let counted: isize = ffi::pz_count_of(n);
        assert_eq!(counted, -1);
        assert_eq!(ffi::pz_get(ffi::pz_PodS { s: 11 }), 11);
    };
    run_test("", hdr, rs, &["pz_count_of", "pz_get"], &["pz_PodS"]);
}
