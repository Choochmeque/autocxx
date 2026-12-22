// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use indoc::indoc;

/// The template the prelude defines in the global namespace.
pub const SCOPE: &str = "autocxx_scope";

/// The names the prelude defines in the global namespace.
pub(super) const GLOBALS: &[&str] = &[SCOPE];

/// Names a class as a type, so that a name inside it is looked up through
/// `autocxx_scope<C>::type::` rather than along `C::`. MSVC checks access
/// along a nested-name-specifier passing through a class a using-declaration
/// exposes as if it passed through the base's name for it, which the base
/// may keep protected: see
/// [`super::type_to_cpp::UnshadowingAlias`].
pub(super) static SCOPE_PRELUDE: &str = indoc! {"
    #ifndef AUTOCXX_SCOPE_PRELUDE
    #define AUTOCXX_SCOPE_PRELUDE
    template <typename T> struct autocxx_scope { typedef T type; };
    #endif // AUTOCXX_SCOPE_PRELUDE
"};
