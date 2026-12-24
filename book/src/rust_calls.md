<!-- description: Let C++ call your Rust code with autocxx: Rust subclasses of C++ classes, closures passed as std::function, function pointers and context-pointer callbacks. -->

# Callbacks into Rust

`autocxx` is primarily to allow calls from Rust to C++, but like `cxx` it also allows you to expose Rust APIs to C++.

You can:
* Declare that Rust types should be available to C++ using [`extern_rust_type`](https://docs.rs/autocxx/latest/autocxx/extern_rust/attr.extern_rust_type.html)
* Make Rust functions available to C++ using [`extern_rust_function`](https://docs.rs/autocxx/latest/autocxx/extern_rust/attr.extern_rust_function.html).
* Allow Rust subclasses of C++ classes.
* Pass a Rust closure where a C++ function takes a `std::function`, or a Rust
  function or a closure which captures nothing where it takes a function
  pointer. See [callbacks](#callbacks).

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

A virtual method taking a `std::unique_ptr<T>&&` or a `std::shared_ptr<T>&&`
is overridden with a method taking `&mut UniquePtr<T>` or `&mut SharedPtr<T>`
(`&UniquePtr<T>` or `&SharedPtr<T>` for a `const` rvalue reference): a
reference to the caller's pointer, which stays the caller's unless something
moves from it. Take it with `std::mem::replace(p, UniquePtr::null())` to own
it, or hand the reference to the `_super` helper, which passes it to the
superclass's implementation by rvalue reference, so that implementation
decides as it would for any C++ caller. A superclass with such a method does
not implement its own `_methods` trait, since its binding of the method
takes the pointer itself. As with any reference a C++ caller hands an
override, the pointers a caller passes for two such parameters must be
distinct objects. Under `safety!(unsafe_references_wrapped)`, which never makes
a C++ reference into a Rust one, such a method is not overridden: it is left
to the superclass, and a pure virtual one refuses the subclass.

Your subclass overrides the virtual methods its superclass declares itself.
It must also override each pure virtual method the superclass inherits and no
class on the way implements, from a direct base or one further up: the
`_methods` trait has an item for each, required, with no `_super` helper since
there is no implementation to call. A virtual method the superclass inherits
with an implementation stays C++'s and is no item of the trait, unless an
`override_inherited!` directive names it (see below). A pure virtual
which can't be overridden refuses the `subclass!` directive, naming it and the
reason: one taking a `std::function`, for instance, or one which C++ finds in
two bases of the superclass, or in a base the superclass doesn't reach through
exactly one public path, or one whose Rust name is already that of another
virtual method in the trait or of another member of the superclass. So does one
where the lookup or the paths to its class pass through a class `autocxx`
cannot see past: a base it has no class for, such as one a `block!` directive
names, or a class with a base `bindgen` does not name, such as a class template
instantiation. A base declared there could hide the method or hold its class a
second time.

A virtual method declared `final` is left to C++, since C++ lets no subclass
override it. A superclass declared `final`, or whose destructor is, refuses the
`subclass!` directive. So does one whose destructor no generated code can call:
deleted, by its declaration or because a base's or member's destructor is,
private, or declared inline or with hidden visibility and not defined in the
headers. The C++ part of a Rust subclass is destroyed through its superclass's
destructor.

A subclass `MyObserver` of `Observer` brings the names `MyObserverCpp`,
`MyObserverHolder` and `MyObserver_remove_ownership` into the root namespace,
and `Observer_methods` and `Observer_supers` into the superclass's. Your code
and the `#[subclass]` attribute spell them, so where the header already
declares something under one of them the `subclass!` directive is refused,
naming the clash. Name the subclass otherwise.

### Overriding inherited virtual methods

To override a virtual method the superclass inherits with an implementation,
name the superclass and the method in an `override_inherited!` directive:

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"#include <cstdint>
class Listener {
public:
    virtual ~Listener() {}
    virtual uint32_t on_event(uint32_t id) { return id; }
};
class ButtonListener : public Listener {
public:
    ButtonListener() {}
    uint32_t fire(uint32_t id) { return on_event(id); }
};
",
{
use autocxx::prelude::*;
use autocxx::subclass::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    subclass!("ButtonListener", MyListener)
    override_inherited!("ButtonListener", "on_event")
}

use ffi::*;

#[subclass]
#[derive(Default)]
pub struct MyListener;

impl ButtonListener_methods for MyListener {
    fn on_event(&mut self, id: u32) -> u32 {
        100 + self.on_event_super(id)
    }
}

fn main() {
    let listener = MyListener::default_cpp_owned();
    let mut listener = MyListener::as_ButtonListener_unique_ptr(listener);
    assert_eq!(listener.pin_mut().fire(1), 101);
}
}
)
```

The first argument is the class as its `subclass!` directive names it,
namespaces included. The second is the method as C++ declares it, without its
class. Nothing else is needed: the base which declares the method needs no
`generate!` of its own.

The trait then has an item for every overload of that name which C++ name
lookup in the superclass finds, as it has for a virtual method the superclass
declares. A using-declaration on the way, such as `using Base::on_event;` in a
class between the two, is followed to the base it names, and on through any
using-declaration of the name that base writes in turn. Each item has a
default which calls the inherited implementation through its `_super` helper.
A private method has no `_super` helper, so every Rust
subclass has to implement it. A protected one has a `_super` helper too, but
the superclass then no longer implements its own `_methods` trait, as for a
protected virtual method it declares itself. An overload which can't be
overridden for a reason of its own signature, such as returning a reference,
is left to C++, as it would be if the superclass declared it.

Without the directive, implementing such a method in the trait fails with
`E0407`, "method is not a member of trait". The trait's documentation lists
the inherited virtual methods it leaves out, each with the directive to write.

Overriding an inherited method has a cost, which is why it takes a directive.
Every C++ call of it now goes through Rust, even where your subclass keeps the
default, and holds a borrow of your Rust object for the call. So:

* an exception the inherited implementation throws can't pass through Rust:
  reached through the default, it terminates the process;
* an inherited implementation which calls another method your subclass
  overrides, on the same object, re-enters it. That panics where either method
  takes `&mut self`.

These are the same rules as for the virtual methods the superclass declares.

The directive is a build error, saying why, where:

* no `subclass!` directive names the class;
* the class declares the method itself, whose override needs no directive;
* C++ name lookup in the class finds no such member, finds one which isn't
  virtual, or finds it in two bases;
* every overload of it is pure virtual, which needs no directive either;
* the method is `final`, or lookup finds it through a using-declaration in a
  private section, which the subclass can't call it through;
* the class reaches the base declaring the method through more than one path,
  as in a diamond, or through one which isn't public;
* the lookup or the paths to the base declaring the method pass through a
  class `autocxx` cannot see past: a base it has no class for, such as one a
  `block!` directive names, or a class with a base `bindgen` does not name,
  such as a class template instantiation;
* a Rust name the method would take is already taken in the trait, or by
  another member of the class;
* no overload of it can be overridden at all.

Where the `_super` helper's call of the inherited method by name would be
ambiguous, say beside an overload whose parameters all have defaults, the
`subclass!` directive is refused saying so, as it is for a method the
superclass declares.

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
autocxx generates hand back an `autocxx::moveit::new::New` instead, letting the
caller put the object where it likes, including in Rust storage. That cannot be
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

## Subclasses shared between threads

A plain subclass lives in an `Rc<RefCell<..>>` and must only be called from
one thread. Add `sync` to both the `subclass!` directive and the `#[subclass]`
attribute for a subclass which C++ may call from any thread:

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"
#include <cstdint>
#include <thread>
#include <vector>

class Sensor {
public:
    virtual ~Sensor() {}
    virtual void reading(uint32_t value) = 0;
    virtual uint32_t scale() const { return 1u; }
};

// Four threads deliver a hundred readings each.
inline void sample_on_threads(const Sensor& sensor) {
    Sensor& target = const_cast<Sensor&>(sensor);
    std::vector<std::thread> workers;
    for (uint32_t t = 0u; t < 4u; ++t) {
        workers.emplace_back([&target]() {
            for (uint32_t i = 0u; i < 100u; ++i) {
                target.reading(target.scale());
            }
        });
    }
    for (std::thread& worker : workers) {
        worker.join();
    }
}
",
{
use autocxx::prelude::*;
use autocxx::subclass::*;
use std::sync::atomic::{AtomicU32, Ordering};

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("sample_on_threads")
    subclass!("Sensor", Tally, sync)
}

use ffi::*;

#[subclass(sync)]
#[derive(Default)]
pub struct Tally {
    total: AtomicU32,
}

impl Sensor_sync_methods for Tally {
    // Not `const` in C++, but `&self` all the same.
    fn reading(&self, value: u32) {
        self.total.fetch_add(value, Ordering::Relaxed);
    }
    fn scale(&self) -> u32 {
        Sensor_sync_supers::scale_super(self) * 2
    }
}

fn main() {
    let tally = Tally::default_rust_owned(); // an Arc<Tally>
    sample_on_threads((*tally).as_ref());
    assert_eq!(tally.total.load(Ordering::Relaxed), 800);
}
}
)
```

What changes:

* The subclass lives in an `Arc`. `new_rust_owned` and `default_rust_owned`
  hand back an `Arc<Self>`, and `new_cpp_owned`, `new_self_owned` and the
  `try_new_*` forms work as they do for any subclass. The traits are
  [`CppSubclassSync`](https://docs.rs/autocxx/latest/autocxx/subclass/trait.CppSubclassSync.html)
  and its companions, all in `autocxx::subclass::prelude`.
* The subclass has to be `Send + Sync + 'static`. A field such as an `Rc` or a
  `Cell` is refused where the struct is declared, naming the field's type.
