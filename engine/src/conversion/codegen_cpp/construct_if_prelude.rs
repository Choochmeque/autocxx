// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use indoc::indoc;

use super::silence_availability;

/// The names the prelude defines in the global namespace.
pub(super) const GLOBALS: &[&str] = &["autocxx_construct_if"];

/// Builds a `T` in place from the arguments only where the condition holds.
/// Deprecation is silenced as for the wrapper the constructor is called from.
///
/// Every copy or move constructor wrapper autocxx writes begins with a
/// `static_assert` of the same condition, naming the class. Where the
/// condition fails that assertion has already failed the build, and this keeps
/// the compiler from adding its own error about the deleted constructor to it.
/// The `false` arm is never part of a build which compiles.
pub(super) fn construct_if_prelude() -> String {
    format!(
        "#ifndef AUTOCXX_CONSTRUCT_IF_PRELUDE\n#define AUTOCXX_CONSTRUCT_IF_PRELUDE\n{}\n#endif // AUTOCXX_CONSTRUCT_IF_PRELUDE\n",
        silence_availability(CONSTRUCT_IF)
    )
}

static CONSTRUCT_IF: &str = indoc! {"
    template <bool> struct autocxx_construct_if {
      template <typename T, typename... A> static void construct(T* p, A&&... a) {
        ::new (static_cast<void*>(p)) T(::std::forward<A>(a)...);
      }
    };
    template <> struct autocxx_construct_if<false> {
      template <typename T, typename... A> static void construct(T*, A&&...) {}
    };"};
