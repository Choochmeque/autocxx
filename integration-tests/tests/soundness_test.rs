// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Safe Rust which used to reach undefined behaviour through generated code.

use autocxx_integration_tests::run_test;
use indoc::indoc;
use quote::quote;

/// Moving out of a null `UniquePtr` panics rather than forming a reference
/// to address zero.
#[test]
fn test_move_out_of_null_unique_ptr_panics() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Mv {
            Mv() : v(1) {}
            Mv(Mv&& other) : v(other.v) {}
            int32_t v;
        };
        inline int32_t take_mv(Mv m) { return m.v; }
    "};
    let rs = quote! {
        let null = std::panic::catch_unwind(|| {
            let p: cxx::UniquePtr<ffi::Mv> = cxx::UniquePtr::null();
            ffi::take_mv(as_mov(p))
        })
        .expect_err("moving out of a null UniquePtr did not panic");
        assert_eq!(
            null.downcast_ref::<&str>(),
            Some(&"Moved out of a NULL UniquePtr")
        );
        let direct = std::panic::catch_unwind(|| {
            use autocxx::moveit::AsMove;
            let p: cxx::UniquePtr<ffi::Mv> = cxx::UniquePtr::null();
            autocxx::moveit::slot!(#[dropping] storage);
            drop(p.as_move(storage));
        })
        .expect_err("moving out of a null UniquePtr did not panic");
        assert_eq!(
            direct.downcast_ref::<&str>(),
            Some(&"Moved out of a NULL UniquePtr")
        );
        let full = ffi::Mv::new().within_unique_ptr();
        assert_eq!(ffi::take_mv(as_mov(full)), 1);
    };
    run_test("", hdr, rs, &["Mv", "take_mv"], &[]);
}

/// Constructing in place never picks a user's placement `operator new` whose
/// argument the object pointer converts to.
#[test]
fn test_construction_ignores_user_placement_new() {
    let hdr = indoc! {"
        #include <cstddef>
        #include <cstdint>
        struct Pool {
            Pool() : v(7) {}
            Pool(const Pool& other) : v(other.v + 1) {}
            Pool(Pool&& other) : v(other.v) {}
            int32_t v;
        };
        inline int32_t& pool_news_counter() {
            static int32_t count = 0;
            return count;
        }
        inline void* operator new(std::size_t, Pool* pool) {
            ++pool_news_counter();
            return pool;
        }
        inline void operator delete(void*, Pool*) {}
        inline int32_t pool_news() { return pool_news_counter(); }
        inline int32_t pool_value(const Pool& pool) { return pool.v; }
        inline Pool make_pool() { return Pool(); }
    "};
    let rs = quote! {
        moveit! { let made = ffi::Pool::new(); }
        assert_eq!(ffi::pool_value(&made), 7);
        assert_eq!(ffi::pool_news(), 0);
        moveit! { let copied = autocxx::moveit::new::copy(&*made); }
        assert_eq!(ffi::pool_value(&copied), 8);
        assert_eq!(ffi::pool_news(), 0);
        moveit! { let moved = autocxx::moveit::new::mov(copied); }
        assert_eq!(ffi::pool_value(&moved), 8);
        assert_eq!(ffi::pool_news(), 0);
        let returned = ffi::make_pool().within_unique_ptr();
        assert_eq!(ffi::pool_value(&returned), 7);
        assert_eq!(ffi::pool_news(), 0);
    };
    run_test(
        "",
        hdr,
        rs,
        &["Pool", "pool_news", "pool_value", "make_pool"],
        &[],
    );
}