* Every virtual method takes `&self`, whether or not C++ declares it `const`,
  so keep mutable state in atomics or a `Mutex` of your own. You implement
  `<superclass>_sync_methods` and call the superclass through
  `<superclass>_sync_supers`, which is also how to reach a superclass method
  which is not `const`.
* C++ may call several methods at once on several threads and may call back
  into the object from inside one of its own methods.
* A call in progress keeps the object alive. If its last owner lets go of it
  meanwhile, it is destroyed when the call returns, on that call's thread.

A plain subclass and a `sync` one may derive from the same superclass: each
has its own pair of traits. The superclass implements its own
`<superclass>_sync_methods` too, so a function generic over that trait takes a
`&Sensor` as readily as a `&Tally`, under the same condition as the plain
trait: every virtual method needs a binding of the superclass's own. If the directive and the attribute disagree
about `sync`, the build stops and says so.

Handing the object to C++:

* A function taking `const Sensor&` takes `(*tally).as_ref()`, as in the
  example above. One taking `const Sensor*` takes that reference as a pointer.
* A function taking a `Sensor&` which is not `const` can't take an object in an
  `Arc`. Rust hands out `Pin<&mut>` only to something no one else can reach,
  and other threads may hold this one. Make that object C++-owned instead:
  `Tally::as_Sensor_unique_ptr(Tally::new_cpp_owned(..))` gives a
  `UniquePtr<Sensor>`, and its `pin_mut()` is what such a function takes. That
  conversion exists when the superclass's destructor is public and virtual. C++
  code may call any method of the object, `const` or not, whichever way it got
  it.

