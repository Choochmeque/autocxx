<!-- description: How C++ values, references and pointers appear in Rust with autocxx, including pointers to pointers, returned references and tips for cxx::UniquePtr. -->

# Pointers, references, values

`autocxx` knows how to deal with C++ APIs which take C++ types:
* By value
* By reference (const or not)
* By raw pointer
* By `std::unique_ptr`
* By `std::shared_ptr`
* By `std::weak_ptr`
* By rvalue reference (that is, as a move parameter)

(all of this is because the underlying [`cxx`](https://cxx.rs) crate has such versatility).
Some of these have some quirks in the way they're exposed in Rust, described below.

## Passing between C++ and Rust by value

See the section on [C++ types](cpp_types.md) for the distinction between POD and non-POD types.
POD types can be passed around however you like. Non-POD types can be passed into functions
in various ways - see [calling C++ functions](cpp_functions.md) for more details.

## References and pointers

We follow [`cxx`](https://cxx.rs) norms here. Specifically:

* A C++ reference becomes a Rust reference
* A C++ pointer becomes a Rust pointer.
* If a reference is returned with an ambiguous lifetime, we don't generate
  code for the function
* If a reference is returned with nothing to borrow from, the function is
  `unsafe` and you choose the lifetime (see [below](#references-returned-with-nothing-to-borrow-from))
* Pointers require use of `unsafe`, references don't necessarily.

That last point is key. If your C++ API takes pointers, you're going
to have to use `unsafe`. Similarly, if your C++ API returns a pointer,
you'll have to use `unsafe` to do anything useful with the pointer in Rust.
This is intentional: a pointer from C++ might be subject to concurrent
mutation, or it might have a lifetime that could disappear at any moment.
As a human, you must promise that you understand the constraints around
use of that pointer and that's what the `unsafe` keyword is for.

A parameter which is a reference to a pointer - `T*&`, `T* const&` - counts
as a pointer for this purpose: C++ can dereference the pointer it finds behind
the reference exactly as it could one passed by value, so the function is
`unsafe` to call. The parameter itself arrives as a reference to a Rust pointer:
`Pin<&mut *mut T>` for `T*&`, `&*mut T` for `T* const&`. This holds under every
`safety!` policy and for every kind of function, so a Rust subclass which
overrides a virtual method with such a parameter writes the override as
`unsafe fn`. A function which only *returns* a reference to a pointer is not
`unsafe`, any more than one returning a pointer is.

Exactly the same issues apply to C++ references _in theory_, but in practice,
they usually don't. Therefore [`cxx`](https://cxx.rs) has taken the view that we can "trust"
a C++ reference to a higher degree than a pointer, and autocxx follows that
lead (in fact we 'trust' references even slightly more than cxx).
In practice, of course, references are rarely return values from C++
APIs so we rarely have to navel-gaze about the trustworthiness of a
reference.

(See also the discussion of [`safety`](safety.md) - if you haven't specified
an unsafety policy, _all_ C++ APIs require `unsafe` so the discussion is moot.

If you're given a C++ object by pointer, and you want to interact with it,
you'll need to figure out the guarantees attached to the C++ object - most
notably its lifetime. To see some of the decision making process involved
see the [Steam example](https://github.com/Choochmeque/autocxx/tree/main/examples/steam-mini/src/main.rs).

## Pointers to pointers

A pointer to a pointer becomes the Rust pointer to a pointer it is, at any depth
and with `const` at any level: `int**` is `*mut *mut c_int`, and
`const char* const*` is `*const *const c_char`. It binds wherever a pointer
does - as a parameter, a return value or a field of a POD struct, behind a
typedef, in a virtual method a Rust subclass overrides, and as the element of a
`std::vector`.

The rules for a single pointer apply unchanged. A function which takes one is
`unsafe`; one which returns it is not, though reading through the result is.

Two uses are common. An out-parameter, which C++ fills in with a pointer, is
given the address of a Rust pointer variable. An array of pointers is given the
address of its first element.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"#include <cstdint>
struct Widget {
    uint32_t id;
};
inline void make_widget(Widget** out, uint32_t id) { *out = new Widget{id}; }
inline void destroy_widget(Widget* widget) { delete widget; }
inline uint32_t sum_through(const uint32_t* const* items, int count) {
    uint32_t total = 0;
    for (int i = 0; i < count; i++) total += *items[i];
    return total;
}
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate_pod!("Widget")
    generate!("make_widget")
    generate!("destroy_widget")
    generate!("sum_through")
}

fn main() {
    let mut widget: *mut ffi::Widget = std::ptr::null_mut();
    unsafe { ffi::make_widget(&mut widget, 11) };
    assert_eq!(unsafe { (*widget).id }, 11);
    unsafe { ffi::destroy_widget(widget) };

    let (a, b) = (3u32, 4u32);
    let items: [*const u32; 2] = [&a, &b];
    assert_eq!(unsafe { ffi::sum_through(items.as_ptr(), c_int(2)) }, 7);
}
}
)
```

### `argc` and `argv`

The `char** argv` of a C++ entry point is one of these, and arrives as
`*mut *mut c_char`.
[`ArgvHolder`](https://docs.rs/autocxx/latest/autocxx/struct.ArgvHolder.html)
builds the pair from Rust strings and owns the storage C++ is pointed at, so
keep it alive for as long as C++ keeps the pointer.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"inline int count_flags(int argc, char** argv) {
    int flags = 0;
    for (int i = 1; i < argc; i++)
        if (argv[i][0] == '-') flags++;
    return flags;
}
",
{
use autocxx::prelude::*;
use autocxx::ArgvHolder;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("count_flags")
}

fn main() {
    let mut args = ArgvHolder::new(["engine", "--headless", "scene.dat"]).unwrap();
    let flags = unsafe { ffi::count_flags(c_int(args.argc()), args.argv()) };
    assert_eq!(flags, c_int(1));
}
}
)
```

### Pointer shapes which are refused

An rvalue reference to a pointer - `T*&&`, with any qualifiers and whether
written out or reached through a typedef - is refused. `autocxx` passes an
rvalue reference parameter as something safe Rust can build, and a pointer
handed to C++ that way would be one nobody had promised was valid. Bind a C++
function which takes the pointer by value and forwards it:

```cpp
void adopt(Widget*&& widget);
inline void adopt_ptr(Widget* widget) { adopt(std::move(widget)); }
```

A `volatile` more than one pointer or reference deep, such as `volatile T**` or
`volatile T*&`, is refused too, with one exception: see
[`volatile`](other_features.md#volatile).

So is a pointer to an array, `T (*)[N]`: see
[`std::array`](cpp_types.md#stdarray).

## References returned with nothing to borrow from

A singleton accessor returns a reference which no parameter lends:

```cpp
class Registry {
public:
    static Registry& instance();
    void bump();
};
```

There is no input for the returned reference to borrow from, so `autocxx`
cannot give it a lifetime. Such a function is bound as an `unsafe fn` whose
lifetime you choose:

```rust,ignore
pub unsafe fn instance<'a>() -> Pin<&'a mut Registry>;
```

It is `unsafe` whatever the [`safety!`](safety.md) policy says. Calling
`instance()` twice gives Rust two `&mut` to one object, which C++ allows and
Rust does not, so the call is your promise that the object outlives the
reference and that no other reference to it is used while this one is alive.
For a `const` reference the promise is that nothing modifies the object
meanwhile. Keep the reference for as long as you need it, and get it again
rather than holding two:

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"#include <cstdint>
class Registry {
public:
    static Registry& instance() {
        static Registry r;
        return r;
    }
    void bump() { ++count_; }
    uint32_t count() const { return count_; }
private:
    Registry() = default;
    uint32_t count_ = 0;
};
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("Registry")
}

fn main() {
    // SAFETY: the registry lives until the program exits, and this is the
    // only reference to it.
    let mut registry = unsafe { ffi::Registry::instance() };
    registry.as_mut().bump();
    registry.as_mut().bump();
    assert_eq!(registry.count(), 2);
}
}
)
```

A `const` member function which returns a mutable reference gets the same
treatment: a `&mut` cannot borrow from the `&self` it is called on.

Such a function in an overload set is named by its place in the set on the
class which declares it, as any overload is. On a class which inherits the set
it is numbered after the other overloads, so it can have a different name
there:

```cpp
struct Base {
    uint32_t& f() const;          // Base::f, Derived::f1
    uint32_t f(uint32_t n) const; // Base::f1, Derived::f
};
struct Derived : Base {};
```

Under `safety!(unsafe_references_wrapped)` the reference comes back as a
`CppMutLtRef` or `CppLtRef`, as any other returned reference does there, and
the policy decides whether the call is `unsafe`.

A function whose reference does borrow from a parameter, but which has none
`autocxx` can tell from the declaration, is the case for the directive below.

## Saying which parameter a returned reference borrows from

"Ambiguous lifetime" above means: more than one input reference. A returned
reference borrows from one of the inputs, and where there are several, nothing
in the C++ declaration says which - so `autocxx` declines the function rather
than guess.

The receiver counts as an input reference, which is why the chainable setter
gets no binding at all:

```cpp
class Settings {
public:
    Settings& set(const Key& key, const Value& value);  // returns *this
};
```

Three input references - `this`, `key` and `value` - so `set` is declined, and
so is every other setter on the class. The builder idiom runs into this in
general.

You know which one it is. Say so:

```rust,ignore
returns_borrow_from!("Settings::set", "self")
```

and the setter binds, with the lifetime it should have:

```rust,ignore
pub fn set<'a>(self: Pin<&'a mut Settings>, key: &Key, value: &Value)
    -> Pin<&'a mut Settings>;
```

Only the receiver's lifetime comes back out. The key and the value are lent for
the call alone, so a chain can be written over temporaries, and the reference
the chain ends with cannot outlive the `Settings` it came from - which is what
the C++ means.

The parameter is named as `"self"` (or `"this"`) for the receiver, by the name
C++ gives it, or by position - `"#0"` for the first declared parameter, not
counting the receiver. Positions are there for the parameter C++ declared
without a name: such a parameter does reach Rust, as `arg1` or `arg2`, but that
number counts the unnamed parameters rather than the declared ones, so it is
not the position and must not be written as though it were.

### It is a promise, not a deduction

`autocxx` cannot read the C++ body. This directive is your word about what the
function does, and it carries the same weight as
[`safety!(unsafe_ffi)`](safety.md): if the reference actually points into the
*other* parameter, then safe Rust - with no `unsafe` block anywhere near the
call - is holding a reference which may already dangle, and the compiler has
been told that is fine. Where the reference is mutable - `T& f(T& a, T& b)`
promised out of `a` and really returning `b` - safe Rust can also end up
holding two live mutable references to one object.

So write it for a function you have read, or whose documentation says where the
returned reference points. What `autocxx` does check is whether the promise is
expressible at all, and it refuses rather than emit a signature which lies:

* the named parameter has to be a reference itself - one passed by value, as a
  pointer, or as an rvalue reference has no lifetime to give away;
* it has to reach C++ as the caller's own borrow. A parameter `autocxx`
  rebuilds for the call - a `const std::string_view&`, which arrives as
  anything viewable as bytes and lends C++ a temporary view over them - has
  no lifetime that outlives the call for the returned reference to take;
* a returned mutable reference may not be promised out of a `const` parameter,
  which would be a `&mut` derived from a `&`.

The directive claims the whole overload set of the name, as `block_functions!`
does, and it is monotone: an overload with no parameter answering to the name
is analysed exactly as if the directive were not written, so one that bound on
its own still binds, and one still declined gets a stub saying the directive
didn't cover it. `"self"` resolves on nothing a static member overload has, so
such an overload is likewise left alone - but naming `"self"` for a free
function is refused outright, since no overload of one could ever have a
receiver. An overload returning something other than a reference has no
lifetime for the directive to be about, and is bound as it would have been
without one.

A directive which reaches no reference-returning function at all is a build
error - whether the name matched nothing, or nothing it matched returns a
reference.

Under `safety!(unsafe_references_wrapped)` the directive does nothing. That mode
hands a returned reference back as a `CppLtRef` with a lifetime of its own and
passes reference parameters as the lifetime-free `CppRef`, so there is no
parameter lifetime for a promise to name, and the functions that mode declines
stay declined.

The directive is not yet supported on a virtual method of a class named in
`subclass!`: such a method gets neither a binding nor an override, with a stub
saying so, and a pure virtual one, which a Rust subclass has to override, is a
build error. Without the directive such a method cannot be overridden either:
see [Subclasses](rust_calls.md#subclasses).

## [`cxx::UniquePtr`](https://docs.rs/cxx/latest/cxx/struct.UniquePtr.html)s tips

We use [`cxx::UniquePtr`](https://docs.rs/cxx/latest/cxx/struct.UniquePtr.html) in completely the normal way, but there are a few
quirks which you're more likely to run into with `autocxx`.

* You'll need to use [`.pin_mut()`](https://docs.rs/cxx/latest/cxx/struct.UniquePtr.html#method.pin_mut) a lot -
  see [the example at the bottom of C++ functions](cpp_functions.md).
* If you need to pass a raw pointer to a function, lots of unsafety is required - something like this:
  ```rust,ignore
     let mut a = ffi::A::make_unique();
     unsafe { ffi::TakePointerToA(std::pin::Pin::<&mut ffi::A>::into_inner_unchecked(a.pin_mut())) };
  ```
  This may be simplified in future.
