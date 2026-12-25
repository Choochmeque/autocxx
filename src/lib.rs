#![doc = include_str!("../README.md")]
#![doc(html_favicon_url = "https://autocxx.dev/apple-touch-icon.png")]
#![cfg_attr(nightly, feature(unsize))]
#![cfg_attr(nightly, feature(dispatch_from_dyn))]
#![cfg_attr(nightly, feature(arbitrary_self_types))]
// An `unsafe fn` body is not an unsafe block: each operation in one states which
// of the function's own promises it is relying on, rather than all of them at
// once. Rust 2024 warns about the absence; this crate refuses it, because most
// of what is here is exactly such a function.
#![deny(unsafe_op_in_unsafe_fn)]

// Copyright 2020 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

// The crazy macro_rules magic in this file is thanks to dtolnay@
// and is a way of attaching rustdoc to each of the possible directives
// within the include_cpp outer macro. None of the directives actually
// do anything - all the magic is handled entirely by
// autocxx_macro::include_cpp_impl.

mod argv;
#[doc(hidden)]
pub mod callback;
mod exception;
mod fallible;
#[doc(hidden)]
pub mod layout;
pub mod moveit;
mod reference_wrapper;
mod rvalue_param;
mod string_param;
pub mod subclass;
mod value_param;
mod volatile;

pub use argv::{ArgvError, ArgvHolder};
pub use callback::CallbackHandle;
pub use exception::{Exception, ExceptionClass, ExceptionType};
#[doc(hidden)]
pub use exception::{ExceptionClasses, ExceptionSlot, ExceptionValue};
pub use fallible::{TryWithinBox, TryWithinUniquePtr};
pub use reference_wrapper::{
    AsCppMutRef, AsCppRef, CppLtRef, CppMutLtRef, CppMutRef, CppPin, CppRef, CppUniquePtrPin,
};
#[doc(hidden)]
pub use string_param::StringForm;
pub use string_param::StringParam;
pub use volatile::{VolatileConstPtr, VolatilePtr};