Writing `sync` is your statement that the C++ superclass is safe to call from
several threads. autocxx checks nothing about the C++ class and takes the
statement the same way under every `safety!` policy, and with none.

Some things stay your responsibility:

* Don't hand the object to C++ before its constructor has returned. A call
  into it before then aborts the process.
* C++ must stop calling the object before it destroys it.
* The object, and the C++ half with it, is destroyed on whichever thread drops
  its last reference, so its `Drop` and the superclass destructor may run on
  any thread.
* The C++ superclass itself has to be safe to call from several threads in
  the ways your program does: `sync` says that it is.
* A panic in a virtual method still aborts the process, and `throws!` still
  can't name a virtual method a subclass overrides.

## Callbacks

A C++ function which takes a callback takes it as a `std::function` or as a
plain function pointer. Either is passed a Rust closure, through the same
signature rules:

| | `std::function<R(A...)>` | function pointer `R (*)(A...)` |
|---|---|---|
| Passed | a closure, `impl Fn(A...) -> R + Send + Sync + 'static` | the same, but it must capture nothing: a function or a non-capturing closure |
| Second entry point, `name_fn` | a function value C++ made, by reference | an `Option<unsafe extern "C" fn(A...) -> R>`, `None` for null; always `unsafe` |
| Arguments and return | as [below](#closures-as-stdfunction) | the same, but no plain `char` by value; a non-`const` reference argument only through `name_fn` |
| Returned by C++ | a function value with a `call` method returning a `Result` | an `Option<unsafe extern "C" fn(A...) -> R>`, called with `unsafe`, or made a function value with `from_function_pointer` |
| `noexcept` | refused | part of the type, and kept |
| A closure returning a raw pointer | makes the call `unsafe` | makes the call `unsafe` |
| A panic in the closure | aborts the process | aborts the process |
| Overriding a virtual method taking one | no override; a pure virtual one refuses the subclass | the same |

A function value cannot be passed where a function pointer is wanted: a
`std::function` may hold state, and a function pointer has nowhere to keep it.

### Closures as `std::function`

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
taken by value, whether the `typedef` or `using` alias is declared at
namespace scope or as a public member of a class:

```cpp
class Listener {
public:
    using Callback = std::function<void(int32_t)>;
    void on(Callback callback);
};
void forward(Listener::Callback callback);
```

```rust,ignore
listener.pin_mut().on(|v| println!("got {v}"));
ffi::forward(|v| println!("got {v}"));
```

A `const` reference to such a typedef takes a reference to the function value
type of its signature, as a `const` reference to a namespace-scope typedef
does.

The parameter is `impl Fn(Args) -> R + Send + Sync + 'static`, so a closure's
parameters need no annotations and a named `fn` works too. Each argument has
the type a call into C++ would give that C++ type: `bool`, the fixed-width
integers, floating point, the C integer types as `autocxx::c_int` and its kin,
a `const` reference to one of those scalars or to a class these bindings
include as `&T`, a `const std::string&` as `&CxxString` and a raw pointer as a
raw pointer. An enum arrives as its newtype, by value or as `&E` for a `const`
reference, whatever value C++ passes. The closure returns nothing, one of the
scalars, an enum or a raw pointer; returning a raw pointer makes the call
`unsafe`, as passing C++ one does. A `typedef` or `using` alias in the
signature, through any chain of them, is the type it names. A top-level
`const` on the `std::function` parameter itself, taken by value, changes
nothing. A signature with a `__restrict` below the top level of a parameter
or of the return type, such as `void(int32_t *__restrict *)`, is refused
with a note naming that part. The C++ autocxx writes from the Rust signature
has no `__restrict`. g++ never converts away such a `__restrict` and adds
one only on the level just beneath the top, while arguments and results
cross between the two types in both directions. Apple
clang drops such a `__restrict` where it reads the headers, so there the
signature binds as the one without it. A `__restrict` at the top level of a
parameter is no part of the function type and binds.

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

Refused, with a note saying which part is the problem:

* an enum which [keeps the checks](cpp_types.md#enums-which-keep-the-checks) -
  a native Rust enum, one over `bool` or `wchar_t`, or one imported from
  another block - by value or by reference: C++ may hold a value in one which
  is none of its enumerators, which its Rust type cannot represent;
* `char16_t`, `char32_t` and `wchar_t`, by value or by reference;
* signatures taking a class by value, a non-`const` reference, an rvalue
  reference, another `std::function` or a class template specialization such
  as a `std::set` (even one named with `concrete!`); returning a class, a
  reference or anything but a scalar, an enum or a raw pointer; C-variadic,
  `noexcept` and qualified function types;
* a parameter or return pointing or referring to something `volatile`: the
  closure would be handed a plain pointer where a function's own parameter
  pointing to a built-in scalar gets an
  [`autocxx::VolatilePtr`](other_features.md#volatile);
* a `std::function` taken by non-`const` reference, by rvalue reference or
  through a pointer, returned by non-`const` reference or read as a field;
* a `std::function` named through a typedef which C++ declares private or
  protected in a class, or in a class which is itself out of reach: the C++
  autocxx writes could not name it;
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
function with no reference parameter to borrow from is `unsafe`, with a
lifetime you choose: see
[references returned with nothing to borrow from](references_etc.md#references-returned-with-nothing-to-borrow-from).

The type is one per signature in each `include_cpp!`. Its name is the first
of these:

* the name a `concrete!` directive naming a `std::function` of the same
  function type gives it, which gets the methods below whether or not anything else
  in the block uses the signature:

  ```rust,ignore
  concrete!("std::function<int32_t(int32_t, int32_t)>", Adder)
  ```

* the name of the first typedef of a `std::function` of the same function
  type the headers declare, such as `using Callback =
  std::function<void(int32_t)>;`. A function returning or taking a
  `Callback` then hands over or takes the same type as one spelling
  `std::function<void(int32_t)>` out. A typedef declared in a class is named
  as any type nested in a class is, `Listener_Callback` for
  `Listener::Callback`. Another typedef of that signature stays an opaque
  type which is only referred to, as before;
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

### Function pointers

A C++ function, method or constructor which takes a pointer to a function by
value can be passed a Rust function or a closure which captures nothing. The
pointer may be written out or named by a `typedef` or `using` alias, through
any number of aliases.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"#include <cstdint>
typedef int32_t (*Transform)(int32_t);
inline int32_t apply(Transform t, int32_t v) { return t ? t(v) : -1; }
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("apply")
}

fn double(v: i32) -> i32 {
    v * 2
}

unsafe extern "C" fn triple(v: i32) -> i32 {
    v * 3
}

fn main() {
    assert_eq!(ffi::apply(double, 21), 42);
    assert_eq!(ffi::apply(|v| v + 1, 1), 2);
    // The raw entry point: `None` reaches C++ as a null pointer.
    assert_eq!(unsafe { ffi::apply_fn(Some(triple), 2) }, 6);
    assert_eq!(unsafe { ffi::apply_fn(None, 2) }, -1);
}
}
)
```

The parameter of the first entry point is `impl Fn(A...) -> R + Send + Sync +
'static`, as for a `std::function`, with the same argument and return types,
and the closure's type must also take up no memory. C++ receives the address
of a function autocxx generates for the closure's type, which calls it; a
plain function pointer has nowhere to keep anything the closure captured. A
closure which captures something fails to compile with

```text
a C++ function pointer cannot carry captured state: pass a function, or a closure which captures nothing
```

Keep the state somewhere else - a `static`, or an object C++ passes the
callback a pointer to - or take a `std::function` in C++ instead.

The second entry point, `name_fn`, takes the type C++'s pointer has in Rust:
an `Option<unsafe extern "C" fn(A...) -> R>`, with each scalar as the C type
autocxx's raw bindings use (`std::os::raw::c_int`, `i32`) and each class and
enum by its name in these bindings. A struct field holding a function pointer
has that type too, so a callback C++ put in a struct can be handed back
through it. It is named and numbered as the `_fn` entry point of a function
taking a `std::function` is. A constructor gets only the first entry point.

`name_fn` is an `unsafe fn` under every [`safety!`](safety.md) policy. That
the signature matches says nothing about what the function does with any
argument C++ may pass, on any thread, at any later time: where C++ keeps the
pointer, the caller vouches for every call C++ makes through it. The first
entry point follows the block's policy, as a closure passed as a
`std::function` does: the closure is safe Rust which accepts every argument
of its types, and `Send + Sync + 'static` covers C++ calling it later from
any thread.

Under either kind of callback, a closure which returns a raw pointer makes
the call `unsafe`, the way passing C++ a raw pointer does: C++ goes on to
use the pointer the closure returned.

A panic in the closure cannot unwind into C++: the process aborts.

What a function pointer's signature may have is what a closure passed as a
`std::function` may have, plus `noexcept`, with these refused, each with a
note saying which part is the problem:

* before C++17, a `noexcept(expr)` other than a literal `noexcept(true)` or
  `noexcept(false)`, whose value autocxx cannot read there. From C++17 every
  exception specification is read;
* plain `char` by value: whether it is signed is a compiler option Rust
  cannot see, and the caller widens it to a register by that answer.
  `signed char`, `unsigned char` and pointers to `char` are fine;
* an rvalue reference argument, and a reference returned;
* another function pointer, or a pointer or array of them, anywhere in the
  signature;
* a C-variadic function type, and a calling convention other than the
  target's default one;
* everything refused for a `std::function`: a class by value, `long double`,
  128-bit integers, `char16_t`, `char32_t`, `wchar_t`, an enum which
  [keeps the checks](cpp_types.md#enums-which-keep-the-checks) and a
  `volatile` pointee or referent, but for a pointer to a `volatile` class or
  enum, which binds as a plain pointer.

The parameter or return is refused where it is a reference to a function,
which a `None` could not be passed as, or a pointer to member function,
which needs an object to call and is not a plain function pointer. A pointer
or reference to a function pointer, or an array of them, is not a callback
parameter and stays refused.

A reference argument is a pointer at the machine level, and C++ decides how
long the object lives and what else may touch it. A `const` reference to a
scalar, an enum, `std::string` or a class these bindings include reaches a
closure as `&T`, as it does through a `std::function`, and appears in the
raw form's type as `*const T`. A non-`const` one appears in the raw form as
`*mut T`; a closure cannot take one, so a function whose callback takes one
gets only the `name_fn` entry point, and `name` is left with a note saying
why. Either way the pointer is never null and is valid for the duration of
the call only.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"#include <cstdint>
inline int32_t visit(int32_t (*read)(const int32_t&), void (*bump)(int32_t&)) {
    int32_t v = 1;
    bump(v);
    return read(v);
}
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("visit")
}

unsafe extern "C" fn read(v: *const i32) -> i32 {
    unsafe { *v * 10 }
}

unsafe extern "C" fn bump(v: *mut i32) {
    unsafe { *v += 1 }
}

fn main() {
    // `bump` takes a non-`const` reference, so only `visit_fn` is generated.
    assert_eq!(unsafe { ffi::visit_fn(Some(read), Some(bump)) }, 20);
}
}
)
```

A function pointer C++ returns by value reaches Rust as that same
`Option<unsafe extern "C" fn(A...) -> R>`, `None` for null, under the
function's own name. Given

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"#include <cstdint>
typedef int32_t (*Transform)(int32_t);
inline int32_t cpp_double(int32_t v) { return v * 2; }
inline Transform pick(bool doubling) { return doubling ? &cpp_double : nullptr; }
inline int32_t apply(Transform t, int32_t v) { return t ? t(v) : -1; }
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("pick")
    generate!("apply")
}

fn main() {
    let f = ffi::pick(true);
    assert_eq!(unsafe { f.unwrap()(4) }, 8);
    assert!(ffi::pick(false).is_none());
    // Handed back to C++ as it is.
    assert_eq!(unsafe { ffi::apply_fn(f, 5) }, 10);
}
}
)
```

