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
pub(super) const GLOBALS: &[&str] = &["autocxx_destroyer"];

/// Runs the destructor of the object a pointer points to, without the caller
/// spelling the type's name.
///
/// A destructor's name is the class's own name, and not every class has one
/// which can be written from outside: `typedef struct { .. } A;` declares a
/// class with no name at all, and a nested class has to be named through its
/// enclosing class. Deduction supplies `T` whatever the declaration looked
/// like. The call is qualified, so it runs `T`'s own destructor rather than
/// dispatching to an override, as a call written `p->A::~A()` would.
///
/// The qualifier starts from the global namespace: MSVC looks a leading `T`
/// up in the class of `*ptr` first, so `ptr->T::~T()` names a member type
/// `T` of the class, one a using-declaration brings in included.
///
/// A static member of a class rather than a free function, so that no
/// declaration in a header the bindings include can join the overload set
/// and be called instead. Callers write `::autocxx_destroyer::destroy`.
///
/// A deprecated destructor is called from here rather than from the wrapper,
/// so the deprecation the wrapper is silenced for is reported here: it is
/// silenced here too. See `silence_availability`.
pub(super) fn destroy_prelude() -> String {
    format!(
        "#ifndef AUTOCXX_DESTROY_PRELUDE\n#define AUTOCXX_DESTROY_PRELUDE\n{}\n#endif // AUTOCXX_DESTROY_PRELUDE\n",
        silence_availability(
            &indoc! {"
                struct autocxx_destroyer {
                  template <typename T> struct type_of { typedef T type; };
                  template <typename T> static void destroy(T* ptr) {
                    ptr->::autocxx_destroyer::type_of<T>::type::~type();
                  }
                };"}
        )
    )
}
