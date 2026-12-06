# Callbacks into Rust

`autocxx` is primarily to allow calls from Rust to C++, but like `cxx` it also allows you to expose Rust APIs to C++.

You can:
* Declare that Rust types should be available to C++ using [`extern_rust_type`](https://docs.rs/autocxx/latest/autocxx/extern_rust/attr.extern_rust_type.html)
* Make Rust functions available to C++ using [`extern_rust_function`](https://docs.rs/autocxx/latest/autocxx/extern_rust/attr.extern_rust_function.html).
* Allow Rust subclasses of C++ classes.
* Pass a Rust closure where a C++ function takes a `std::function`.

This latter option is most commonly used for implementing "listeners" or ["observers"](https://en.wikipedia.org/wiki/Observer_pattern), so is often in practice how C++ will call into Rust. More details below.

## Subclasses

There is limited and experimental support for creating Rust subclasses of
C++ classes. (Yes, even more experimental than all the rest of this!)
See [`subclass::CppSubclass`](https://docs.rs/autocxx/latest/autocxx/subclass/trait.CppSubclass.html) for information about how you do this.
This is useful primarily if you want to listen out for messages broadcast
using the C++ observer/listener pattern.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"
GoatObserver* obs = NULL;
int goat_feed = 0;

void register_observer(const GoatObserver& observer) {
    obs = const_cast<GoatObserver*>(&observer);
}
void deregister_observer() {
    obs = NULL;
};
void feed_goat() {
    goat_feed++;
    if (goat_feed > 2 && obs) {
        obs->goat_full();
    }
}
",
"class GoatObserver {
public:
    virtual void goat_full() const = 0;
    virtual ~GoatObserver() {}
};

void register_observer(const GoatObserver& observer);
void deregister_observer();
void feed_goat();
",
{
use autocxx::prelude::*;
use autocxx::subclass::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("register_observer")
    generate!("deregister_observer")
    generate!("feed_goat")
    subclass!("GoatObserver", MyGoatObserver)
}

use ffi::*;

#[subclass]
#[derive(Default)]
pub struct MyGoatObserver;

impl GoatObserver_methods for MyGoatObserver {
    fn goat_full(&self) {
        println!("BURP!");
    }
}

impl Drop for MyGoatObserver {
    fn drop(&mut self) {
        deregister_observer();
    }
}

fn main() {
    let goat_obs = MyGoatObserver::default_rust_owned();
    // Register a reference to the superclass &ffi::GoatObserver
    register_observer(goat_obs.as_ref().borrow().as_ref());
    feed_goat();
    feed_goat();
    feed_goat(); // prints BURP!
}
}
)
```

A virtual method which returns a reference can't be overridden from Rust. Your Rust object is borrowed for each call and no longer, so a reference into it couldn't outlive the override which returned it; and where the method takes other references too, nothing says which of them the result borrows from. Where the superclass implements the method, your subclass inherits that implementation, and Rust can still call it through `as_ref()` if the method has a binding of its own, which one taking several references does not. Where it's pure virtual there is no subclass to be had, and the `subclass!` directive is refused with an error naming the method. A [`returns_borrow_from!`](references_etc.md#saying-which-parameter-a-returned-reference-borrows-from) directive doesn't make such a method overridable yet: the method your subclass would implement has nowhere to carry what the directive says. Naming one in that directive also takes away the binding Rust would have called it through, and for a pure virtual method is a build error of its own. Under `safety!(unsafe_references_wrapped)` an override returns a `CppRef`, which borrows from nothing, so a pure virtual method of either kind can be overridden, and so can any method whose only reference is `this`.

Your subclass overrides the virtual methods its superclass declares itself.
A pure virtual method the superclass inherits from a base of its own and
leaves unimplemented can't be overridden, so the `subclass!` directive is
refused naming it, and giving the reason the base's method has where it has
one, such as taking a `std::function`. One an intermediate base implements is
no obstacle.

## Subclass ownership

See [`subclass::CppSubclass`](https://docs.rs/autocxx/latest/autocxx/subclass/trait.CppSubclass.html)
for full details, but you must decide who owns your subclass:

* C++ owns it
* Rust owns it
* It's self-owned, and only ever frees itself (using [`delete_self`](https://docs.rs/autocxx/latest/autocxx/subclass/trait.CppSubclassSelfOwned.html#method.delete_self)).

Please be careful: the observer pattern is a minefield for use-after-free bugs.
It's recommended that you wrap any such subclass in some sort of Rust newtype
wrapper which [enforces any ownership invariants](rustic.md) so that users
of your types literally can't make any mistakes.

## Subclasses without a `safety!` policy

Where the C++ superclass has a single trivial constructor, autocxx normally
implements
[`CppPeerConstructor`](https://docs.rs/autocxx/latest/autocxx/subclass/trait.CppPeerConstructor.html)
for your subclass. It stops doing so if you leave out the
[`safety!` directive](safety.md), because then every generated function is
`unsafe` - the peer's constructor included - and `make_peer` is a safe method,
so the generated body wouldn't compile.

Subclasses still work; you write that one impl yourself, putting the `unsafe`
block around the call:

```rust,ignore
use autocxx::prelude::*;
use autocxx::subclass::{CppPeerConstructor, CppSubclass, CppSubclassRustPeerHolder};
use cxx::UniquePtr;

impl CppPeerConstructor<ffi::MyObserverCpp> for MyObserver {
    fn make_peer(
        &mut self,
        peer_holder: CppSubclassRustPeerHolder<Self>,
    ) -> UniquePtr<ffi::MyObserverCpp> {
        unsafe { ffi::MyObserverCpp::new(peer_holder) }
    }
}
```

This is the same impl you would write under a `safety!` policy for a
superclass with several constructors, or one which takes arguments - see the
trait's documentation. Nothing else about the subclass changes: the ownership
constructors, the `_methods` trait and the casts all behave as they do above.

The peer's `new` hands back the `UniquePtr` itself, so the body is just the
call - no `.within_unique_ptr()` and nothing to emplace. Most constructors
autocxx generates hand back a `moveit::new::New` instead, letting the caller
put the object where it likes, including in Rust storage. That cannot be
offered here: autocxx writes the peer class itself, after `bindgen` has run, so
nothing ever measures it, and its Rust side is `cxx`'s zero-sized opaque type.
Only C++ can allocate a peer.

## Calling superclass methods

Each subclass also implements a trait called `<superclass name>_supers` which
includes all superclass methods. You can call methods on that, and if you
don't implement a particular method, that will be used as the default.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"
#include <iostream>
class Dinosaur {
public:
    Dinosaur() {}
    virtual void eat() const {
        std::cout << \"Roarrr!! I ate you!\n\";
    }
    virtual ~Dinosaur() {}
};

",
{
use autocxx::prelude::*;
use autocxx::subclass::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    subclass!("Dinosaur", TRex)
    subclass!("Dinosaur", Diplodocus)
}

use ffi::*;

#[subclass]
#[derive(Default)]
pub struct TRex;

#[subclass]
#[derive(Default)]
pub struct Diplodocus;

impl Dinosaur_methods for TRex {
    // TRex does NOT implement the 'eat' method
    // so C++ behavior will be used
}

impl Dinosaur_methods for Diplodocus {
    fn eat(&self) {
        println!("Ahh, some nice juicy leaves.");
        // Could call self.eat_super() if we
        // developed unexpected carnivorous cravings.
    }
}

fn main() {
    let trex = TRex::default_rust_owned();
    trex.borrow().as_ref().eat(); // eats human
    let diplo = Diplodocus::default_rust_owned();
    diplo.borrow().as_ref().eat(); // eats shoots and leaves
}
}
)
```

## Subclass casting

Subclasses implement `AsRef` to enable casting to superclasses.

The superclass implements its own `_methods` trait too, so a function written
as `fn feed(d: &impl Dinosaur_methods)` takes a `TRex`, a `Diplodocus`, or a
C++ `Dinosaur` alike. (The generator can't do this where one of the superclass's
virtual methods has no binding of its own - a private or protected one, for
instance - because there would be nothing for the implementation to call.)

Older releases did not write that impl. If you filled the gap with an
`impl Dinosaur_methods for Dinosaur` of your own, delete it when you upgrade:
Rust rejects the two together with `E0119`, conflicting implementations.

## Closures as `std::function`

A C++ function, method or constructor which takes a `std::function` by value
or by `const` reference can be passed a Rust closure. Given

```cpp
#include <cstdint>
#include <functional>
#include <string>
namespace ui {
void on_change(std::function<void(int32_t)> callback);
int32_t apply(const std::function<int32_t(int32_t, int32_t)>& op, int32_t a, int32_t b);
class Button {
public:
    void set_handler(std::function<void(const std::string&)> handler);
};
}
```

Rust calls them as

```rust,ignore
ffi::ui::on_change(move |v| println!("changed to {v}"));
let sum = ffi::ui::apply(|a, b| a + b, 2, 3);
button.pin_mut().set_handler(|name| println!("{}", name.to_string_lossy()));
```

A `std::function` named through a typedef takes a closure as well when it is
taken by value. A `const` reference to such a typedef keeps what it had
before: a binding as a reference to an opaque type on libc++ and libstdc++
and a refusal on MSVC's library.

The parameter is `impl Fn(Args) -> R + Send + Sync + 'static`, so a closure's
parameters need no annotations and a named `fn` works too. Each argument has
the type a call into C++ would give that C++ type: `bool`, the fixed-width
integers, floating point, the C integer types as `autocxx::c_int` and its kin,
a `const` reference to one of those scalars or to a class these bindings
include as `&T`, a `const std::string&` as `&CxxString` and a raw pointer as a
raw pointer. An enum arrives as its newtype, by value or as `&E` for a `const`
reference, whatever value C++ passes. The closure returns nothing, one of the
scalars or an enum.

C++ owns the closure once it has it. It may copy the `std::function`, call
the copies from several threads at once and destroy the last copy on any
thread at any time. That is why the closure must be `Sync`, as concurrent
calls share it; `Send`, as it may be dropped on another thread; `'static`, as
nothing bounds how long C++ keeps it; and `Fn`, as calls may overlap or
recurse. Every copy C++ makes shares the one closure, which is dropped once,
when C++ destroys the last copy. A closure which makes C++ release that last
copy while it runs - by clearing a stored callback from inside it - keeps its
captures until it returns.

A reference handed to the closure is valid for that call only. The closure's
signature is generic over the reference's lifetime, so the compiler rejects a
closure which tries to keep it.

A panic in the closure, or in a destructor of something it captured, cannot
unwind into C++: the process aborts.

Release the callbacks C++ has stored before the process ends or the Rust code
is unloaded. Calling or destroying a stored closure after that is invalid. A
closure runs on whichever thread C++ calls it on and its thread-local storage
is that thread's, which may already be gone while the thread or the process
is shutting down.

Not supported yet, and refused with a note saying which part is the problem:

* an enum which [keeps the checks](cpp_types.md#enums-which-keep-the-checks) -
  a native Rust enum, one over `bool` or `wchar_t`, or one imported from
  another block - by value or by reference: C++ may hold a value in one which
  is none of its enumerators, which its Rust type cannot represent;
* `char16_t`, `char32_t` and `wchar_t`, by value or by reference;
* signatures taking a class by value, a non-`const` reference, an rvalue
  reference, another `std::function` or a class template specialization such
  as a `std::set` (even one named with `concrete!`); returning a class, a reference or
  anything but a scalar; C-variadic, `noexcept` and qualified function types;
* a `std::function` taken by non-`const` reference, by rvalue reference or
  through a pointer, returned by non-`const` reference or read as a field;
* other templates over a function type, such as `std::packaged_task` or a
  `Callback<void(int)>` of your own;
* a member of an overload set reached through a derived class, which is
  reached through the base instead;
* a Rust subclass's override of a virtual method taking or returning a
  `std::function`: the method stays
  callable from Rust, a subclass leaves it to the superclass's own
  implementation and a `subclass!` of a class declaring one pure virtual is
  refused;
* the `unsafe_references_wrapped` safety policy, under which a reference
  handed to a closure would arrive as a `CppRef` the closure could keep.

### Calling a `std::function` from Rust

A `std::function` which C++ returns by value or by `const` reference reaches
Rust as an opaque type with a `call` method, where its signature is one a
closure could have. Given

```cpp
#include <cstdint>
#include <functional>
#include <string>
namespace ui {
std::function<int32_t(int32_t, int32_t)> adder();
class Panel {
public:
    const std::function<void(const std::string&)>& handler() const;
};
}
```

Rust calls them as

```rust,ignore
let add = ffi::ui::adder();
assert_eq!(add.call(2, 3)?, 5);
let handler = panel.handler();
if !handler.is_empty() {
    handler.call(&name)?;
}
```

One returned by value arrives in a `UniquePtr`. One returned by `const`
reference arrives as a reference under the rules for any reference C++
returns: a method's is borrowed from the object, so it cannot outlive it. A
function with no reference parameter to borrow from is not generated.

The type is one per signature in each `include_cpp!`. Its name is the first
of these:

* the name a `concrete!` directive naming a `std::function` of the same
  function type gives it, which gets the methods below whether or not anything else
  in the block uses the signature:

  ```rust,ignore
  concrete!("std::function<int32_t(int32_t, int32_t)>", Adder)
  ```

* the name of the first typedef of a `std::function` of the same function
  type the headers declare at namespace scope, such as `using Callback =
  std::function<void(int32_t)>;`. A function returning or taking a
  `Callback` then hands over or takes the same type as one spelling
  `std::function<void(int32_t)>` out. Another typedef of that signature stays
  an opaque type which is only referred to, as before;
* its C++ spelling, as other template instantiations autocxx makes are named:
  `std_function_int32_t_int32_t_int32_t_AutocxxConcrete` here.

A signature is identified by the C++ type it names, so
`std::function<int(int)>` and `std::function<int32_t(int32_t)>` are one type
where `int32_t` is `int`. Its `call` takes and returns the types of the
spelling which named it: a typedef's or a `concrete!` directive's, or else
the first the headers use, here `autocxx::c_int` or `i32`. A closure passed
in place of either keeps the types of the parameter it is passed to.

It has three methods:

* `call(&self, args...) -> Result<R, autocxx::Exception>` calls it. The
  arguments are those a call into a C++ function with these parameter types
  takes, so a raw pointer among them makes `call` an `unsafe fn`. An empty
  `std::function` throws `std::bad_function_call`, which arrives as an `Err`,
  as does anything else its target throws, the way it does for a function
  `throws!` names.
* `is_empty(&self) -> bool` says whether it holds no target.
* `copy(&self) -> Result<UniquePtr<Self>, autocxx::Exception>` copies it with
  its copy constructor, which copies the target and may throw.

The type is neither `Send` nor `Sync`, as no opaque type autocxx generates
is.
`call` takes `&self` because C++ declares `operator()` `const`; the target may
still change state of its own when called.

Calling one which holds a Rust closure handed to C++ earlier runs that
closure, which may call into C++ in turn. A panic in it aborts the process
here too.

### Passing one on

Each function and method which takes a closure in place of a `std::function`
also gets a second entry point taking the function value instead, so a
`std::function` received from C++ can be handed back:

```rust,ignore
let add = ffi::ui::adder();
let sum = ffi::ui::apply_fn(&add, 2, 3);
```

It is called after the first with `_fn` added, numbered as an overload would
be where C++ declares that name too. Every parameter which takes a
closure in the first takes a reference to the function value of its signature
in the second. Where the function takes its `std::function` by value, C++
copies the function value, which copies its target and may throw, so that
entry point returns a `Result` with the error as `call` has it. One taking it
by `const` reference copies nothing and returns what the function returns.
The first keeps its `impl Fn` parameter, so a closure passed to it still
needs no annotations. A constructor gets no second entry point.

A `const` reference to a typedef of a `std::function` which names the function
value type of its signature, as above, is a reference to that type, so a
function value is passed there as it is.