Calling it is an `unsafe` call of your own: Rust calls the C++ function
directly, so it must be valid to call with those arguments, and a C++
exception thrown through it is undefined behaviour, as it is for any
`extern "C"` function. [`throws!`](exceptions.md) on the function which
returned the pointer covers only obtaining it. Where the call may throw,
call it from C++ instead, or take a `std::function`, whose `call` catches.

To call a C++ function pointer and have what it throws arrive as an `Err`,
make a function value of it. The function value type of each signature a
function pointer parameter, return, variable or field has gets an associated
function

```rust,ignore
unsafe fn from_function_pointer(f: unsafe extern "C" fn(A...) -> R) -> cxx::UniquePtr<Self>
```

which builds the `std::function` C++ makes of a pointer, calling it as one
which may throw whether or not C++ declared it `noexcept`. It is the same type
a `std::function` of that signature is anywhere else in the block, however
each spells its types (a pointer to `int32_t(int32_t)` shares the type of a
`std::function<int(int)>` where `int32_t` is `int`) and a typedef naming that
`std::function` names it too, so its
`call`, `is_empty` and `copy` work as above, and it can be handed to a
function taking a `std::function` through that function's `_fn` entry point.
It is `unsafe` because the caller vouches that `f` may be called with any
arguments of those types, from any thread, for as long as the function value
or a copy of it lives. A signature with a non-`const` reference argument, or
with a `__restrict` below the top level of a parameter or of the return
type, has no function value type, and so no `from_function_pointer`; the
pointer itself still binds. Name the type with
`concrete!` to reach it by a name of your own, from a header which includes
`<functional>`:

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"#include <cstdint>
#include <functional>
#include <stdexcept>
typedef int32_t (*Transform)(int32_t);
inline int32_t cpp_checked(int32_t v) {
    if (v < 0) {
        throw std::runtime_error(\"negative\");
    }
    return v;
}
inline Transform pick() { return &cpp_checked; }
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("pick")
    concrete!("std::function<int32_t(int32_t)>", Checked)
}

