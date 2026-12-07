// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use indoc::indoc;

/// What a wrapper handing C++ a function pointer needs. The bridge carries
/// the pointer as a `void*`, which is sound only where the two are the same
/// size; the `static_assert` refuses to compile anywhere they are not.
pub(super) static FUNCTION_POINTER_PRELUDE: &str = indoc! {"
    #ifndef AUTOCXX_FUNCTION_POINTER_PRELUDE
    #define AUTOCXX_FUNCTION_POINTER_PRELUDE
    static_assert(sizeof(void*) == sizeof(void (*)()),
                  \"autocxx passes a function pointer as a void*, which is a different size on this target\");
    #endif // AUTOCXX_FUNCTION_POINTER_PRELUDE
"};