/// Include some C++ headers in your Rust project.
///
/// This macro allows you to include one or more C++ headers within
/// your Rust code, and call their functions fairly naturally.
///
/// # Examples
///
/// C++ header (`input.h`):
/// ```cpp
/// #include <cstdint>
///
/// uint32_t do_math(uint32_t a);
/// ```
///
/// Rust code:
/// ```
/// # use autocxx_macro::include_cpp_impl as include_cpp;
/// include_cpp!(
/// #   parse_only!()
///     #include "input.h"
///     generate!("do_math")
///     safety!(unsafe)
/// );
///
/// # mod ffi { pub fn do_math(a: u32) -> u32 { a+3 } }
/// # fn main() {
/// ffi::do_math(3);
/// # }
/// ```
///
/// The resulting bindings will use idiomatic Rust wrappers for types from the [cxx]
/// crate, for example [`cxx::UniquePtr`] or [`cxx::CxxString`]. Due to the care and thought
/// that's gone into the [cxx] crate, such bindings are pleasant and idiomatic to use
/// from Rust, and usually don't require the `unsafe` keyword.
///
/// For full documentation, see [the manual](https://autocxx.dev/).
///
/// # The [`include_cpp`] macro
///
/// Within the braces of the `include_cpp!{...}` macro, you should provide
/// a list of at least the following:
///
/// * `#include "cpp_header.h"`: a header filename to parse and include
/// * `generate!("type_or_function_name")`: a type or function name whose declaration
///   should be made available to C++. (See the section on Allowlisting, below).
/// * Optionally, `safety!(unsafe)` - see discussion of [`safety`].
///
/// Other directives are possible as documented in this crate.
///
/// Now, try to build your Rust project. `autocxx` may fail to generate bindings
/// for some of the items you specified with [generate] directives: remove
/// those directives for now, then see the next section for advice.
///
/// # Allowlisting
///
/// How do you inform autocxx which bindings to generate? There are three
/// strategies:
///
/// * *Recommended*: provide various [`generate`] directives in the
///   [`include_cpp`] macro. This can specify functions or types.
/// * *Not recommended*: in your `build.rs`, call `Builder::auto_allowlist`.
///   This will attempt to spot _uses_ of FFI bindings anywhere in your Rust code
///   and build the allowlist that way. This is experimental and has known limitations.
/// * *Strongly not recommended*: use [`generate_all`]. This will attempt to
///   generate Rust bindings for _any_ C++ type or function discovered in the
///   header files. This is generally a disaster if you're including any
///   remotely complex header file: we'll try to generate bindings for all sorts
///   of STL types. This will be slow, and some may well cause problems.
///   Effectively this is just a debug option to discover such problems. Don't
///   use it!
///
/// # Lints
///
/// An attribute such as `#[allow(..)]` written on the `include_cpp!`
/// invocation itself has no effect, as Rust does not hand it to the macro;
/// put it on the module enclosing the invocation instead.
///
/// # Internals
///
/// For documentation on how this all actually _works_, see
/// `IncludeCppEngine` within the `autocxx_engine` crate.
#[macro_export]
macro_rules! include_cpp {
    (
        $(#$include:ident $lit:literal)*
        $($mac:ident!($($arg:tt)*))*
    ) => {
        $($crate::$include!{__docs})*
        $($crate::$mac!{__docs})*
        $crate::include_cpp_impl! {
            $(#include $lit)*
            $($mac!($($arg)*))*
        }
    };
}

/// Include a C++ header. A directive to be included inside
/// [`include_cpp`] - see [`include_cpp`] for details
#[macro_export]
macro_rules! include {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// Generate Rust bindings for the given C++ type or function.
/// A directive to be included inside
/// [`include_cpp`] - see [`include_cpp`] for general information.
/// See also [`generate_pod`].
#[macro_export]
macro_rules! generate {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// Generate as "plain old data" and add to allowlist.
///
/// Generate Rust bindings for the given C++ type such that it can be passed and
/// owned by value in Rust. This only works for C++ types which have trivial
/// move constructors and no destructor - you'll encounter a compile error
/// otherwise. If your type doesn't match that description, use [generate]
/// instead, and own the type using [`UniquePtr`][cxx::UniquePtr]. A directive
/// to be included inside [`include_cpp`] - see [`include_cpp`] for general
/// information.
#[macro_export]
macro_rules! generate_pod {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// Generate Rust bindings for all C++ types and functions
/// in a given namespace.
/// A directive to be included inside
/// [`include_cpp`] - see [`include_cpp`] for general information.
/// See also [generate].
#[macro_export]
macro_rules! generate_ns {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// Generate Rust bindings for all C++ types and functions found.
///
/// Highly experimental and not recommended. A directive to be included inside
/// [`include_cpp`] - see [`include_cpp`] for general information. See also
/// [generate].
#[macro_export]
macro_rules! generate_all {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// Generate as "plain old data". For use with [`generate_all`]
/// and similarly experimental.
#[macro_export]
macro_rules! pod {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// Skip the normal generation of a `make_string` function
/// and other utilities which we might generate normally.
/// A directive to be included inside
/// [`include_cpp`] - see [`include_cpp`] for general information.
#[macro_export]
macro_rules! exclude_utilities {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// Pretty-print the generated Rust instead of emitting it as one enormous line
/// of tokens.
///
/// This costs a little build time and changes nothing about what the bindings
/// do; it is for when you want to read the file `AUTOCXX_RS_FILE` names, or
/// diff it between two runs.
///
/// A directive to be included inside
/// [`include_cpp`] - see [`include_cpp`] for general information.
#[macro_export]
macro_rules! pretty {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// Entirely block some type from appearing in the generated code.
///
/// This can be useful if there is a type which is not understood by bindgen or
/// autocxx, and incorrect code is otherwise generated. This is 'greedy' in the
/// sense that any functions/methods which take or return such a type will
/// _also_ be blocked. See also [`opaque`].
///
/// Name the type with its namespaces, and with any enclosing class flattened
/// into it the way `bindgen` writes it - `Outer_Inner`, not `Outer::Inner`.
/// A directive which matches nothing autocxx met is a build error, since it
/// withheld nothing.
///
/// A directive to be included inside
/// [`include_cpp`] - see [`include_cpp`] for general information.
#[macro_export]
macro_rules! block {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// Instruct `bindgen` to generate a type as an opaque type - that is, without
/// fields inside it.
///
/// This should be used only when there's a need to workaround some `bindgen`
/// issue where it's incorrectly generating the type. See the [bindgen
/// documentation](https://rust-lang.github.io/rust-bindgen/opaque.html) for
/// what exactly this means.
///
/// At first glance, this might seem to have no effect for
/// types which are marked non-POD. However, it prevents
/// autocxx from inferring whether the type has implicit
/// constructors, and thus limits the options for even
/// allocating the type. This should therefore only be used
/// when trying to work around a bug.
///
/// The types which are generated when you use this are
/// rather useless - it's hard to interact with them at all
/// from within the generated Rust. Worse still, if they're
/// included as members of any other type, those types are
/// "infected" and also become useless (in the sense that
/// we can't figure out what constructors those types might
/// have). Use with caution and only when really needed.
///
/// An opaque type keeps its base classes: it can be converted to one with
/// `AsRef`, it is called with the members it inherits, and one which leaves
/// a pure virtual function unoverridden gets no constructor.
///
/// A directive to be included inside
/// [`include_cpp`] - see [`include_cpp`] for general information.
#[macro_export]
macro_rules! opaque {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// Avoid generating implicit constructors for this type.
/// The rules for when to generate C++ implicit constructors
/// are complex, and if autocxx gets it wrong, you can block
/// such constructors using this.
///
/// A directive which matches no type autocxx met is a build error, since it
/// withheld nothing.
///
/// A directive to be included inside
/// [`include_cpp`] - see [`include_cpp`] for general information.
#[macro_export]
macro_rules! block_constructors {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// Generate no binding for a named C++ function or member function, while
/// binding everything else about the class it belongs to.
///
/// What autocxx knows it cannot bind it already skips on its own; this is for
/// the method it would bind wrongly - generating something which won't
/// compile - or one you want withheld. Either used to cost you the whole class:
/// `block!` names a type, and there was no way to name less than that.
///
/// Name the function as C++ names it: a member function with the class which
/// declares it in front - `block_functions!("ns::Engine::set_mode")` -
/// and a free function without a class, by its namespaces alone:
/// `block_functions!("ns::my_function")`. The namespaces may be left off,
/// exactly as for [`throws`], at the same cost: a name written short claims
/// every function answering to it, in every class and every namespace. The
/// class may not be left off: `block_functions!("ns::set_mode")` names a free
/// function in `ns`, never a method of some class in `ns`.
///
/// The whole overload set of that name goes: C++ overload resolution is not
/// something a directive naming one name could select within.
///
/// What is left behind is a documentation stub saying the function was
/// blocked, in place of the binding - blocking is a decision worth a marker
/// rather than a silence. A method blocked on a base class is not imported
/// into classes which derive from it either. Nor does a Rust subclass get an
/// override for a blocked virtual method, so blocking a *pure* virtual leaves
/// the subclass's C++ peer abstract - which the C++ compiler will not accept.
///
/// Constructors and destructors are not named this way, and no directive
/// withholds an explicitly declared one. [`block_constructors`] names a class
/// and stops autocxx synthesizing the special members C++ declares implicitly
/// for it - constructors and destructors the class declares itself are bound
/// as usual.
///
/// A directive which matches no function autocxx met is a build error, since
/// it withheld nothing.
///
/// A directive to be included inside
/// [`include_cpp`] - see [`include_cpp`] for general information.
#[macro_export]
macro_rules! block_functions {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// The name of the mod to be generated with the FFI code.
/// The default is `ffi`.
///
/// A directive to be included inside
/// [`include_cpp`] - see [`include_cpp`] for general information.
#[macro_export]
macro_rules! name {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// A concrete type to make, for example
/// `concrete!("Container<Contents>")`.
/// All types must already be on the allowlist by having used
/// `generate!` or similar.
///
/// A `std::map` or `std::unordered_map` specialization can be named too:
/// `concrete!("std::map<int, Item>", ItemsById)`. Without the directive
/// autocxx names the specialization itself. See the book's
/// [maps chapter](https://autocxx.dev/maps.html).
///
/// A directive to be included inside
/// [`include_cpp`] - see [`include_cpp`] for general information.
#[macro_export]
macro_rules! concrete {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// Specifies a global safety policy for functions generated from these headers.
///
/// By default (without such a `safety!` directive) all such functions are
/// marked as `unsafe` and therefore can only be called within an `unsafe {}`
/// block or some `unsafe` function which you create.
///
/// Alternatively, by specifying a `safety!` block you can
/// declare that most generated functions are in fact safe.
/// Specifically, you'd specify:
/// `safety!(unsafe)`
/// or
/// `safety!(unsafe_ffi)`
/// These two options are functionally identical. If you're
/// unsure, simply use `unsafe`. The reason for the
/// latter option is if you have code review policies which
/// might want to give a different level of scrutiny to
/// C++ interop as opposed to other types of unsafe Rust code.
/// Maybe in your organization, C++ interop is less scary than
/// a low-level Rust data structure using pointer manipulation.
/// Or maybe it's more scary. Either way, using `unsafe` for
/// the data structure and using `unsafe_ffi` for the C++
/// interop allows you to apply different linting tools and
/// policies to the different options.
///
/// Irrespective, C++ code is of course unsafe. It's worth
/// noting that use of C++ can cause unexpected unsafety at
/// a distance in faraway Rust code. As with any use of the
/// `unsafe` keyword in Rust, *you the human* are declaring
/// that you've analyzed all possible ways that the code
/// can be used and you are guaranteeing to the compiler that
/// no badness can occur. Good luck.
///
/// Generated C++ APIs which use raw pointers remain `unsafe`
/// no matter what policy you choose. That includes a function
/// taking a reference to a raw pointer, such as `T*&`.
///
/// There's an additional possible experimental safety
/// policy available here:
/// `safety!(unsafe_references_wrapped)`
/// This policy treats C++ references as scary and requires
/// them to be wrapped. A `const T&` becomes a [`CppRef`]
/// and a `T&` a [`CppMutRef`], both as a parameter and as
/// the object a method is called on; a returned reference
/// becomes the lifetime-carrying [`CppLtRef`] or
/// [`CppMutLtRef`]. No C++ reference reaches you as a Rust
/// reference, so none of them can alias one. To hand
/// something of your own to such a function, put it in a
/// [`CppPin`] (or a [`CppUniquePtrPin`], for a
/// [`cxx::UniquePtr`]) and ask that for the reference.
/// This only works on nightly Rust because it
/// depends upon an unstable feature
/// (`arbitrary_self_types`). However, it should
/// eliminate all undefined behavior related to Rust's
/// stricter aliasing rules than C++.
#[macro_export]
macro_rules! safety {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// Whether to avoid generating [`cxx::UniquePtr`] and [`cxx::Vector`]
/// implementations. This is primarily useful for reducing test cases and
/// shouldn't be used in normal operation.
///
/// A directive to be included inside
/// [`include_cpp`] - see [`include_cpp`] for general information.
#[macro_export]
macro_rules! exclude_impls {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// Indicates that a C++ type is not to be generated by autocxx in this case,
/// but instead should refer to some pre-existing Rust type.
///
/// If you wish for the type to be POD, you can use a `pod!` directive too
/// (but see the "requirements" section below).
///
/// The syntax is:
/// `extern_cpp_type!("CppNameGoesHere", path::to::rust::type)`
///
/// The C++ type may also be an instantiation of a class template, as C++
/// spells it, such as `extern_cpp_type!("fx_Vec2<double>", crate::FxVec2d)`:
/// every use of that type in this block, however it is spelled, is then the
/// Rust type, under the requirements below. An instantiation another
/// `include_cpp!` block names with `concrete!` is opaque in Rust: import it
/// with [`extern_cpp_opaque_type!`] instead. See the book's chapter on C++
/// types for what is refused.
///
/// Generally speaking, this should be used only to refer to types
/// generated elsewhere by `autocxx` or `cxx` to ensure that they meet
/// all the right requirements. It's possible - but fragile - to
/// define such types yourself.
///
/// # Requirements for externally defined Rust types
///
/// It's generally expected that you would make such a type
/// in Rust using a separate `include_cpp!` macro, or
/// a manual `#[cxx::bridge]` directive somehwere. That is, this
/// directive is intended mainly for use in cross-linking different
/// sets of bindings in different mods, rather than truly to point to novel
/// external types.
///
/// But with that in mind, here are the requirements you must stick to.
///
/// For non-POD external types:
/// * The size and alignment of this type *must* be correct.
///
/// For POD external types:
/// * As above
/// * Your type must correspond to the requirements of
///   [`cxx::kind::Trivial`]. In general, that means, no move constructor
///   and no destructor. If you generate this type using `cxx` itself
///   (or `autocxx`) this will be enforced using `static_assert`s
///   within the generated C++ code. Without using those tools, you're
///   on your own for determining this... and it's hard because the presence
///   of particular fields or base classes may well result in your type
///   violating those rules.
///
/// A directive to be included inside
/// [`include_cpp`] - see [`include_cpp`] for general information.
#[macro_export]
macro_rules! extern_cpp_type {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// Indicates that a C++ type is not to be generated by autocxx in this case,
/// but instead should refer to some pre-existing Rust type.
///
/// Unlike `extern_cpp_type!`, there's no need for the size and alignment of
/// this type to be correct.
///
/// The syntax is:
/// `extern_cpp_opaque_type!("CppNameGoesHere", path::to::rust::type)`
///
/// This is how a block takes an instantiation another `include_cpp!` block
/// names with `concrete!`, given as C++ spells it:
/// `extern_cpp_opaque_type!("std::set<Item>", crate::ffi::ItemSet)`. Every use
/// of that type in this block, however it is spelled, is then the other
/// block's type, which this block generates nothing for and hands out by
/// reference and in a `UniquePtr`. The last segment of the path is the name
/// this block declares the type by, so it has to be the name the other block's
/// directive chose. Both blocks must see the same C++ type, compiled
/// compatibly: that is asserted, not checked.
///
/// A directive to be included inside
/// [`include_cpp`] - see [`include_cpp`] for general information.
#[macro_export]
macro_rules! extern_cpp_opaque_type {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// Deprecated - use [`extern_rust_type`] instead.
#[macro_export]
#[deprecated]
macro_rules! rust_type {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// See [`extern_rust::extern_rust_type`].
#[macro_export]
macro_rules! extern_rust_type {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// See [`subclass::subclass`].
#[macro_export]
macro_rules! subclass {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// Lets Rust subclasses of a C++ class override a virtual method the class
/// inherits with an implementation.
///
/// The syntax is:
/// `override_inherited!("ns::Derived", "method")`
///
/// The first argument is the class, as a [`subclass!`] directive
/// names it; the second is the method, as C++ declares it, without its class.
/// The `_methods` trait of the class then has an item for every overload of
/// the method which C++ name lookup in the class finds, following a
/// using-declaration to the base it names, with a default which
/// calls the inherited implementation through its `_super` helper, as for a
/// virtual method the class declares itself. A private one has no `_super`
/// helper, so its item has no default and every Rust subclass implements it.
///
/// Without the directive such a method stays C++'s: a Rust subclass overrides
/// only the virtual methods its superclass declares and the pure virtual ones
/// it inherits unimplemented. The `_methods` trait's documentation names each
/// method it leaves out, with the directive to write.
///
/// Every C++ call of a method overridden this way goes through Rust, even
/// where the subclass keeps the default. A C++ exception thrown by the
/// inherited implementation terminates the process when it reaches the
/// override, and an inherited implementation which calls another overridden
/// method on the same object is a re-entrant call, which panics where either
/// method takes `&mut self`.
///
/// It is a build error where no `subclass!` names the class, where the class
/// declares the method itself, where C++ name lookup in the class finds no
/// such method, finds it in two bases or finds one which is not virtual, or
/// where every overload is pure virtual (those are overridden without the
/// directive). It is also an error where the method is `final` or found
/// through a private using-declaration, where the
/// class reaches the base declaring it through more than one path or a path
/// which is not public, where the method's Rust name is already taken in the
/// trait, or where no overload of it can be overridden, for the reasons a
/// virtual method the class declares can't be.
///
/// A directive to be included inside
/// [`include_cpp`] - see [`include_cpp`] for general information.
#[macro_export]
macro_rules! override_inherited {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// Indicates that a C++ type can definitely be instantiated. This has effect
/// in two cases, both of them types autocxx cannot inspect for itself:
///
/// First:
/// * the type is a typedef to something else
/// * the 'something else' can't be fully inspected by autocxx, possibly
///   becaue it relies on dependent qualified types or some other template
///   arrangement that bindgen cannot fully understand.
///
/// In such circumstances, autocxx normally has to err on the side of caution
/// and assume that some type within the 'something else' is itself a forward
/// declaration. That means, the opaque typedef won't be storable within
/// a [`cxx::UniquePtr`]. If you know that no forward declarations are involved,
/// you can declare the typedef type is instantiable and then you'll be able to
/// own it within Rust.
///
/// Second, the type is a concrete instantiation of a C++ class template -
/// named either by a typedef, `typedef A<uint32_t> C;`, or by a
/// [`concrete!`] directive. `bindgen` reports the template, never the
/// specialization, so autocxx is told nothing about the instantiation itself
/// beyond what the class template declares. Declaring it instantiable is you
/// saying that C++ gives it a default constructor, and autocxx then generates
/// a `new()` for it - unless the class template declares other constructors
/// and no default one, or declares its default constructor deleted or not
/// public, in which case there is no `new()`. A class template with a partial
/// or explicit specialization says nothing of which one an instantiation is,
/// so for its instantiations `new()` is generated whatever it declares. The
/// destructor is always claimed. Your C++ compiler is the arbiter where the
/// template cannot tell: if the class hasn't really got a default constructor
/// or a destructor it may call - because a specialization declares
/// otherwise, or because a `const` template argument deletes it - the
/// generated C++ fails to compile rather than misbehaving. Without the directive such a
/// type keeps its previous shape, usable by reference and through the
/// functions which return one.
///
/// The directive also brings the class template's member functions, which are
/// called on the instantiation - `a.foo()` - and which are otherwise missing
/// for the same reason: `bindgen` generates nothing for the members of a class
/// template, since the set of instantiations is open ended. What it claims for
/// them is the same sort of claim as the constructor: that the instantiation
/// has the members the template declares, which an explicit specialization may
/// contradict. Everything autocxx declines to bind on an ordinary class it
/// declines here too - a private member, a `= delete`d one, a `&&`-qualified
/// one - and two more limitations belong to templates alone. A member whose
/// signature mentions a template parameter cannot be generated at all: the
/// signature it has for `A<uint32_t>` is the template's with `uint32_t` put in
/// for `T`, and nothing reaching autocxx performs that substitution. One of
/// those is documented in place of the method, saying so. The class template's
/// own name is not such a parameter: inside `template <class T> class A`, `A`
/// and `A<T>` mean the instantiation the member is called on, so `bool
/// same(const A&) const` takes the concrete type. Under a non-type template
/// parameter only the plain name counts; a member naming `P<N>` or `P<N + 1>`
/// is documented in its place. A member function
/// *template* is left out silently instead: `bindgen` does not parse one as a
/// member of the class at all, so autocxx never hears that it exists.
///
/// This `new()` hands back a [`cxx::UniquePtr`] directly rather than something
/// to finish with `.within_unique_ptr()`. autocxx does not know how big such a
/// type is - it is declared to `cxx` as a plain opaque type - so only C++ can
/// allocate one, and there is no choice of storage to offer. That is the same
/// rule autocxx applies to a function which *returns* one of these types, and
/// to a subclass's C++ peer, which is opaque to cxx for its own reasons.
///
/// Copy and move constructors are not generated for the same reason: both
/// build the new object into storage the caller provides, which for one of
/// these types Rust cannot provide. A destructor is, so that C++ destroys the
/// object however Rust lets go of it.
///
/// A class which derives from the instantiation, such as
/// `class B : public A<uint32_t>`, is given the same members and the same
/// default constructor and destructor, as far as C++ lets it inherit them,
/// when the instantiation is instantiated from the primary template: not from a partial specialization,
/// an explicit specialization or a standard library template. Each member is
/// called through a pointer to member typed with the template's declaration of
/// it, so one the instantiation declares differently fails to compile. A static
/// member becomes a static of the class too, called on the instantiation. A
/// member naming the class template itself takes or returns the instantiation,
/// not the deriving class. One the class hides, or whose name it already uses,
/// is documented in its place.
///
/// `throws!` designates a constructor or member of such a type under any
/// typedef naming the instantiation, as the C++ author writes it -
/// `throws!("C::C")` for the constructor, `throws!("C::foo")` for a member -
/// and a `concrete!` type under the identifier that directive gives it -
/// `throws!("AConc::AConc")`. An undesignated constructor which does throw
/// terminates the process, as any undesignated function does.
///
/// The syntax is:
/// `instantiable!("CppNameGoesHere")`
///
/// A directive which names no alias and no concrete type autocxx met is a
/// build error, since it permitted nothing.
///
/// A directive to be included inside
/// [`include_cpp`] - see [`include_cpp`] for general information.
#[macro_export]
macro_rules! instantiable {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// Declares that a C++ class template is a smart pointer: that an instantiation
/// of it holds a pointer to its first template argument, and hands that pointer
/// back from a member function called `get`.
///
/// autocxx already carries an instantiation of any class template across the
/// bridge - `MyPtr<Widget>` becomes an opaque type which C++ can hand to Rust
/// and Rust can hand back, and which C++ destroys when Rust drops it. What it
/// cannot do by itself is look inside one, because it has no idea what the
/// template means. This directive is you saying what it means, and what you get
/// for it is a `get` method on every instantiation of that template, answering
/// with a raw pointer to the thing it points at:
///
/// ```rust,ignore
/// let p = ffi::make_widget(); // a MyPtr<Widget>
/// let w = unsafe { &*p.get() };
/// ```
///
/// The syntax is:
/// `smart_pointer!("CppNameGoesHere")`
///
/// naming the *template* - `smart_pointer!("MyPtr")`, not `MyPtr<Widget>` -
/// either fully qualified or by its final name, and with any enclosing class
/// spelled either as C++ writes it (`Outer::MyPtr`) or as `bindgen` flattens it
/// (`Outer_MyPtr`). A name written without its namespace claims every template
/// of that name, as `throws!` does for a function.
///
/// An instantiation gets the accessor wherever autocxx converts one: met in a
/// signature, or named by a typedef or a [`concrete!`] directive which
/// something converted reaches. A `concrete!` name which nothing else in the
/// bindings mentions is registered rather than converted, and gets no
/// accessor. One
/// which appears *only* as a template argument of something else -
/// `Carton<MyPtr<Widget>>` and nothing more - does not, because autocxx names
/// such an argument without converting it. Where that is the only instantiation
/// in play, the directive reports that it matched nothing; where another
/// instantiation did get the accessor, that one is simply without it.
///
/// # What is claimed, and what checks it
///
/// The claim is that the C++ expression `p.get()` on a `const` instantiation
/// yields a `T*`, where `T` is the first template argument, and your C++
/// compiler is what settles it: the generated shim is declared returning `T*`
/// and calls `get()`, so a template without that member, or one whose `get`
/// returns something which will not convert, fails to compile there.
///
/// autocxx does not check first, though `bindgen` does report the member
/// functions a class template declares. Those facts cannot carry a refusal:
/// `bindgen` parses no member function *template*, so a `get` written as one is
/// indistinguishable from a `get` which is not there; it reports no inherited
/// member; and it reports nothing whatsoever about a specialization, which may
/// declare something else again. Refusing on them would turn valid C++ down
/// with nothing you could do about it.
///
/// A directive which matches no instantiation is an error rather than a no-op,
/// because the accessor you asked for would otherwise silently not be there.
/// The check is satisfied by one instantiation, so where several are in play it
/// says nothing about the others.
///
/// # What it does not do
///
/// autocxx never guesses that a type is a smart pointer - a class with a `get`
/// is not asked about, and one written like `std::unique_ptr` is not treated
/// like it. This directive is the only way in.
///
/// The pointer is raw, and dereferencing one is `unsafe` for the ordinary
/// reason: nothing here says the smart pointer is non-empty, and nothing says
/// how long what it points at outlives the `get`. A null smart pointer answers
/// with a null pointer. `MyPtr<const T>` hands back a `*const T`, anything else
/// a `*mut T`.
///
/// Under `safety!(unsafe_references_wrapped)` the same method is an `unsafe fn`
/// answering with an [`CppRef`], because safe code may dereference one of those:
/// the caller is vouching for the same two things the raw pointer left to them.
/// A mutable payload still arrives as a shared [`CppRef`]; `CppRef::const_cast`
/// is how to ask for the other one.
///
/// `get` is the whole of what this adds: there is no way to make one of these
/// from Rust and no way to copy one, so a reference-counted pointer can be moved
/// from Rust but not shared from it. Rust can receive one from C++, hold it,
/// hand it back, read through it, and drop it - which destroys it in C++.
///
/// Where a `smart_pointer!` instantiation is also named by an
/// [`instantiable!`] directive, the smart-pointer accessor is what it gets: the
/// template's other member functions are not bound to it.
///
/// A directive to be included inside
/// [`include_cpp`] - see [`include_cpp`] for general information.
#[macro_export]
macro_rules! smart_pointer {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// Indicates that a C++ function may throw exceptions.
///
/// When a function is marked with this directive, its Rust binding will return
/// `Result<T, autocxx::Exception>` instead of `T`, allowing the caller to
/// handle C++ exceptions that propagate across the FFI boundary. See
/// [`Exception`] for what the error offers and how it converts to and from
/// [`cxx::Exception`]. See [`exception!`] for keeping a copy of a class C++
/// throws.
///
/// The syntax is:
/// `throws!("function_name")`
///
/// Name the function as C++ names it: a member function with the class which
/// declares it in front, and a free function without a class, by its
/// namespaces alone:
/// * `throws!("MyClass::do_something")` - the method `do_something` of `MyClass`
/// * `throws!("my_namespace::do_something")` - the free function `do_something`
///   in `my_namespace`
/// * `throws!("do_something")` - every function of that name, anywhere
///
/// The namespaces may be left off, at the cost the last of those shows: a name
/// written short claims every function answering to it, in every class and
/// every namespace. The class may not be left off, exactly as in
/// [`block_functions`]: `throws!("my_namespace::do_something")` names a free
/// function in `my_namespace`, never a method of some class in it.
///
/// A member which a class inherits, or re-exports with
/// `using Base::do_something;`, answers to the base which declares it -
/// `throws!("Base::do_something")` - as well as to the class it is reached
/// through. A member of a class template instantiation answers to any typedef
/// naming the instantiation: `throws!("MyAlias::do_something")`, or
/// `throws!("MyAlias::MyAlias")` for its constructor.
///
/// A designation which matches no function autocxx met is a build error. It
/// would otherwise leave that function declared as never throwing, and an
/// exception escaping it terminates the process instead of arriving as an
/// `Err`. A designation autocxx matched and then could not honour - on a copy
/// constructor, whose Rust shape has nowhere to put a `Result` - counts as
/// matched.
///
/// # Wildcards
///
/// Two forms designate many functions at once, as if each had been named:
/// * `throws!("*")` - every function
/// * `throws!("Scope::*")` - every function under `Scope`, a namespace or a
///   class: its free functions, methods, static methods and constructors, and
///   those of the classes and namespaces nested in it
///
/// `Scope::*` matches a name containing `Scope::` as whole components with
/// something after it. `throws!("ns::*")` matches `ns::f` and `ns::Goat::bleat`
/// but not `otherns::f`. Like a name written without its namespaces, the scope
/// may start anywhere in the name: `throws!("Goat::*")` matches `Goat::Goat`,
/// `Goat::Kid::bleat` and `farm::Goat::bleat`.
///
/// A function is designated when any `throws!` matches it, by name or by
/// wildcard. Every function a wildcard covers becomes fallible, including those
/// which never throw, whose `Result` is always `Ok`. Scopes follow the same
/// names as above: an inherited or using-declared member falls under the base
/// which declares it, a member of a class template instantiation under any
/// typedef for it, and a subclass's peer constructor under the peer class,
/// `throws!("MySubclassCpp::*")`, not under the superclass. `throws!("*")`
/// reaches the peer constructor too.
///
/// A wildcard passes over some functions, which keep the shape they have
/// without it:
/// * copy and move constructors and destructors, as when named, as well as the
///   casts and storage allocation functions autocxx generates
/// * the accessors autocxx generates for public data members and global
///   variables. Reading a field runs no code which could throw. A variable's
///   getter only allocates what it hands back. Naming one still makes it
///   fallible.
/// * a virtual method a Rust subclass can override, of a class named in
///   [`subclass!`], since the subclass overrides it through a trait whose
///   methods return plain values. An exception thrown from one still ends the
///   process. Naming one in `throws!` is a build error, unless the class has
///   a virtual method autocxx gives no binding, such as a protected one.
///
/// A wildcard which matches no function is a build error. A `*` anywhere else
/// in a `throws!` is refused, and no other directive takes wildcards.
///
/// # What arrives as `Err`
///
/// Whatever the designated function throws. A `std::exception` keeps its own
/// `what()`. Anything else, an `int` or a class deriving from nothing, arrives
/// with the message `C++ threw an exception which is not a std::exception`.
/// The value thrown is not kept, unless its type is registered with
/// [`exception!`]: then the [`Exception`] holds a copy, which
/// [`Exception::take_as`] hands over. A function nobody designated still terminates
/// the process when it throws, as do a copy or move constructor, a destructor
/// and a function which throws in spite of its own `noexcept`.
///
/// # Constructors
///
/// A constructor is named the way C++ names it - `throws!("MyClass::MyClass")` -
/// and marking one marks every overload, since they all share that name.
///
/// A constructor which can throw cannot hand back a
/// [`moveit::new::New`], whose contract is to leave the place it was given
/// initialized. It hands back a [`moveit::new::TryNew`] instead, which is
/// finished with [`TryWithinUniquePtr::try_within_unique_ptr`],
/// [`TryWithinBox::try_within_box`], [`TryWithinBox::try_within_cpp_pin`], or
/// a [`moveit::slot!`] and [`moveit::Slot::try_emplace`] - the fallible spellings
/// of the ways an ordinary constructor is finished. The same is true of a
/// `throws!` function which returns a non-POD type by value, which C++ builds
/// into a caller-provided place in just the same way.
///
/// The exceptions are the constructors which never offered a choice of place
/// to begin with - a subclass's C++ peer and a concrete template instantiation,
/// both of which allocate in C++ - and whose fallible form therefore hands back
/// a `Result<cxx::UniquePtr<Self>, autocxx::Exception>` with nothing left to finish.
///
/// See the book's exceptions chapter for the whole picture, including what to
/// do about a subclass whose superclass constructor throws.
///
/// A directive to be included inside
/// [`include_cpp`] - see [`include_cpp`] for general information.
#[macro_export]
macro_rules! throws {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// Registers a C++ type which a [`throws!`] function may throw, so that the
/// [`Exception`] the function returns can hand over a copy of the thrown
/// object: a class, a string, a scalar or an enum.
///
/// The syntax is:
/// `exception!("ns::ParseError")`, `exception!("std::string")`,
/// `exception!("int")`
///
/// ```ignore
/// include_cpp! {
///     #include "parser.h"
///     safety!(unsafe_ffi)
///     generate!("parse")
///     throws!("parse")
///     exception!("ParseError")
/// }
///
/// match ffi::parse(input) {
///     Ok(v) => v,
///     Err(mut e) => match e.take_as::<ffi::ParseError>() {
///         Some(pe) => report(pe.line(), pe.column()),
///         None => eprintln!("{e}"),
///     },
/// }
/// ```
///
/// Name the class as C++ spells it, with its namespaces and any enclosing
/// classes: `exception!("ns::Outer::Error")`, or `ns::Outer_Error` as
/// [`generate`] names a nested class. Registering a class also generates it,
/// with its methods, exactly as [`generate`] would, so the copy has the
/// ordinary bindings; naming it in [`generate`] as well, or using
/// [`generate_all`], changes nothing. A name which matches no class is a build
/// error, as are a class which is abstract, one C++ cannot copy and one Rust
/// cannot own through a [`cxx::UniquePtr`]. The definition of the class must
/// be visible to the headers the block includes.
///
/// # What is copied
///
/// When a `throws!` function of the block throws, autocxx copies what was
/// thrown once for each registered class it is, while the exception is being
/// caught: the class thrown and each registered class it derives from.
/// Each copy is what a C++ `catch (const T&)` would see, made by `T`'s copy
/// constructor, so a copy as a base class is sliced and its virtual methods
/// run the base's versions. [`Exception::is`] tells the classes apart and
/// [`Exception::take_as`] hands a copy over; a class nobody registered can
/// only be recognised as the nearest registered class it derives from. A copy
/// constructor which throws leaves no copy. The error still arrives.
///
/// Each `include_cpp!` block answers for the classes it registers: an error
/// from one block's function holds no copy for a class only another block
/// registers. Register a class in one block of a program only, as with
/// `generate!`: two blocks which both generate a class define its bindings
/// twice and the program does not link.
///
/// Nothing changes for a block which uses no `exception!`. Where one does,
/// a successful call allocates nothing: copies are only made on the error
/// path.
///
/// # Strings, scalars and enums
///
/// A thrown string, number or enum value is registered and read the same
/// way. [`Exception::what`] never carries a thrown string: its message is
/// the fixed one for anything which is not a `std::exception`.
///
/// ```ignore
/// include_cpp! {
///     #include "valve.h"
///     safety!(unsafe_ffi)
///     generate!("open_valve")
///     throws!("open_valve")
///     exception!("const char*")
///     exception!("int")
///     exception!("ValveState")
/// }
///
/// let mut e = ffi::open_valve().unwrap_err();
/// if let Some(text) = e.take_as::<cxx::CxxString>() {
///     eprintln!("{}", text.to_string_lossy());
/// } else if let Some(code) = e.take_as::<autocxx::c_int>() {
///     eprintln!("error {}", code.0);
/// } else if let Some(ffi::ValveState::Stuck) = e.take_as::<ffi::ValveState>() {
///     eprintln!("the valve is stuck");
/// }
/// ```
///
/// What it accepts, and what [`Exception::take_as`] hands over for each:
///
/// * `std::string`, `const char*` and `char*`: a
///   `cxx::UniquePtr<cxx::CxxString>`. A thrown `const char*` or `char*` is
///   copied into a `std::string` where it is caught, so the text no longer
///   depends on the pointer once the call returns; a null pointer gives no
///   copy. What the pointer must point at is part of the promise below.
///   `const char*` and `char*` mean the same here: either keeps a thrown
///   string literal as well as a thrown `char*`. `take_as::<CxxString>()`
///   gives the text of a thrown string of any kind the block registers.
/// * A C++ enum, scoped or not, named like a class: the type autocxx
///   generates for it, by value. Registering it generates it. A thrown value
///   which is none of its enumerators is handed over as it is, except for a
///   native Rust enum (see [`enum_style`]) or an enum over `bool`, for which
///   it is not handed over. An enum over `wchar_t` cannot be registered.
/// * `bool`, `char`, the sized integer typedefs from `int8_t` to `uint64_t`,
///   `signed char`, `unsigned char`, `short`, `int`, `long`, `long long` and
///   their `unsigned` forms, `size_t`, `float` and `double`: the value, as
///   the Rust type autocxx gives that C++ type in a function signature. `int`
///   is [`c_int`], `int32_t` is `i32`, `size_t` is `usize`, `char` is
///   [`std::os::raw::c_char`] and `double` is `f64`.
///
/// A scalar is matched by the exact C++ type thrown, as a C++ `catch` matches
/// it, with no conversion: `throw 5;` throws an `int`, which
/// `exception!("long")` does not keep. Two spellings of one C++ type, `int`
/// and `int32_t` say, each keep the value under the Rust type of that
/// spelling. References, other pointers, arrays, `void`, wide and Unicode
/// strings and characters, `std::string_view`, `long double` and typedefs
/// are refused.
///
/// # This is an unchecked promise
///
/// Registering `const char*` or `char*` is a promise that every such pointer
/// a designated function throws is null or points at text ending in a NUL
/// byte which is still alive when the exception is caught, such as a string
/// literal. The text is read where the wrapper catches it, after the throwing
/// function's frames are gone, so a pointer into a local buffer or a local
/// `std::string` does not keep it. `std::string`, a scalar or an enum asks
/// nothing of you. The promise below is about classes.
///
/// The copies live in the [`Exception`], which is `Send` and `Sync` and so may
/// travel to another thread, be taken there and be destroyed there. autocxx
/// cannot see what a class's copy constructor and destructor do, so
/// registering a class is your word that:
///
/// 1. copying an object of it is safe even while the same exception object is
///    being caught and copied on two threads at once;
/// 2. a copy stays valid after the original exception and the call's
///    arguments are gone, so it holds no pointer or reference into either;
/// 3. a copy may be used and destroyed on a thread other than the one which
///    made it.
///
/// An ordinary exception class holding a message and some numbers keeps all
/// three. One holding a pointer back into the object which threw it, or
/// relying on thread-local state, does not. Safe Rust holding its copy may then
/// reach freed memory or race, with no `unsafe` block anywhere near the call.
///
/// A directive to be included inside
/// [`include_cpp`] - see [`include_cpp`] for general information.
#[macro_export]
macro_rules! exception {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// Iterate a C++ range from Rust: a type with `begin` and `end` hands out a
/// shared reference to each element it holds.
///
/// The syntax is:
/// `iterable!("ns::Inventory")`
///
/// The argument is a C++ type as C++ would spell it at global scope after the
/// headers. It may be a class, a class template instantiation such as
/// `iterable!("Grid<Cell>")` or a typedef such as
/// `using ItemSet = std::set<Item>;`. `std::set`, `std::multiset`,
/// `std::unordered_set`, `std::unordered_multiset`, `std::list`, `std::deque`
/// and `std::forward_list` iterate with no directive where a signature spells
/// them directly: naming one generates nothing more, unless its iteration is
/// withheld, which the directive then reports. A typedef of a standard
/// container is a Rust type of its own beside the container spelled directly,
/// which iterates only when named here. The range gets
///
/// ```ignore
/// impl Inventory {
///     pub fn iter(&self) -> Inventory_autocxx_iterator<'_>;
/// }
/// impl<'a> IntoIterator for &'a Inventory { type Item = &'a Item; ... }
/// ```
///
/// so that `for item in &inventory` and `inventory.iter().filter(...)` work.
/// The iterator is a `FusedIterator`, neither `Send` nor `Sync`. It borrows
/// the range until it is dropped. Items borrow the range rather than the
/// iterator, so an item may outlive the iterator it came from but not the
/// range. An integer element arrives as the type C++ reports without its
/// typedef: a range of `uint32_t` yields `&autocxx::c_uint`, and
/// `.map(|n| n.0)` gives `u32`s.
///
/// autocxx calls `begin` and `end` on a `const` range: member functions where
/// the type has them, else free functions found by argument-dependent lookup
/// with `std::begin` and `std::end` in scope. `end` may return a sentinel of
/// another type, compared with `!=`. The element type is what dereferencing
/// the iterator yields, with its reference and `const` removed: a class or
/// typedef autocxx binds, `std::string`, `bool`, an integer type, `float` or
/// `double`. An iterator yielding `T&` from a `const` range still yields
/// `&T`. The element type is generated along with the range, but not its
/// methods: name it in a `generate!` too to call them.
///
/// # This is an unchecked promise
///
/// autocxx cannot see what a range's iterators point at, so naming a range is
/// your word that, for every object of it and every iterator over it, while
/// Rust borrows the range:
///
/// 1. each object the iterator yields stays valid at the same address, also
///    after the iterator advances past it and after the iterator is gone,
///    whatever other iterators, callbacks or C++ code do meanwhile;
/// 2. its storage outlives the borrow, also where the range does not own it,
///    as a view over another container does not;
/// 3. nothing mutates it;
/// 4. it is a valid value of the element type.
///
/// A standard container such as `std::list`, `std::set` or `std::deque` keeps
/// all four as long as no C++ code changes the container while Rust borrows
/// it, as does a class handing out its own container's iterators. Those which
/// iterate with no directive ask no promise of you: Rust reaches a change to
/// one only through `Pin<&mut>` or by dropping its owner, which the borrow
/// rules out. A range which builds each element on the fly into a buffer inside the
/// iterator, or which a callback may clear, does not. Breaking the promise is
/// undefined behaviour reachable from safe Rust, with no `unsafe` block
/// anywhere near the loop.
///
/// # What autocxx checks and the limits
///
/// These checks catch mistakes. They are not the proof: the promise above is
/// what makes the references sound. The C++ build fails, with a message naming
/// the directive, where the iterator declares an `iterator_category` weaker
/// than `std::forward_iterator_tag`, as a stream iterator does. The binding is
/// refused with an error naming the directive where:
///
/// * dereferencing the iterator yields a value or a proxy, such as
///   `std::vector<bool>`'s, rather than an lvalue reference;
/// * the elements are `volatile`;
/// * the elements are enums which keep the checks (see [`enum_style`]), or
///   anything else besides a class or typedef
///   autocxx binds, `std::string`, `bool`, an integer type, `float` or
///   `double`;
/// * the range or the element type is a protected or private member of a
///   class;
/// * the range already has a method called `iter`;
/// * the block uses `safety!(unsafe_references_wrapped)`;
/// * the range comes from another `include_cpp!` block through
///   `extern_cpp_type!`: name it in the block which generates it.
///
/// Iteration is read-only, has no `len` and is not an `ExactSizeIterator`. An
/// exception thrown by `begin`, `end` or any iterator operation terminates
/// the process. A type whose binding already iterates (`std::vector`, which
/// becomes `cxx::CxxVector`, a bound `std::map` or `std::unordered_map`,
/// `std::array` and the standard containers above) keeps its own iteration:
/// naming it generates nothing.
/// Naming one range twice, or through two typedefs of it, generates its
/// iteration once.
///
/// A directive to be included inside
/// [`include_cpp`] - see [`include_cpp`] for general information.
#[macro_export]
macro_rules! iterable {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// States that a C++ class is nothrow move-constructible and nothrow
/// move-assignable, so that a bound `std::map` or `std::unordered_map` whose
/// mapped type it is gets `try_insert` and `insert_or_assign`.
///
/// A `std::list`, `std::deque` or `std::forward_list` holding it gets
/// `push_back` and `push_front` where it has that end, and a `std::multimap` or
/// `std::unordered_multimap` mapping it gets `insert`, each taking the class
/// from a [`cxx::UniquePtr`]. These only move-construct it.
///
/// The syntax is:
/// `movable!("ns::Widget")`
///
/// Name the class in full as C++ spells it, a member class with the class
/// which declares it: `movable!("ns::Outer::Value")`.
///
/// Without the directive those two methods are stubs for a class mapped
/// type, because autocxx cannot tell whether C++ can move the class into the
/// map. With it, the value is passed in a [`cxx::UniquePtr`]:
///
/// ```rust,ignore
/// let w = ffi::make_widget(); // a UniquePtr<Widget>
/// map.pin_mut().try_insert(&key, w);
/// ```
///
/// C++ moves the value out of the pointee into the map's new node, or for
/// `insert_or_assign` over an existing entry move-assigns it, and destroys
/// the moved-from object with the [`cxx::UniquePtr`]. `try_insert` on a key
/// already present moves nothing: the value is destroyed untouched. A null
/// [`cxx::UniquePtr`] panics before anything reaches C++.
///
/// # What is claimed, and what checks it
///
/// The claim is `std::is_nothrow_move_constructible` and
/// `std::is_nothrow_move_assignable` of the class, and each generated helper
/// `static_assert`s the trait it needs, move assignment only for a map's
/// `insert_or_assign`, so a false claim fails the C++ build
/// with a message naming the class and this directive. `noexcept` is required,
/// not merely movable: the helpers are called through cxx's `noexcept`
/// boundary, and an exception thrown by a move would terminate the process. A
/// class whose moves the compiler declares - one holding `std::string`,
/// `std::vector` or plain data, say - is nothrow-movable; a class declaring its
/// own move constructor or move assignment without `noexcept` is not.
///
/// A class autocxx knows to be abstract, or to have no destructor it may call,
/// keeps the stubs, which say why, as does a map whose methods taking a key
/// are withheld, for its key or its comparator, say. A directive which names
/// no class mapped by a bound map, or held by one of those standard
/// containers, is a build error, since it permitted nothing.
///
/// A directive to be included inside
/// [`include_cpp`] - see [`include_cpp`] for general information.
#[macro_export]
macro_rules! movable {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// Promise that the reference a C++ function returns points into one named
/// parameter, so that the Rust binding can give the returned reference that
/// parameter's lifetime.
///
/// The syntax is:
/// `returns_borrow_from!("ns::Settings::set", "self")`
///
/// autocxx binds a function which returns a C++ reference only where it can
/// tell which input the reference points into, and the only case it can tell
/// is one input reference and no more. The receiver is one, so the chainable
/// setter - `Settings& set(const Key&, const Value&)`, returning `*this` - has
/// three and gets no binding at all. Nothing in the declaration says which of
/// the three the result comes out of. Whoever reads the header knows; this is
/// how they say so.
///
/// ```ignore
/// returns_borrow_from!("ns::Settings::set", "self")
/// ```
///
/// gives the setter this Rust signature, and with it the whole builder idiom:
///
/// ```ignore
/// pub fn set<'a>(self: Pin<&'a mut Settings>, key: &Key, value: &Value)
///     -> Pin<&'a mut Settings>;
/// ```
///
/// The key and the value are lent for the call alone. Only the receiver's
/// lifetime comes back out, so a chain may be written over temporaries, and the
/// reference it ends with cannot outlive the object it came from.
///
/// # This is an unchecked promise
///
/// autocxx cannot read the C++ body, so this is your word about what it does,
/// exactly as <code>[safety]!(unsafe_ffi)</code> is your word about the API as a whole -
/// and it costs the same if it is wrong. Name the parameter the reference does
/// *not* come out of and safe Rust is handed a reference which may dangle, with
/// no `unsafe` block anywhere near the call. Where the reference is mutable -
/// `T& f(T& a, T& b)` promised out of `a` and really returning `b` - safe Rust
/// can also end up holding two live mutable references to one object. Write it
/// only for a function you have read, or whose documentation says where the
/// reference points.
///
/// What autocxx does check is that the promise is expressible at all. Each of
/// these is refused rather than written down as a signature which lies: a
/// parameter passed by value, as a pointer or as an rvalue reference, none of
/// which has a lifetime to give away; a parameter autocxx rebuilds for the
/// call - a `const std::string_view&`, which arrives as anything viewable as
/// bytes and lends C++ a temporary view that dies with the call - whose
/// borrow never outlives the wrapper; and a mutable reference promised out of
/// a `const` parameter, which is a `&mut` derived from a `&`.
///
/// # Naming the function and the parameter
///
/// The function is named as [`block_functions`] names one: a member function
/// with the class which declares it in front, a free function by its namespaces
/// alone, and the namespaces may be left off either way at the usual cost - a
/// name written short claims every function answering to it. The class may not
/// be left off, so `returns_borrow_from!("ns::set", "self")` names a free
/// function in `ns` and never a method of some class in `ns`.
///
/// The parameter is named one of three ways:
///
/// * `"self"`, or `"this"`, for the object a member function was called on;
/// * the name C++ gives the parameter, as in `returns_borrow_from!("ns::at",
///   "container")`;
/// * `"#0"`, `"#1"`, ... for a parameter by position, counting the declared
///   parameters from zero and not counting the receiver.
///
/// The position is there for the parameter C++ declared without a name. Such a
/// parameter does reach Rust under a name - `arg1`, `arg2` - but those count
/// the *unnamed* parameters rather than the declared ones, so in
/// `f(const A&, int b, const C&)` the first parameter is `arg1` and the third
/// is `arg2`. Writing `"#0"` and `"#2"` says what was meant.
///
/// The name a parameter reaches Rust under names it too: `"type_"` for one
/// C++ calls `type`, `"arg1"` for the first unnamed one. Where one parameter's
/// C++ name is another's Rust name, the C++ name wins. The names are those
/// of the function's first declaration in the translation unit; a later
/// declaration or the definition naming a parameter differently is not
/// asked.
///
/// The whole overload set of the name is claimed, as it is for
/// `block_functions!`: C++ overload resolution is not something a directive
/// naming one name could select within. The claim is monotone, though: an
/// overload with no parameter answering to the name is analysed exactly as if
/// the directive were not written, so one which bound on its own still binds,
/// and one still declined gets a stub saying the directive did not cover it.
/// `"self"` resolves on nothing a static member overload has, so such an
/// overload is likewise left alone - but naming `"self"` for a free function
/// is refused outright, no overload of one ever having a receiver. An
/// overload which returns something other than a reference has no lifetime
/// for the directive to be about, and is bound as it would have been without
/// one.
///
/// A directive which reaches no function returning a reference at all is a
/// build error, whether because the name matched nothing or because nothing it
/// matched returns a reference: either way it promised nothing about anything.
/// A function named by [`block_functions`] is gone whatever this says about it.
///
/// Under <code>[safety]!(unsafe_references_wrapped)</code> the directive does nothing.
/// That mode hands a returned reference back as a `CppLtRef` with a lifetime of
/// its own and passes reference parameters as the lifetime-free `CppRef`, so
/// there is no parameter lifetime for a promise to name, and the functions that
/// mode declines stay declined.
///
/// The directive is not yet supported on a virtual method of a class named in
/// [`subclass!`]: such a method gets neither a binding nor an override, with a
/// stub saying so, and a pure virtual one, which a Rust subclass has to
/// override, is a build error.
///
/// A directive to be included inside
/// [`include_cpp`] - see [`include_cpp`] for general information.
#[macro_export]
macro_rules! returns_borrow_from {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// Pass one Rust closure, which may capture state, for a C++ callback and the
/// context pointer C++ hands back to it, and say how long C++ may go on
/// calling it.
///
/// The syntax is:
/// `callback!("ns::each", scope = call)`, or with the parameters named,
/// `callback!("ns::each", scope = call, callback = "visit", context = "user")`;
/// and for a callback C++ keeps until it calls a destroy function,
/// `callback!("ns::subscribe", scope = notified, destroy = "free")`.
///
/// C++ callbacks commonly come as a function pointer and a `void*` which the
/// function hands back to it on every call:
///
/// ```cpp
/// void each(const Item* items, size_t n, void (*visit)(const Item*, void*), void* user);
/// ```
///
/// Without the directive autocxx binds `each` with the function pointer and
/// the `void*` as they are: a Rust function or a closure capturing nothing,
/// and a raw pointer. With it, the two become one closure parameter which
/// may capture whatever it likes, and the binding takes care of the
/// pointer:
///
/// ```ignore
/// let count = std::cell::Cell::new(0);
/// ffi::ns::each(items, n, |_item| count.set(count.get() + 1));
/// ```
///
/// The closure takes the callback's parameters other than the context, as a
/// closure passed for a function pointer takes them, and returns what the
/// callback returns. The `each_fn` entry point is unchanged and still takes
/// the function pointer and the `void*` raw.
///
/// # The scope
///
/// `scope` is always written: nothing in a declaration says how long C++
/// keeps a callback, and it is what decides who frees the closure.
///
/// * `scope = call`: C++ calls the callback only during the call it was
///   passed to, on the thread making that call, and never after it returns.
///   The closure is borrowed for the call, so it may borrow in turn and need
///   not be `Send`, `Sync` or `'static`: it is an `impl Fn(..)`. Nothing is
///   allocated and nothing needs freeing.
/// * `scope = notified`: C++ keeps the callback, calls it from any thread,
///   and frees the context by calling the destroy function the directive
///   names, as `destroy = "free"`, exactly once; after that it never enters
///   the callback, and it does not call the destroy function while a call of
///   the callback is entering. A call already running may make C++ destroy
///   the context, as a callback removing itself does: the closure lives until
///   that call returns. The closure is an `impl Fn(..) + Send + Sync +
///   'static`, moved to the heap and freed by the destroy function. The
///   destroy function takes the context alone, as a `void*` or `const
///   void*`, and returns nothing.
/// * `scope = forever`: C++ keeps the callback for the rest of the program and
///   calls it from any thread. The closure is an `impl Fn(..) + Send + Sync +
///   'static`, moved to the heap and never freed.
/// * `scope = manual`: C++ keeps the callback and calls it from any thread
///   until it is done with it, which it says some way the declaration does
///   not show, such as a matching unregister call. The closure is an `impl
///   Fn(..) + Send + Sync + 'static`, moved to the heap, and the function
///   hands back a [`CallbackHandle`] beside what it returns, as `(R,
///   CallbackHandle)`, or the handle alone where it returns nothing. The
///   handle frees the closure only through its `unsafe` [`CallbackHandle::release`];
///   dropping it leaks the closure. Under [`throws!`] the function returns
///   `Result<(R, CallbackHandle), Exception>`, and the closure is leaked on
///   `Err`.
///
/// * `scope = once`: C++ calls the callback at most once, at any time and on
///   any thread, perhaps before the function returns, as a completion
///   callback is. The closure is an `impl FnOnce(..) + Send + 'static`, moved
///   to the heap and freed by its one call, after it has run; a callback C++
///   never calls leaks it.
///
/// A scope which hands the closure to C++ hands it over before the call, and
/// Rust never takes it back, even where the call throws: C++ may have kept it
/// before throwing. Such a closure is leaked unless C++ frees it; a leak
/// detector reports it unless C++ still holds its context at exit.
///
/// Every scope also promises that C++ hands the context back unchanged and
/// only to this callback, and that no C++ exception and no `longjmp` passes
/// through the closure. A closure calling C++ which may throw calls a
/// binding named in [`throws!`], which hands it a `Result`. A panic in the
/// closure aborts the process: it may not unwind into C++.
///
/// Outside `once` the closure is `Fn` rather than `FnMut`, since C++ may call
/// it again from inside a call; state it changes goes in a `Cell` or a
/// `RefCell`.
///
/// The directive vouches for how long the closure lives and which threads
/// call it, and for nothing else. The call is otherwise as safe as the
/// block's [`safety!`] policy makes any call, with one rule shared by every
/// closure autocxx takes: a value the closure returns is treated like an
/// argument, so a callback returning a raw pointer makes the function
/// `unsafe`.
///
/// # Naming the function and the parameters
///
/// The function is named as [`block_functions`] names one: a member function
/// with the class which declares it in front, a free function by its
/// namespaces. The name has to reach one function, with all of its
/// overloads, and the directive applies to each of them: an overload it
/// does not fit is a build error rather than left as it was.
///
/// `callback`, `context` and `destroy` name the function pointer parameter,
/// the `void*` or `const void*` parameter and the destroy function, as C++
/// names them or by position as
/// `"#0"`, `"#1"` and so on, counting the declared parameters from zero and
/// not counting the object a method is called on. Both may be left out
/// where the function has exactly one function pointer parameter taking
/// exactly one `void*`, and exactly one `void*` parameter of its own, not
/// counting the destroy function; the directive then asserts that those two
/// belong together. The destroy function is always named. Where the
/// callback takes several `void*` parameters, `context_arg = n` says which
/// of them is the context, counting the callback's parameters from zero.
////// A parameter is named as for [`returns_borrow_from`]: by its C++ name, or
/// the name it reaches Rust under where that differs (the C++ name winning
/// where the two meet), taken from the function's first declaration in the
/// translation unit.
///
/// # What it does not cover
///
/// These are build errors, naming the function:
///
/// * a context which is not a `void*` or `const void*`, such as a typed
///   pointer, or a context held in a struct;
/// * several callbacks which may share one context, which is a second
///   function pointer parameter taking a `void*` other than the destroy
///   function;
/// * a destroy function which is not a function pointer taking the context
///   alone and returning nothing;
/// * `scope = manual` on a function which builds its result in place: a
///   constructor, or one returning a class by value;
/// * a name matching nothing, matching more than one function, or matching a
///   function which autocxx did not bind or which nothing generates.
///
/// A Rust subclass does not override a virtual method taking a function
/// pointer, with or without the directive; calling the method from Rust is
/// unaffected.
///
/// A directive to be included inside
/// [`include_cpp`] - see [`include_cpp`] for general information.
#[macro_export]
macro_rules! callback {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// Chooses how a C++ `enum` is rendered in Rust.
///
/// By default an enum is an integer newtype with an associated constant per
/// enumerator, because a C++ enum object may hold values no enumerator names:
/// combining two flags and converting the result back to the enum type is
/// ordinary C++. `.0` is the value as the fixed-width integer of the
/// underlying type's width and signedness as the C++ compiler sees it - `i32`
/// for `enum E : int` - or `bool`, or for `char16_t`, `char32_t`, `char8_t`
/// and `wchar_t` autocxx's wrapper of that type, such as [`c_char16_t`]. An
/// unscoped enum with no fixed underlying type has no portable answer: MSVC
/// gives it `int`, while gcc and clang give one whose enumerators are all
/// non-negative `unsigned int`. The newtype is `Copy`, `Clone`, `PartialEq`,
/// `Eq`, `Hash` and `Default`, so its constants also work as `match`
/// patterns, beside a wildcard arm.
///
/// `E(raw)` builds any value. An enum with a fixed underlying type, which
/// every scoped enum has, holds every value of that type; one without holds
/// only the values in the bit range its enumerators span, and passing C++
/// any other value is undefined behaviour in C++.
///
/// The syntax is:
/// `enum_style!(StyleName, "FirstEnum", "SecondEnum")`
///
/// The styles are:
/// * `NewtypeEnum` - the newtype above. This is the default, so naming it
///   changes nothing.
/// * `BitfieldEnum` - the same newtype, plus `|`, `&`, `|=` and `&=`. This is
///   what you want for flags.
/// * `RustifiedEnum` - a native Rust `enum`, which can be matched
///   exhaustively and cast with `as`. Asking for it is a promise that C++
///   only ever stores one of the enumerators: a Rust `enum` holding any other
///   value is undefined behaviour. Values copied out of maps and exceptions
///   are checked against the enumerators, and no reference to one is handed
///   out of a container, a pair, a map or [`iterable`].
/// * `RustifiedNonExhaustiveEnum` - a native Rust `enum` marked
///   `#[non_exhaustive]`, so that your `match`es must have a catch-all arm
///   and adding a variant on the C++ side isn't a breaking change. It makes
///   the same promise.
///
/// Name each enum exactly as you would in [`generate`] - so a namespaced enum
/// is `"ns::Thing"`, and an enum nested inside a class is `"Outer_Inner"`,
/// because that is the name `bindgen` gives it. Repeat the directive to give
/// different styles to different enums. Asking for two different styles for
/// the same enum is an error, as is anything that isn't a plain name.
///
/// # Enums which keep the checks
///
/// Three kinds of newtype enum keep the checks a native Rust enum has. An
/// enum over `bool` holds only `false` and `true`. An enum another
/// `include_cpp!` block generates, taken here with [`extern_cpp_type`], is
/// checked against its enumerators when copied out unless it is a
/// `BitfieldEnum`, so a value which is none of them panics, and no reference
/// to one is handed out, as this block cannot see the other block's type. An
/// enum over `wchar_t`, whose width and signedness differ by target, is not
/// copied out of maps or exceptions and no reference to one is handed out of
/// a container.
///
/// A C++ variable named as a newtype enum in the same scope is not bound: the
/// newtype's constructor holds that name in Rust.
///
/// A directive to be included inside
/// [`include_cpp`] - see [`include_cpp`] for general information.
#[macro_export]
macro_rules! enum_style {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

/// Puts extra `#[derive(..)]` traits on the Rust type generated for a C++ one.
///
/// The syntax is:
/// `derive!("Type", "Debug", "PartialEq")`
///
/// Name the type exactly as you would in [`generate`] - so a namespaced type
/// is `"ns::Thing"`, and a type nested inside a class is `"Outer_Inner"`,
/// because that is the name `bindgen` gives it. Repeat the directive to add
/// more traits, or to name more types; asking twice for the same trait on the
/// same type is an error.
///
/// Each trait is written as you would inside `#[derive(..)]`, so a path works
/// too: `derive!("Thing", "num_enum::TryFromPrimitive")`. It is your job to
/// make sure the derive macro is in scope where the bindings are generated,
/// and that the type can satisfy it: `Clone` needs every field to be `Clone`,
/// `PartialEq` needs every field to be `PartialEq`, and so on. autocxx does
/// not check, so an impossible request comes back from `rustc` rather than
/// from autocxx.
///
/// # Only for types held by value
///
/// The trait goes onto the type autocxx re-exports, which means the directive
/// only works for a [`generate_pod`] type or an enum. Everything else is an
/// opaque type - autocxx emits a wrapper with no fields, precisely because
/// Rust must not look inside it - so there would be nothing for a derive to
/// work from, and asking is an error rather than a no-op.
///
/// `Default` on a native Rust enum is refused too. Nothing makes one
/// enumerator of a C++ enum the default, and a derived `Default` on an enum
/// with no variant marked `#[default]` does not compile. A newtype enum (see
/// [`enum_style`]) derives `Default` already, as the zero of its integer.
///
/// A directive to be included inside
/// [`include_cpp`] - see [`include_cpp`] for general information.
#[macro_export]
macro_rules! derive {
    ($($tt:tt)*) => { $crate::usage!{$($tt)*} };
}

#[doc(hidden)]
#[macro_export]
macro_rules! usage {
    (__docs) => {};
    ($($tt:tt)*) => {
        compile_error! {r#"usage:  include_cpp! {
                   #include "path/to/header.h"
                   generate!(...)
                   generate_pod!(...)
               }
"#}
    };
}

use std::pin::Pin;

#[doc(hidden)]
pub use autocxx_macro::include_cpp_impl;

#[doc(hidden)]
pub use autocxx_macro::cpp_semantics;

/// A function pointer a plain-data struct holds whose signature Rust would call
/// wrongly.
///
/// The field keeps its place, size and alignment, and its documentation says
/// why it is not a callable `Option<unsafe extern "C" fn(..)>`. Rust can see
/// whether it is null and what address it holds, copy it, and compare, order
/// and hash it as the `Option` it replaces can be; all of those go by the
/// address alone, null first. It cannot be called.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default)]
pub struct UnboundFunctionPointer(Option<unsafe extern "C" fn()>);

impl UnboundFunctionPointer {
    /// Whether C++ stored a null pointer here.
    #[must_use]
    pub fn is_null(&self) -> bool {
        self.0.is_none()
    }

    /// The address C++ stored here.
    #[must_use]
    pub fn as_ptr(&self) -> *const ::core::ffi::c_void {
        match self.0 {
            None => ::core::ptr::null(),
            Some(f) => f as *const ::core::ffi::c_void,
        }
    }

    /// The address as an integer, which every comparison goes by.
    fn address(&self) -> usize {
        self.as_ptr() as usize
    }
}

impl PartialEq for UnboundFunctionPointer {
    fn eq(&self, other: &Self) -> bool {
        self.address() == other.address()
    }
}

impl Eq for UnboundFunctionPointer {}

impl PartialOrd for UnboundFunctionPointer {
    fn partial_cmp(&self, other: &Self) -> Option<::std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for UnboundFunctionPointer {
    fn cmp(&self, other: &Self) -> ::std::cmp::Ordering {
        self.address().cmp(&other.address())
    }
}

impl ::std::hash::Hash for UnboundFunctionPointer {
    fn hash<H: ::std::hash::Hasher>(&self, state: &mut H) {
        self.address().hash(state);
    }
}

/// A transparent newtype over `$p` which cxx sees as the named C++ type `$c`.
macro_rules! ctype_newtype {
    ($r:ident, $c:expr, $p:ty, $d:expr) => {
        #[doc=$d]
        #[derive(Debug, Eq, Copy, Clone, PartialEq, Hash)]
        #[allow(non_camel_case_types)]
        #[repr(transparent)]
        pub struct $r(pub $p);

        /// # Safety
        ///
        /// We assert that the namespace and type ID refer to a C++
        /// type which is equivalent to this Rust type.
        unsafe impl cxx::ExternType for $r {
            type Id = cxx::type_id!($c);
            type Kind = cxx::kind::Trivial;
        }

        impl From<$p> for $r {
            fn from(val: $p) -> Self {
                Self(val)
            }
        }

        impl From<$r> for $p {
            fn from(val: $r) -> Self {
                val.0
            }
        }

        // The wrapper is over an integer, so a character type such as
        // `c_uchar` prints its value as a number rather than as a character.
        impl ::std::fmt::Display for $r {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                ::std::fmt::Display::fmt(&self.0, f)
            }
        }
    };
}

/// A binary operator of an integer newtype, and its assigning form where one
/// is named, each applying the wrapped integer's own operator.
macro_rules! ctype_operator {
    ($r:ident, $trait:ident, $method:ident, $op:tt) => {
        impl ::std::ops::$trait for $r {
            type Output = Self;
            #[inline]
            fn $method(self, rhs: Self) -> Self {
                Self(self.0 $op rhs.0)
            }
        }
    };
    ($r:ident, $trait:ident, $method:ident, $op:tt, $assign:ident, $assign_method:ident, $assign_op:tt) => {
        ctype_operator!($r, $trait, $method, $op);
        impl ::std::ops::$assign for $r {
            #[inline]
            fn $assign_method(&mut self, rhs: Self) {
                self.0 $assign_op rhs.0;
            }
        }
    };
}

/// [`ctype_newtype`] for an integer, with the ordering, arithmetic and bitwise
/// operators of the integer it wraps. Each applies the wrapped integer's own
/// operator, so overflow and division by zero behave as they do for it.
/// `signed` adds negation.
macro_rules! ctype_integer {
    ($r:ident, $c:expr, $p:ty, $d:expr, signed) => {
        ctype_integer!($r, $c, $p, $d, unsigned);
        impl ::std::ops::Neg for $r {
            type Output = Self;
            #[inline]
            fn neg(self) -> Self {
                Self(-self.0)
            }
        }
    };
    ($r:ident, $c:expr, $p:ty, $d:expr, unsigned) => {
        ctype_newtype!($r, $c, $p, $d);

        impl Default for $r {
            fn default() -> Self {
                Self(0)
            }
        }

        impl PartialOrd for $r {
            fn partial_cmp(&self, other: &Self) -> Option<::std::cmp::Ordering> {
                Some(self.cmp(other))
            }
        }

        impl Ord for $r {
            fn cmp(&self, other: &Self) -> ::std::cmp::Ordering {
                self.0.cmp(&other.0)
            }
        }

        ctype_operator!($r, Add, add, +, AddAssign, add_assign, +=);
        ctype_operator!($r, Sub, sub, -, SubAssign, sub_assign, -=);
        ctype_operator!($r, Mul, mul, *, MulAssign, mul_assign, *=);
        ctype_operator!($r, Div, div, /, DivAssign, div_assign, /=);
        ctype_operator!($r, Rem, rem, %, RemAssign, rem_assign, %=);
        ctype_operator!($r, BitAnd, bitand, &);
        ctype_operator!($r, BitOr, bitor, |);
        ctype_operator!($r, BitXor, bitxor, ^);

        impl ::std::ops::Not for $r {
            type Output = Self;
            #[inline]
            fn not(self) -> Self {
                Self(!self.0)
            }
        }

        impl ::std::ops::Shl<u32> for $r {
            type Output = Self;
            #[inline]
            fn shl(self, rhs: u32) -> Self {
                Self(self.0 << rhs)
            }
        }

        impl ::std::ops::Shr<u32> for $r {
            type Output = Self;
            #[inline]
            fn shr(self, rhs: u32) -> Self {
                Self(self.0 >> rhs)
            }
        }
    };
}

/// One of the variable-length C integers, whose Rust width is whatever
/// `std::os::raw` says it is on this target.
macro_rules! ctype_wrapper {
    ($r:ident, $c:expr, $d:expr, $sign:ident) => {
        ctype_integer!($r, $c, ::std::os::raw::$r, $d, $sign);
    };
}

ctype_wrapper!(
    c_ulonglong,
    "c_ulonglong",
    "Newtype wrapper for an unsigned long long",
    unsigned
);
ctype_wrapper!(
    c_longlong,
    "c_longlong",
    "Newtype wrapper for a long long",
    signed
);
ctype_wrapper!(
    c_ulong,
    "c_ulong",
    "Newtype wrapper for an unsigned long",
    unsigned
);
ctype_wrapper!(c_long, "c_long", "Newtype wrapper for a long", signed);
ctype_wrapper!(
    c_ushort,
    "c_ushort",
    "Newtype wrapper for an unsigned short",
    unsigned
);
ctype_wrapper!(c_short, "c_short", "Newtype wrapper for an short", signed);
ctype_wrapper!(
    c_uint,
    "c_uint",
    "Newtype wrapper for an unsigned int",
    unsigned
);
ctype_wrapper!(c_int, "c_int", "Newtype wrapper for an int", signed);
// A character type, given only what the character newtypes below have.
ctype_newtype!(
    c_uchar,
    "c_uchar",
    ::std::os::raw::c_uchar,
    "Newtype wrapper for an unsigned char"
);

// The fixed-width C integers, under names cxx has no atom for.
//
// cxx spells `uint32_t` as its `u32` atom and turns down a `unique_ptr` of any
// of its atoms - `check_type_unique_ptr` - so `std::unique_ptr<uint32_t>` has
// no cxx spelling at all. It is the same C++ type as some `unsigned` something
// which does have a wrapper above, so autocxx names a `unique_ptr` payload
// with the wrapper of the width C++ actually wrote, and cxx sees a named type
// it will emit shims for on request. See google/autocxx#422.
//
// These are not substituted anywhere else: a `uint32_t` by value, in a
// `std::vector` or in a `std::shared_ptr` is a plain `u32`, which is what cxx
// wants there and what callers have always seen.
ctype_integer!(
    c_u8,
    "c_u8",
    u8,
    "Newtype wrapper for a `uint8_t`",
    unsigned
);
ctype_integer!(c_i8, "c_i8", i8, "Newtype wrapper for an `int8_t`", signed);
ctype_integer!(
    c_u16,
    "c_u16",
    u16,
    "Newtype wrapper for a `uint16_t`",
    unsigned
);
ctype_integer!(
    c_i16,
    "c_i16",
    i16,
    "Newtype wrapper for an `int16_t`",
    signed
);
ctype_integer!(
    c_u32,
    "c_u32",
    u32,
    "Newtype wrapper for a `uint32_t`",
    unsigned
);
ctype_integer!(
    c_i32,
    "c_i32",
    i32,
    "Newtype wrapper for an `int32_t`",
    signed
);
ctype_integer!(
    c_u64,
    "c_u64",
    u64,
    "Newtype wrapper for a `uint64_t`",
    unsigned
);
ctype_integer!(
    c_i64,
    "c_i64",
    i64,
    "Newtype wrapper for an `int64_t`",
    signed
);

// The two 128-bit C++ integers, which cxx has no atom for at all - so unlike
// the eight above, these wrappers are how the types cross in every position,
// not only inside a `unique_ptr`. `autocxx::c_type_vectors` has no entry for
// either, because MSVC has neither type and that file compiles everywhere; the
// engine refuses a container of one and says so.
ctype_integer!(
    c_i128,
    "c_i128",
    i128,
    "Newtype wrapper for a C++ __int128",
    signed
);
ctype_integer!(
    c_u128,
    "c_u128",
    u128,
    "Newtype wrapper for a C++ unsigned __int128",
    unsigned
);

// A newtype rather than a re-export of `std::ffi::c_void`: the generated bridge
// aliases this type inside `extern "C++"`, which asks for `cxx::ExternType`;
// cxx implements that for no `c_void`, and a foreign trait on a foreign type is
// E0117.
/// Newtype wrapper for a C void. Only useful as a `*c_void`
#[allow(non_camel_case_types)]
#[repr(transparent)]
pub struct c_void(pub ::std::os::raw::c_void);

/// # Safety
///
/// We assert that the namespace and type ID refer to a C++
/// type which is equivalent to this Rust type.
unsafe impl cxx::ExternType for c_void {
    type Id = cxx::type_id!(c_void);
    type Kind = cxx::kind::Trivial;
}

/// The `std::vector` and smart pointer glue for the `c_*` newtypes above.
///
/// Lives in its own file because `cxx-build` reads the source to find the
/// bridge, and honours any `#[cfg]` it finds there - so the feature gate has
/// to be here, on the `mod`, rather than on the bridge itself.
#[cfg(feature = "c-type-vectors")]
mod c_type_vectors;

/// The bitwise operators of a character type wrapper, which a
/// [`BitfieldEnum`](enum_style) over that character type combines values with.
macro_rules! character_bitwise_ops {
    ($($ty:ident),*) => {$(
        impl ::std::ops::BitOr for $ty {
            type Output = Self;
            fn bitor(self, other: Self) -> Self {
                Self(self.0 | other.0)
            }
        }
        impl ::std::ops::BitOrAssign for $ty {
            fn bitor_assign(&mut self, other: Self) {
                self.0 |= other.0;
            }
        }
        impl ::std::ops::BitAnd for $ty {
            type Output = Self;
            fn bitand(self, other: Self) -> Self {
                Self(self.0 & other.0)
            }
        }
        impl ::std::ops::BitAndAssign for $ty {
            fn bitand_assign(&mut self, other: Self) {
                self.0 &= other.0;
            }
        }
    )*};
}

character_bitwise_ops!(c_char16_t, c_wchar_t, c_char32_t, c_char8_t);

/// A C++ `char16_t`. Like the other C type wrappers here, this is a
/// transparent newtype over the Rust integer of the same width, so a value
/// crosses between the two with `.0` or [`From`].
#[derive(Debug, Default, Eq, Copy, Clone, PartialEq, Hash)]
#[allow(non_camel_case_types)]
#[repr(transparent)]
pub struct c_char16_t(pub u16);

/// # Safety
///
/// We assert that the namespace and type ID refer to a C++
/// type which is equivalent to this Rust type.
unsafe impl cxx::ExternType for c_char16_t {
    type Id = cxx::type_id!(c_char16_t);
    type Kind = cxx::kind::Trivial;
}

impl From<u16> for c_char16_t {
    fn from(val: u16) -> Self {
        Self(val)
    }
}

impl From<c_char16_t> for u16 {
    fn from(val: c_char16_t) -> Self {
        val.0
    }
}

// Numeric, not a character, like every c_* newtype: the wrapper is over an
// integer. The other three character newtypes below do the same.
impl ::std::fmt::Display for c_char16_t {
    fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
        ::std::fmt::Display::fmt(&self.0, f)
    }
}

/// The Rust integer which a C++ `wchar_t` is, on this target.
///
/// Unlike `char16_t`, `wchar_t` has no fixed representation: its width and its
/// signedness are both the target's to choose, so this is a `cfg` and not a
/// constant. Getting the width wrong would make [`c_wchar_t`] a different size
/// from the C++ type it stands in for and every value would be read from the
/// wrong bytes, with nothing in the generated code to notice - so the four arms
/// below were checked against `clang -dM -E`'s `__WCHAR_TYPE__` for every
/// target `rustc --print target-list` names, and agree with it on all of them.
/// They are mutually exclusive and exhaustive by construction.
///
/// - 16-bit unsigned: everything using the Microsoft ABI, plus Cygwin and
///   UEFI, which are `unsigned short` for the same reason.
/// - 16-bit signed: AVR and MSP430, where `int` is itself 16 bits.
/// - 32-bit unsigned: AAPCS (`arm`, `aarch64`) - except Darwin, NetBSD and
///   OpenBSD, each of which overrides it - and AIX.
/// - 32-bit signed: everywhere else, which is most places.
///
/// The `libc` crate keeps the same table and differs on three tier-3 targets
/// (`csky`, `hexagon`, and `riscv64` on Android, where it says unsigned and
/// clang says `int`); clang is the authority here, because clang is what
/// compiles the C++ this has to match.
///
/// The integration test `test_wchar_t_values` asks the C++ compiler for
/// `sizeof(wchar_t)` and its signedness and asserts the choice here matches, so
/// every platform the test suite runs on checks its own row: CI's Linux
/// x86-64, macOS Arm and both Windows targets. The width alone is checked at
/// C++ compile time by a `static_assert` - one in `c_type_vectors.h` against a
/// size `build.rs` derives from the same conditions as these arms, and one the
/// engine writes into every generated header which mentions `wchar_t` - so a
/// compiler told `-fshort-wchar` says so instead of reading values from the
/// wrong bytes.
#[cfg(any(windows, target_os = "cygwin", target_os = "uefi"))]
#[allow(non_camel_case_types)]
pub type wchar_t = u16;

/// The Rust integer which a C++ `wchar_t` is, on this target. See the first
/// definition of this alias for the rationale.
#[cfg(all(
    not(any(windows, target_os = "cygwin", target_os = "uefi")),
    any(target_arch = "avr", target_arch = "msp430")
))]
#[allow(non_camel_case_types)]
pub type wchar_t = i16;

/// The Rust integer which a C++ `wchar_t` is, on this target. See the first
/// definition of this alias for the rationale.
#[cfg(all(
    not(any(windows, target_os = "cygwin", target_os = "uefi")),
    not(any(target_arch = "avr", target_arch = "msp430")),
    any(
        target_os = "aix",
        all(
            any(target_arch = "arm", target_arch = "aarch64"),
            not(target_vendor = "apple"),
            not(any(target_os = "netbsd", target_os = "openbsd"))
        )
    )
))]
#[allow(non_camel_case_types)]
pub type wchar_t = u32;

/// The Rust integer which a C++ `wchar_t` is, on this target. See the first
/// definition of this alias for the rationale. This arm is the complement of
/// the three above.
#[cfg(all(
    not(any(windows, target_os = "cygwin", target_os = "uefi")),
    not(any(target_arch = "avr", target_arch = "msp430")),
    not(any(
        target_os = "aix",
        all(
            any(target_arch = "arm", target_arch = "aarch64"),
            not(target_vendor = "apple"),
            not(any(target_os = "netbsd", target_os = "openbsd"))
        )
    ))
))]
#[allow(non_camel_case_types)]
pub type wchar_t = i32;

/// A C++ `wchar_t`.
///
/// Like the other C type wrappers here, this is a transparent newtype over the
/// Rust integer of the same width, so a value crosses between the two with `.0`
/// or [`From`]. That integer is [`wchar_t`], which is chosen per target.
#[derive(Debug, Default, Eq, Copy, Clone, PartialEq, Hash)]
#[allow(non_camel_case_types)]
#[repr(transparent)]
pub struct c_wchar_t(pub wchar_t);

/// # Safety
///
/// We assert that the namespace and type ID refer to a C++
/// type which is equivalent to this Rust type.
unsafe impl cxx::ExternType for c_wchar_t {
    type Id = cxx::type_id!(c_wchar_t);
    type Kind = cxx::kind::Trivial;
}

impl From<wchar_t> for c_wchar_t {
    fn from(val: wchar_t) -> Self {
        Self(val)
    }
}

impl From<c_wchar_t> for wchar_t {
    fn from(val: c_wchar_t) -> Self {
        val.0
    }
}

impl ::std::fmt::Display for c_wchar_t {
    fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
        ::std::fmt::Display::fmt(&self.0, f)
    }
}

/// A C++ `char32_t`. Like the other C type wrappers here, this is a
/// transparent newtype over the Rust integer of the same width, so a value
/// crosses between the two with `.0` or [`From`].
#[derive(Debug, Default, Eq, Copy, Clone, PartialEq, Hash)]
#[allow(non_camel_case_types)]
#[repr(transparent)]
pub struct c_char32_t(pub u32);

/// # Safety
///
/// We assert that the namespace and type ID refer to a C++
/// type which is equivalent to this Rust type.
unsafe impl cxx::ExternType for c_char32_t {
    type Id = cxx::type_id!(c_char32_t);
    type Kind = cxx::kind::Trivial;
}

impl From<u32> for c_char32_t {
    fn from(val: u32) -> Self {
        Self(val)
    }
}

impl From<c_char32_t> for u32 {
    fn from(val: c_char32_t) -> Self {
        val.0
    }
}

impl ::std::fmt::Display for c_char32_t {
    fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
        ::std::fmt::Display::fmt(&self.0, f)
    }
}

/// A C++20 `char8_t`. Like the other C type wrappers here, this is a
/// transparent newtype over the Rust integer of the same width, so a value
/// crosses between the two with `.0` or [`From`].
#[derive(Debug, Default, Eq, Copy, Clone, PartialEq, Hash)]
#[allow(non_camel_case_types)]
#[repr(transparent)]
pub struct c_char8_t(pub u8);

/// # Safety
///
/// We assert that the namespace and type ID refer to a C++
/// type which is equivalent to this Rust type.
unsafe impl cxx::ExternType for c_char8_t {
    type Id = cxx::type_id!(c_char8_t);
    type Kind = cxx::kind::Trivial;
}

impl From<u8> for c_char8_t {
    fn from(val: u8) -> Self {
        Self(val)
    }
}

impl From<c_char8_t> for u8 {
    fn from(val: c_char8_t) -> Self {
        val.0
    }
}

impl ::std::fmt::Display for c_char8_t {
    fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
        ::std::fmt::Display::fmt(&self.0, f)
    }
}

#[cfg(test)]
mod ctype_tests {
    use super::{
        c_char16_t, c_char32_t, c_char8_t, c_i128, c_i64, c_int, c_long, c_short, c_u8, c_uchar,
        c_uint, c_ulonglong, c_ushort, c_wchar_t,
    };

    #[test]
    fn display_forwards_to_the_wrapped_integer() {
        assert_eq!(c_int(-12).to_string(), "-12");
        assert_eq!(c_uint(13).to_string(), "13");
        assert_eq!(c_uchar(b'A').to_string(), "65");
        // Formatting flags reach the integer rather than being swallowed.
        assert_eq!(format!("{:>5}", c_i64(-7)), "   -7");
        // The character newtypes print numerically too.
        assert_eq!(c_char8_t(200).to_string(), "200");
        assert_eq!(c_char16_t(0x2603).to_string(), "9731");
        assert_eq!(c_char32_t(0x1F600).to_string(), "128512");
        assert_eq!(c_wchar_t(65).to_string(), "65");
        assert_eq!(format!("{:04}", c_wchar_t(7)), "0007");
    }

    #[test]
    fn character_wrappers_combine_bitwise() {
        assert_eq!(c_char16_t(0x41) | c_char16_t(0x2), c_char16_t(0x43));
        assert_eq!(c_char8_t(0x6) & c_char8_t(0x3), c_char8_t(0x2));
        let mut c = c_char32_t(0x10);
        c |= c_char32_t(0x1);
        c &= c_char32_t(0x11);
        assert_eq!(c, c_char32_t(0x11));
        let mut w = c_wchar_t(0x4);
        w |= c_wchar_t(0x1);
        assert_eq!(w & c_wchar_t(0x5), c_wchar_t(0x5));
    }

    #[test]
    fn arithmetic_is_the_wrapped_integers() {
        assert_eq!(c_int(7) + c_int(5), c_int(12));
        assert_eq!(c_int(7) - c_int(5), c_int(2));
        assert_eq!(c_long(7) * c_long(5), c_long(35));
        assert_eq!(c_uint(7) / c_uint(2), c_uint(3));
        assert_eq!(c_int(-7) % c_int(2), c_int(-1));
        assert_eq!(-c_short(4), c_short(-4));
        assert_eq!(c_i128(1) << 100, c_i128(1i128 << 100));
        let mut n = c_ulonglong(10);
        n += c_ulonglong(5);
        n -= c_ulonglong(3);
        n *= c_ulonglong(4);
        n /= c_ulonglong(6);
        n %= c_ulonglong(5);
        assert_eq!(n, c_ulonglong(3));
    }

    #[test]
    fn bit_operators_are_the_wrapped_integers() {
        assert_eq!(c_uint(0b1100) & c_uint(0b1010), c_uint(0b1000));
        assert_eq!(c_uint(0b1100) | c_uint(0b1010), c_uint(0b1110));
        assert_eq!(c_uint(0b1100) ^ c_uint(0b1010), c_uint(0b0110));
        assert_eq!(!c_u8(0b1111_0000), c_u8(0b0000_1111));
        assert_eq!(c_ushort(1) << 3, c_ushort(8));
        assert_eq!(c_int(-16) >> 2, c_int(-4));
    }

    #[test]
    fn compares_with_itself() {
        assert!(c_int(3) < c_int(4));
        assert_eq!(c_long(-1).max(c_long(2)), c_long(2));
        assert!(c_ulonglong(3) <= c_ulonglong(3));
        assert_eq!(c_int::default(), c_int(0));
        let mut sorted = [c_uint(3), c_uint(1), c_uint(2)];
        sorted.sort();
        assert_eq!(sorted, [c_uint(1), c_uint(2), c_uint(3)]);
    }

    /// A comparison with a converted integer picks its type from the one
    /// `PartialEq` the newtype has, so it stays unambiguous.
    #[test]
    fn compares_with_a_converted_integer() {
        let x = c_int(5);
        let y: i32 = 5;
        assert_eq!(x, y.into());
        assert_eq!(x, y.into());
        assert_eq!(x, 5.into());
        assert!(c_long(6) > 5.into());
        let shift: u8 = 1;
        assert_eq!(c_uint(1) << shift.into(), c_uint(2));
        assert_eq!(c_uint(4) >> 1, c_uint(2));
    }

    /// Overflow does whatever the wrapped integer's operator does in this
    /// build: both panic or both wrap.
    #[test]
    fn overflow_behaves_as_the_wrapped_integer() {
        use std::hint::black_box;
        use std::panic::catch_unwind;
        let primitive = catch_unwind(|| black_box(i32::MAX) + black_box(1));
        let wrapped = catch_unwind(|| black_box(c_int(i32::MAX)) + black_box(c_int(1)));
        match (primitive, wrapped) {
            (Ok(primitive), Ok(wrapped)) => assert_eq!(wrapped, c_int(primitive)),
            (Err(_), Err(_)) => {}
            (primitive, wrapped) => panic!(
                "the primitive {} where the newtype {}",
                if primitive.is_ok() {
                    "wrapped"
                } else {
                    "panicked"
                },
                if wrapped.is_ok() {
                    "wrapped"
                } else {
                    "panicked"
                }
            ),
        }
        let primitive = catch_unwind(|| -black_box(i64::MIN));
        let wrapped = catch_unwind(|| -black_box(c_i64(i64::MIN)));
        assert_eq!(primitive.ok().map(c_i64), wrapped.ok());
    }

    #[test]
    #[should_panic(expected = "divide by zero")]
    fn division_by_zero_panics() {
        let _ = c_uint(1) / c_uint(0);
    }
}

/// autocxx couldn't generate these bindings.
///
/// If you come across a method, type or function which refers to this type, it
/// indicates that autocxx couldn't generate that binding. A documentation
/// comment should be attached indicating the reason.
#[allow(dead_code)]
pub struct BindingGenerationFailure {
    _unallocatable: [*const u8; 0],
    _pinned: core::marker::PhantomData<core::marker::PhantomPinned>,
}

/// Tools to export Rust code to C++.
// These are in a mod to avoid shadowing the definitions of the
// directives above, which, being macro_rules, are unavoidably
// in the crate root but must be function-style macros to keep
// the include_cpp impl happy.
pub mod extern_rust {

    /// Declare that this is a Rust type which is to be exported to C++.
    /// You can use this in two ways:
    /// * as an attribute macro on a Rust type, for instance:
    ///   ```
    ///   # use autocxx_macro::extern_rust_type as extern_rust_type;
    ///   #[extern_rust_type]
    ///   struct Bar;
    ///   ```
    /// * as a directive within the [`include_cpp`] macro, in which case
    ///   provide the type path in brackets:
    ///   ```
    ///   # use autocxx_macro::include_cpp_impl as include_cpp;
    ///   include_cpp!(
    ///   #   parse_only!()
    ///       #include "input.h"
    ///       extern_rust_type!(Bar)
    ///       safety!(unsafe)
    ///   );
    ///   struct Bar;
    ///   ```
    /// These may be used within references in the signatures of C++ functions,
    /// for instance. This will contribute to an `extern "Rust"` section of the
    /// generated `cxx` bindings, and this type will appear in the C++ header
    /// generated for use in C++.
    ///
    /// # Finding these bindings from C++
    ///
    /// You will likely need to forward-declare this type within your C++ headers
    /// before you can use it in such function signatures. autocxx can't generate
    /// headers (with this type definition) until it's parsed your header files;
    /// logically therefore if your header files mention one of these types
    /// it's impossible for them to see the definition of the type.
    ///
    /// If you're using multiple sets of `include_cpp!` directives, or
    /// a mixture of `include_cpp!` and `#[cxx::bridge]` bindings, then you
    /// may be able to `#include "cxxgen.h"` to refer to the generated C++
    /// function prototypes. In this particular circumstance, you'll want to know
    /// how exactly the `cxxgen.h` header is named, because one will be
    /// generated for each of the sets of bindings encountered. The pattern
    /// can be set manually using `autocxxgen`'s command-line options. If you're
    /// using `autocxx`'s `build.rs` support, those headers will be named
    /// `cxxgen.h`, `cxxgen1.h`, `cxxgen2.h` according to the order in which
    /// the `include_cpp` or `cxx::bridge` bindings are encountered.
    pub use autocxx_macro::extern_rust_type;

    /// Declare that a given function is a Rust function which is to be exported
    /// to C++. This is used as an attribute macro on a Rust function, for instance:
    /// ```
    /// # use autocxx_macro::extern_rust_function as extern_rust_function;
    /// #[extern_rust_function]
    /// pub fn call_me_from_cpp() { }
    /// ```
    ///
    /// See [`extern_rust_type`] for details of how to find the generated
    /// declarations from C++.
    pub use autocxx_macro::extern_rust_function;
}

/// Equivalent to [`std::convert::AsMut`], but returns a pinned mutable reference
/// such that cxx methods can be called on it.
pub trait PinMut<T>: AsRef<T> {
    /// Return a pinned mutable reference to a type.
    fn pin_mut(&mut self) -> std::pin::Pin<&mut T>;
}

/// Provides utility functions to emplace any [`moveit::New`] into a
/// [`cxx::UniquePtr`]. Automatically imported by the autocxx prelude
/// and implemented by any (autocxx-related) [`moveit::New`].
pub trait WithinUniquePtr {
    type Inner: UniquePtrTarget + MakeCppStorage;
    /// Create this item within a [`cxx::UniquePtr`].
    fn within_unique_ptr(self) -> cxx::UniquePtr<Self::Inner>;
}

/// Provides utility functions to emplace any [`moveit::New`] into a
/// [`Box`]. Automatically imported by the autocxx prelude
/// and implemented by any (autocxx-related) [`moveit::New`].
pub trait WithinBox {
    type Inner;
    /// Create this item inside a pinned box. This is a good option if you
    /// want to own this object within Rust, and want to create Rust references
    /// to it.
    fn within_box(self) -> Pin<Box<Self::Inner>>;
    /// Create this item inside a [`CppPin`]. This is a good option if you
    /// want to own this option within Rust, but you want to create [`CppRef`]
    /// C++ references to it.
    fn within_cpp_pin(self) -> CppPin<Self::Inner>;
}

use crate::moveit::Emplace;
use crate::moveit::MakeCppStorage;
use cxx::kind::Trivial;
use cxx::ExternType;

impl<N, T> WithinUniquePtr for N
where
    N: New<Output = T>,
    T: UniquePtrTarget + MakeCppStorage,
{
    type Inner = T;
    fn within_unique_ptr(self) -> cxx::UniquePtr<T> {
        UniquePtr::emplace(self)
    }
}

impl<N, T> WithinBox for N
where
    N: New<Output = T>,
{
    type Inner = T;
    fn within_box(self) -> Pin<Box<T>> {
        Box::emplace(self)
    }
    fn within_cpp_pin(self) -> CppPin<Self::Inner> {
        CppPin::from_pinned_box(Box::emplace(self))
    }
}

/// Emulates the [`WithinUniquePtr`] trait, but for trivial (plain old data) types.
/// This allows such types to behave identically if a type is changed from
/// `generate!` to `generate_pod!`.
///
/// (Ideally, this would be the exact same trait as [`WithinUniquePtr`] but this runs
/// the risk of conflicting implementations. Negative trait bounds would solve
/// this!)
pub trait WithinUniquePtrTrivial: UniquePtrTarget + Sized + Unpin {
    fn within_unique_ptr(self) -> cxx::UniquePtr<Self>;
}

impl<T> WithinUniquePtrTrivial for T
where
    T: UniquePtrTarget + ExternType<Kind = Trivial> + Sized + Unpin,
{
    fn within_unique_ptr(self) -> cxx::UniquePtr<T> {
        UniquePtr::new(self)
    }
}

/// Emulates the [`WithinBox`] trait, but for trivial (plain old data) types.
/// This allows such types to behave identically if a type is changed from
/// `generate!` to `generate_pod!`.
///
/// (Ideally, this would be the exact same trait as [`WithinBox`] but this runs
/// the risk of conflicting implementations. Negative trait bounds would solve
/// this!)
pub trait WithinBoxTrivial: Sized + Unpin {
    fn within_box(self) -> Pin<Box<Self>>;
}

impl<T> WithinBoxTrivial for T
where
    T: ExternType<Kind = Trivial> + Sized + Unpin,
{
    fn within_box(self) -> Pin<Box<T>> {
        Pin::new(Box::new(self))
    }
}

use crate::moveit::New;
use cxx::memory::UniquePtrTarget;
use cxx::UniquePtr;
pub use rvalue_param::RValueParam;
pub use rvalue_param::RValueParamHandler;
pub use value_param::as_copy;
pub use value_param::as_mov;
pub use value_param::as_new;
pub use value_param::ValueParam;
pub use value_param::ValueParamHandler;

/// Imports which you're likely to want to use.
pub mod prelude {
    pub use crate::as_copy;
    pub use crate::as_mov;
    pub use crate::as_new;
    pub use crate::c_i128;
    pub use crate::c_i16;
    pub use crate::c_i32;
    pub use crate::c_i64;
    pub use crate::c_i8;
    pub use crate::c_int;
    pub use crate::c_long;
    pub use crate::c_longlong;
    pub use crate::c_short;
    pub use crate::c_u128;
    pub use crate::c_u16;
    pub use crate::c_u32;
    pub use crate::c_u64;
    pub use crate::c_u8;
    pub use crate::c_uchar;
    pub use crate::c_uint;
    pub use crate::c_ulong;
    pub use crate::c_ulonglong;
    pub use crate::c_ushort;
    pub use crate::c_void;
    pub use crate::cpp_semantics;
    pub use crate::include_cpp;
    pub use crate::moveit::moveit;
    pub use crate::moveit::new::New;
    pub use crate::moveit::new::TryNew;
    pub use crate::moveit::slot;
    pub use crate::moveit::Emplace;
    pub use crate::AsCppMutRef;
    pub use crate::AsCppRef;
    pub use crate::CppMutRef;
    pub use crate::CppPin;
    pub use crate::CppRef;
    pub use crate::CppUniquePtrPin;
    pub use crate::PinMut;
    pub use crate::RValueParam;
    pub use crate::TryWithinBox;
    pub use crate::TryWithinUniquePtr;
    pub use crate::ValueParam;
    pub use crate::VolatileConstPtr;
    pub use crate::VolatilePtr;
    pub use crate::WithinBox;
    pub use crate::WithinBoxTrivial;
    pub use crate::WithinUniquePtr;
    pub use crate::WithinUniquePtrTrivial;
    pub use cxx::UniquePtr;
}

/// Re-export cxx such that clients can use the same version as
/// us. This doesn't enable clients to avoid depending on the cxx
/// crate too, unfortunately, since generated `cxx::bridge` code
/// refers explicitly to `::cxx`. See
/// <https://github.com/google/autocxx/issues/36>
pub use cxx;