fn main() {
    let checked = unsafe { ffi::Checked::from_function_pointer(ffi::pick().unwrap()) };
    assert_eq!(checked.call(2).unwrap(), 2);
    assert!(checked.call(-1).is_err());
}
}
)
```

A function pointer held in a variable or a field is read the way a returned
one is:

* a variable at namespace scope gets a getter under its own name, returning
  the `Option<unsafe extern "C" fn(A...) -> R>`. Where C++ may write the
  variable, the getter is `unsafe`, since nothing orders the read against a
  write on another thread, and an `unsafe fn set_<name>(..)` taking one
  writes it. A `const` variable's getter is safe and it has no setter. A
  static data member of a class gets the same pair as associated functions
  of its class, `Registry::registered()` and `Registry::set_registered(..)`;
* a field of a class reaching Rust as an opaque type is read through its
  accessor, which returns the `Option`;
* a field of a [POD](cpp_types.md) struct is the `Option` itself, as
  bindgen writes it, whatever its signature, except where calling through it
  from Rust would be wrong at the machine level: where the function takes or
  returns by value a class these bindings do not know to be plain data, such
  as `std::string`, which C++ passes by invisible reference, where it is a
  pointer to member function, or where the bindings generator misread its
  type. Such a field is an `autocxx::UnboundFunctionPointer` of the same size
  and alignment instead, documented with the reason: Rust can copy it, see
  whether it is null, read its address, and compare, order and hash it by
  that address, so a struct deriving those traits still does; it cannot call
  it. The rules
  above for parameters do not apply to fields: a field whose signature they
  refuse for other reasons keeps the type it always had, and calling through
  it is the caller's `unsafe` call as before.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"fv::Transform fv::current = nullptr;",
"#include <cstdint>
#include <string>
namespace fv {
typedef int32_t (*Transform)(int32_t);
extern Transform current;
inline int32_t call_current(int32_t v) { return current ? current(v) : -1; }
struct Hooks {
    Transform transform;
    void (*named)(std::string);
};
inline int32_t cpp_double(int32_t v) { return v * 2; }
inline Hooks hooks() { return Hooks{&cpp_double, nullptr}; }
}
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("fv::current")
    generate!("fv::call_current")
    generate!("fv::hooks")
    generate_pod!("fv::Hooks")
}

unsafe extern "C" fn plus_one(v: i32) -> i32 {
    v + 1
}

fn main() {
    assert!(unsafe { ffi::fv::current() }.is_none());
    unsafe { ffi::fv::set_current(Some(plus_one)) };
    assert_eq!(ffi::fv::call_current(1), 2);
    let hooks = ffi::fv::hooks();
    assert_eq!(unsafe { hooks.transform.unwrap()(3) }, 6);
    // A `std::string` by value is passed by invisible reference, so this one
    // cannot be called from Rust.
    let named: autocxx::UnboundFunctionPointer = hooks.named;
    assert!(named.is_null());
}
}
)
```

