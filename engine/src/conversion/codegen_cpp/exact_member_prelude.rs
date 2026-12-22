// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use indoc::indoc;

/// The names the prelude defines in the global namespace.
pub(super) const GLOBALS: &[&str] = &["autocxx_exact_member"];

/// Selects the member of a base's function type among those `&Importer::name`
/// names, where `Importer` brings them in with a using-declaration.
///
/// C++ gives such a member its type in the base, `Function Base::*`, while
/// MSVC gives it `Function Importer::*`, and neither converts to the other
/// in every case: MSVC converts no pointer to a member of a derived class to
/// one of its base implicitly, and C++ converts none from a virtual base to a
/// derived class. `of` is overloaded on both, so each compiler selects the
/// member by the overload which takes its own type unchanged. Either result
/// calls the member on an `Importer`. `Pointer` may be `const`, as the
/// declarator of the pointer a wrapper keeps is.
pub(super) static EXACT_MEMBER_PRELUDE: &str = indoc! {"
    #ifndef AUTOCXX_EXACT_MEMBER_PRELUDE
    #define AUTOCXX_EXACT_MEMBER_PRELUDE
    template <typename Pointer, typename Importer> struct autocxx_exact_member;
    template <typename Function, typename Base, typename Importer>
    struct autocxx_exact_member<Function Base::*, Importer> {
      static constexpr Function Base::*of(Function Base::*member) noexcept { return member; }
      static constexpr Function Importer::*of(Function Importer::*member) noexcept { return member; }
    };
    template <typename Function, typename Base, typename Importer>
    struct autocxx_exact_member<Function Base::*const, Importer>
        : autocxx_exact_member<Function Base::*, Importer> {};
    #endif // AUTOCXX_EXACT_MEMBER_PRELUDE
"};
