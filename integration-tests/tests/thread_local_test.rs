// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Variables C++ declares `thread_local`.

use autocxx_integration_tests::{run_test, run_test_expect_fail_with_error};
use indoc::indoc;
use quote::quote;

const HDR: &str = indoc! {"
    #include <cstdint>
    extern thread_local int32_t tl_count;
    extern int32_t tl_shared;
    inline int32_t tl_read() { return tl_count; }
"};

const CPP: &str = indoc! {"
    thread_local int32_t tl_count = 4;
    int32_t tl_shared = 5;
"};

/// Naming one is refused: the static autocxx would re-export does not reach
/// the calling thread's object.
#[test]
fn test_thread_local_variable_is_refused() {
    run_test_expect_fail_with_error(
        CPP,
        HDR,
        quote! {},
        &["tl_count"],
        &[],
        "The C++ variable tl_count is `thread_local`",
    );
}

/// The rest of the header is unaffected.
#[test]
fn test_thread_local_variable_leaves_the_rest() {
    run_test(
        CPP,
        HDR,
        quote! {
            assert_eq!(ffi::tl_read(), 4);
            assert_eq!(unsafe { ffi::tl_shared }, 5);
        },
        &["tl_read", "tl_shared"],
        &[],
    );
}