The C++ side receives the pointer cast to the exact type the parameter
declares, `noexcept` included, so a function overloaded on a function
pointer, a `noexcept` one and a `std::function` binds each under its own name
and each calls its own declaration.

Rust hands C++ the pointer through a `void*`, which compiles only where a
function pointer and a data pointer are the same size, and is checked to.
That holds on the targets autocxx is tested on: Linux on x86-64 and AArch64,
macOS on AArch64, Windows on x86-64 with MSVC and with the GNU toolchain and
Windows on AArch64 with MSVC. Builds
with pointer authentication (`arm64e`) or control-flow integrity
instrumentation are not tested.

### Callbacks with a context pointer

A C++ callback often comes as a function pointer and a `void*` which C++
hands back to it on every call: the place a C caller keeps its state. Named
in a [`callback!`](https://docs.rs/autocxx/latest/autocxx/macro.callback.html)
directive, the two become one closure parameter, and the closure may
capture whatever it likes:

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"#include <cstdint>
inline void each(const int32_t* values, int32_t n, void (*visit)(int32_t, void*), void* user) {
    for (int32_t i = 0; i < n; ++i) {
        visit(values[i], user);
    }
}
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("each")
    callback!("each", scope = call)
}

fn main() {
    let values = [3, 4, 5];
    let total = std::cell::Cell::new(0);
    unsafe { ffi::each(values.as_ptr(), 3, |v| total.set(total.get() + v)) };
    assert_eq!(total.get(), 12);
}
}
)
```

(The call is `unsafe` here only for the `const int32_t*` it passes.)

The closure takes the callback's parameters other than the context, as for a
plain function pointer, and returns what the callback returns. The `_fn`
entry point is unchanged: it still takes the function pointer and the
`void*` raw, for anything the directive does not cover.

`scope` says how long C++ may go on calling the callback, which nothing in a
declaration says, and with it who frees the closure:

| `scope` | C++ promises | the closure | freed by |
|---|---|---|---|
| `call` | every call happens before the function returns, on the thread which called it | `impl Fn(A...) -> R`, borrowed for the call: it may borrow in turn and need not be `Send`, `Sync` or `'static` | nobody: nothing is allocated |
| `notified` | calls come from any thread until C++ calls the destroy function the directive names, exactly once; none starts after that, and C++ does not call it while a call is entering | `impl Fn(A...) -> R + Send + Sync + 'static`, moved to the heap | C++, through the destroy function |
| `forever` | calls come from any thread for the rest of the program | `impl Fn(A...) -> R + Send + Sync + 'static`, moved to the heap | nobody: it is leaked |
| `manual` | calls come from any thread until C++ is done with the callback, which it says some way the declaration does not show | `impl Fn(A...) -> R + Send + Sync + 'static`, moved to the heap | Rust, through `unsafe` `CallbackHandle::release` |
| `once` | at most one call, at any time and on any thread, perhaps before the function returns | `impl FnOnce(A...) -> R + Send + 'static`, moved to the heap | its one call, once it has run; never, if C++ never calls it |

Under `notified` a call already running may make C++ call the destroy
function, as a callback removing itself does; the closure and what it
captured live until that call returns. The destroy function is always named,
as `destroy = "free"`, and takes the context alone, as a `void*` or `const
void*`, returning nothing.

Under `forever` the closure is never freed, which suits a callback
installed once for the life of the program:

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"#include <cstdint>
struct Logger {
    void (*log)(int32_t, void*);
    void* user;
};
inline Logger& logger() {
    static Logger l = {nullptr, nullptr};
    return l;
}
inline void set_logger(void (*log)(int32_t, void*), void* user) {
    logger() = Logger{log, user};
}
inline void work(int32_t n) {
    for (int32_t i = 0; i < n; ++i) {
        logger().log(i, logger().user);
    }
}
",
{
use autocxx::prelude::*;
use std::sync::atomic::{AtomicI32, Ordering};

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("set_logger")
    generate!("work")
    callback!("set_logger", scope = forever)
}

static LOGGED: AtomicI32 = AtomicI32::new(0);

fn main() {
    let prefix = String::from("step");
    ffi::set_logger(move |i| {
        assert_eq!(prefix, "step");
        LOGGED.fetch_add(i, Ordering::SeqCst);
    });
    ffi::work(4);
    assert_eq!(LOGGED.load(Ordering::SeqCst), 6);
}
}
)
```

Under `once` the closure may consume what it captured, which suits a
completion callback:

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"#include <cstdint>
#include <thread>
inline void fetch(int32_t key, void (*done)(int32_t, void*), void* user) {
    std::thread worker([key, done, user] { done(key * 10, user); });
    worker.join();
}
",
{
use autocxx::prelude::*;
use std::sync::mpsc::channel;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("fetch")
    callback!("fetch", scope = once)
}

fn main() {
    let (reply, replies) = channel();
    ffi::fetch(4, move |value| reply.send(value).unwrap());
    assert_eq!(replies.recv().unwrap(), 40);
}
}
)
```

Under `manual` the function hands back an `autocxx::CallbackHandle` beside
what it returns, `(R, CallbackHandle)`, or the handle alone where it returns
nothing. Its `unsafe fn release(self)` frees the closure, and is for once C++
will not call the callback again and every call of it has returned: after a
matching unregister call, say. Dropping the handle, or its `leak(self)`,
leaves the closure alive for good, which is always sound; the handle is
`#[must_use]` so that doing so is a choice.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"#include <cstdint>
struct Listener {
    void (*on_event)(int32_t, void*);
    void* user;
};
inline Listener& listener() {
    static Listener l = {nullptr, nullptr};
    return l;
}
inline int32_t listen(void (*on_event)(int32_t, void*), void* user) {
    listener() = Listener{on_event, user};
    return 1;
}
inline void stop_listening(int32_t) { listener() = Listener{nullptr, nullptr}; }
inline void event(int32_t e) {
    if (listener().on_event) {
        listener().on_event(e, listener().user);
    }
}
",
{
use autocxx::prelude::*;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("listen")
    generate!("stop_listening")
    generate!("event")
    callback!("listen", scope = manual)
}

fn main() {
    let events = Arc::new(AtomicI32::new(0));
    let count = events.clone();
    let (id, handle) = ffi::listen(move |_| {
        count.fetch_add(1, Ordering::SeqCst);
    });
    ffi::event(7);
    ffi::stop_listening(id);
    // SAFETY: C++ no longer calls it, and no call of it is running.
    unsafe { handle.release() };
    assert_eq!(events.load(Ordering::SeqCst), 1);
    assert_eq!(Arc::strong_count(&events), 1);
}
}
)
```

Under [`throws!`](exceptions.md) such a function returns
`Result<(R, CallbackHandle), Exception>`. `manual` is refused on a function
which builds its result in place - a constructor, or one returning a class by
value - which hands back a recipe for the result rather than the result.

A closure C++ keeps is handed over before the call and never taken back,
even where the call throws: C++ may have kept it before throwing, or freed
it already. It is leaked unless C++ frees it. A leak detector reports it
unless C++ still holds its context when the program ends.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"#include <cstdint>
namespace bus {
struct Handler {
    void (*on_message)(int32_t, void*);
    void* user;
    void (*free_user)(void*);
};
inline Handler& current() {
    static Handler h = {nullptr, nullptr, nullptr};
    return h;
}
inline void unsubscribe() {
    Handler old = current();
    current() = Handler{nullptr, nullptr, nullptr};
    if (old.free_user) {
        old.free_user(old.user);
    }
}
inline void subscribe(void (*on_message)(int32_t, void*), void* user, void (*free_user)(void*)) {
    unsubscribe();
    current() = Handler{on_message, user, free_user};
}
inline void publish(int32_t message) {
    Handler h = current();
    if (h.on_message) {
        h.on_message(message, h.user);
    }
}
}
",
{
use autocxx::prelude::*;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("bus::subscribe")
    generate!("bus::unsubscribe")
    generate!("bus::publish")
    callback!("bus::subscribe", scope = notified, destroy = "free_user")
}

fn main() {
    let received = Arc::new(AtomicI32::new(0));
    let sum = received.clone();
    ffi::bus::subscribe(move |message| {
        sum.fetch_add(message, Ordering::SeqCst);
    });
    ffi::bus::publish(2);
    ffi::bus::publish(3);
    // C++ calls the destroy function, which drops the closure and `sum`.
    ffi::bus::unsubscribe();
    assert_eq!(received.load(Ordering::SeqCst), 5);
    assert_eq!(Arc::strong_count(&received), 1);
}
}
)
```

Whatever the scope, the directive also asserts that C++ hands the context
back unchanged and only to this callback, and that no C++ exception and no
`longjmp` passes through the closure. A closure which calls C++ that may
throw calls a [`throws!`](exceptions.md) binding of it and gets a `Result`.
A panic in the closure aborts the process.

Outside `once` the closure is `Fn`, not `FnMut`: C++ may call it again from
inside a call.
Keep what it changes in a `Cell` or a `RefCell`, as above.

The directive vouches for the closure's lifetime and threads, and for
nothing else: the call is as safe as the block's [`safety!`](safety.md)
policy makes any call, and a closure returning a raw pointer makes it
`unsafe`, as it does for every kind of callback.

`callback` and `context` name the two parameters where the short form above
cannot tell them apart, and `destroy` names the destroy function, which the
short form does not count: by the names the function's first declaration
gives them, by the names they reach Rust under (`type_` for `type`, `arg1`
for an unnamed one), or by position as `"#0"`, counting the declared
parameters from zero without the object a method is called on.
`context_arg = n` says which of the callback's own parameters is the
context, where it takes several `void*`:

```rust,ignore
callback!("ns::pick", scope = call, callback = "f", context = "user", context_arg = 1)
```

A directive naming a base's member covers the member each deriving class
inherits too, which is the same C++ function. A second directive naming it on
the deriving class has to say the same thing.

These are build errors, each naming the function:

* a context which is not a `void*` or `const void*`, such as a typed pointer,
  or a context held in a struct. A small C++ adapter taking a `void*` and
  forwarding to the typed function gives the directive one to name;
* two function pointer parameters which both take a `void*`, other than the
  destroy function, which may share the context;
* a destroy function which is not a function pointer taking the context alone
  and returning nothing;
* a short form where the function has more than one function pointer taking
  a `void*`, or more than one `void*`;
* a directive whose name matches nothing, more than one function, or a
  function autocxx did not bind or which is not in the bindings. Every
  overload of the function named has to fit what the directive says.
