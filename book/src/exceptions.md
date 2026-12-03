# C++ Exceptions

C++ exceptions are supported via the `throws!` directive. When a function is marked
with `throws!`, its Rust binding returns `Result<T, autocxx::Exception>` instead of `T`,
allowing you to handle C++ exceptions that propagate across the FFI boundary.
Constructors take a slightly different shape, for reasons the
[Constructors](#constructors) section explains.

## Basic usage

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"
#include <stdexcept>
void do_risky_thing() {
    throw std::runtime_error(\"something went wrong\");
}
",
"
#include <stdexcept>
void do_risky_thing();
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("do_risky_thing")
    throws!("do_risky_thing")
}

fn main() {
    let result = ffi::do_risky_thing();
    assert!(result.is_err());
    // You can access the exception message:
    // println!("Error: {}", result.unwrap_err());
}
}
)
```

## Functions with return values

Functions that return values work the same way - the return type becomes
`Result<T, autocxx::Exception>`:

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"
#include <stdexcept>
#include <cstdint>
uint32_t parse_number(const char* s) {
    if (!s || !*s) throw std::runtime_error(\"empty string\");
    return atoi(s);
}
",
"
#include <stdexcept>
#include <cstdint>
uint32_t parse_number(const char* s);
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("parse_number")
    throws!("parse_number")
}

fn main() {
    // Successful call - unwrap the Result.
    // The function takes a raw pointer, so it stays unsafe
    // even under safety!(unsafe_ffi).
    let value = unsafe { ffi::parse_number(c"42".as_ptr()) }.unwrap();
    assert_eq!(value, 42);

    // Exception is caught and converted to Err
    let result = unsafe { ffi::parse_number(std::ptr::null()) };
    assert!(result.is_err());
}
}
)
```

## Exceptions of other types

C++ can throw anything, not only a `std::exception`. Whatever a designated
function throws arrives as an `Err`: a `std::exception` keeps its own `what()`
while anything else, here an `int`, says only that it was not a
`std::exception`.

```rust,ignore,autocxx
autocxx_integration_tests::doctest(
"
void roll_dice() {
    throw 6;
}
",
"
void roll_dice();
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("roll_dice")
    throws!("roll_dice")
}

fn main() {
    let err = ffi::roll_dice().unwrap_err();
    assert_eq!(
        err.what(),
        "C++ threw an exception which is not a std::exception"
    );
}
}
)
```

## Qualified names

The `throws!` directive supports qualified names for precise control over which
functions are marked as throwing:

| Pattern | Matches |
|---------|---------|
| `throws!("do_something")` | Any function named `do_something` |
| `throws!("MyClass::method")` | Method `method` on class `MyClass` |
| `throws!("ns::do_something")` | Free function `do_something` in namespace `ns` |
| `throws!("ns::MyClass::method")` | Method on a namespaced class |
| `throws!("Outer::Inner::method")` | Method on a nested class |
| `throws!("MyClass::*")` | Every function of `MyClass`, see [Wildcards](#wildcards) |
| `throws!("ns::*")` | Every function in namespace `ns` |
| `throws!("*")` | Every function |

A nested class may also be named by the flattened `Outer_Inner` spelling
autocxx knows it by, exactly as in `generate!`.

A member which a class inherits, or re-exports with `using Base::method;`, may
be named on the base which declares it - `throws!("Base::method")` - as well as
on the class it is reached through. A member of a class template instantiation
may be named through any typedef for the instantiation: with
`typedef Pool<int> IntPool;` that is `throws!("IntPool::method")`, or
`throws!("IntPool::IntPool")` for its constructor.

The class may not be left off, exactly as in `block_functions!`:
`throws!("ns::do_something")` names a free function in `ns`, never a method of
some class in `ns`. A designation which names only the namespace of a method
therefore matches nothing and is refused, rather than making an unrelated
function of that name fallible.

### Partial matching

Partial matching is supported: a shorter pattern will match functions in any
namespace. For example, `throws!("do_something")` will match both a top-level
`do_something` and `my_namespace::do_something` - and, since what is dropped
there is the whole qualification rather than the class alone, a
`MyClass::do_something` as well.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"
#include <stdexcept>
namespace utils {
    void validate() {
        throw std::runtime_error(\"validation failed\");
    }
}
",
"
#include <stdexcept>
namespace utils {
    void validate();
}
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("utils::validate")
    throws!("validate")  // matches utils::validate
}

fn main() {
    let result = ffi::utils::validate();
    assert!(result.is_err());
}
}
)
```

### A designation which matches nothing

A `throws!` which names no function autocxx met is a build error. There is
nothing useful it could mean: the function it was written for stays declared as
never throwing, cxx puts `noexcept` on the boundary, and the first exception to
escape it terminates the process rather than arriving as an `Err`. A
misspelling, a name written with a namespace the item does not have, or a
designation left behind after the C++ it named was renamed all land here.

A designation autocxx matched and then could not honour counts as matched: a
copy constructor becomes a `moveit` trait method with nowhere to put a
`Result`, and naming one is not a mistake - see below.

The same is true of `block!`, `block_constructors!`, `block_functions!`,
`returns_borrow_from!` and `instantiable!`, each of which quietly did nothing
when it matched nothing. The
first two name a type, and a type they name is a match whether or not autocxx
could act on it; what they catch is a name which fits nothing autocxx saw at
all. `instantiable!` names an alias or a `concrete!` type, and a name which is
neither is refused. Write those three as `bindgen` does - namespaces, and any
enclosing class flattened into the type, so `ns::Outer_Inner` - which is the
spelling they accept. `block_functions!` and `returns_borrow_from!` name a
function rather than a type, exactly as `throws!` does, reading the same
spellings; `throws!` and `smart_pointer!` take the C++ spelling as well.
`movable!` names a class in full as C++ spells it, and is a build error where
no bound `std::map` or `std::unordered_map` has that class as its mapped
type (see [Maps](maps.md#inserting-class-values)).

## Wildcards

Two forms of `throws!` designate many functions at once:

| Pattern | Matches |
|---------|---------|
| `throws!("*")` | Every function |
| `throws!("Scope::*")` | Every function under `Scope`, a namespace or a class |

A wildcard is shorthand for naming every function it covers. A function is
designated when any `throws!` matches it, whether by name or by wildcard, so
the two can be mixed freely.

`Scope::*` matches a function whose full name contains `Scope::` as whole
components with something after it. It reaches free functions, methods, static
methods and constructors, the members of classes nested in the scope and the
members of classes in nested namespaces:

* `throws!("ns::*")` matches `ns::f` and `ns::Goat::bleat`. It does not match
  `otherns::f`, since `otherns` is not `ns`.
* `throws!("Goat::*")` matches `Goat::Goat`, `Goat::bleat` and
  `Goat::Kid::bleat`.
* Like a name written without its namespaces, a scope may start anywhere in the
  name: `throws!("Goat::*")` also matches `farm::Goat::bleat`, and
  `throws!("ns::*")` also matches `other::ns::f`. Write more of the scope,
  `throws!("farm::Goat::*")`, to narrow it.

A scope names classes and namespaces the way a name does. A member inherited
from a base, or re-exported with `using Base::method;`, falls under the base:
`throws!("Base::*")`. A member of a class template instantiation falls under
any typedef for it. A subclass's peer constructor falls under the peer class,
`throws!("MySubclassCpp::*")`, not under the superclass. `throws!("*")` reaches
it too, so implement `try_make_peer` as [Subclasses](#subclasses) describes.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"
#include <stdexcept>
#include <cstdint>
class Goat {
public:
    Goat(uint32_t horns) {
        if (horns > 2) throw std::runtime_error(\"too many horns\");
        horns_ = horns;
    }
    uint32_t horns() const { return horns_; }
    void bleat(uint32_t times) const {
        if (times == 0) throw std::runtime_error(\"silent goat\");
    }
private:
    uint32_t horns_;
};
inline uint32_t count_goats() { return 3; }
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("Goat")
    generate!("count_goats")
    throws!("Goat::*")
}

fn main() {
    let goat = ffi::Goat::new(2).try_within_unique_ptr().ok().unwrap();
    // Never throws, but is under Goat:: so it hands back a Result anyway.
    assert_eq!(goat.horns().unwrap(), 2);
    assert!(goat.bleat(0).is_err());
    // Not under Goat::, so not designated.
    assert_eq!(ffi::count_goats(), 3);
}
}
)
```

Every function a wildcard covers becomes fallible, including those which never
throw; their `Result` is always `Ok`. A wildcard passes over a few kinds of
function, which keep the shape they have without it:

* Copy and move constructors and destructors stay infallible, as they do when
  named (see [What a designation covers](#what-a-designation-covers)). So do
  the casts and the storage allocation functions `autocxx` generates.
* The accessors `autocxx` generates for public data members and for global
  variables stay infallible. Reading a field runs no code which could throw. A
  global variable's getter only allocates the small object it hands back,
  which fails only when memory runs out. Naming an accessor, as in
  `throws!("MyStruct::field")`, still makes it fallible.
* A virtual method your Rust subclass can override, of a class named in
  `subclass!`, stays undesignated. The subclass overrides it through a trait
  whose methods return plain values, so an exception thrown from one still ends
  the process. Naming such a method in `throws!` is a build error, unless the
  class has a virtual method `autocxx` gives no binding, such as a protected
  one, in which case the method becomes fallible as named.

A wildcard which matches no function is a build error, like any other
`throws!` which matches nothing. A `*` anywhere else - `foo*`, `*::f`,
`ns::*::f` - is refused where it is written. Only `throws!` takes wildcards.

## Constructors

A constructor is named in `throws!` the way C++ names it - `Class::Class`:

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"
#include <stdexcept>
#include <cstdint>
class Goat {
public:
    Goat(uint32_t horns) {
        if (horns > 2) throw std::runtime_error(\"too many horns\");
        horns_ = horns;
    }
    uint32_t horns() const { return horns_; }
private:
    uint32_t horns_;
};
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("Goat")
    throws!("Goat::Goat")
}

fn main() {
    let goat = ffi::Goat::new(2).try_within_unique_ptr().ok().unwrap();
    assert_eq!(goat.horns(), 2);

    let complaint = ffi::Goat::new(9).try_within_unique_ptr().err().unwrap();
    assert_eq!(complaint.what(), "too many horns");
}
}
)
```

An ordinary constructor hands back an `impl New`, a recipe you finish with
`within_unique_ptr()`, `within_box()` or the `moveit!` macro. One named by
`throws!` hands back an `impl TryNew` instead, and each of those finishers has
a fallible counterpart:

| Infallible | Fallible | Gives you |
|---|---|---|
| `.within_unique_ptr()` | `.try_within_unique_ptr()` | `Result<UniquePtr<T>, autocxx::Exception>` |
| `.within_box()` | `.try_within_box()` | `Result<Pin<Box<T>>, autocxx::Exception>` |
| `.within_cpp_pin()` | `.try_within_cpp_pin()` | `Result<CppPin<T>, autocxx::Exception>` |
| `moveit! { let x = ...; }` | `stack_slot!(storage);` then `storage.try_emplace(...)` | `Result<Pin<MoveRef<T>>, autocxx::Exception>` |

There is deliberately no `Result<impl New, _>`: that would decide whether
construction failed before the constructor had run, whereas a C++ constructor
only throws once it is under way. `impl TryNew` says the right thing - the
place stays uninitialized when construction fails - and it is why the method
names differ rather than just the return types.

### On the stack

`moveit!` reserves stack storage and constructs into it in a single `let`,
which leaves nowhere for a failure to go. So the two halves are written
separately, and the half which can fail is an ordinary expression which takes
`?`:

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"
#include <stdexcept>
#include <cstdint>
class Goat {
public:
    Goat(uint32_t horns) {
        if (horns > 2) throw std::runtime_error(\"too many horns\");
        horns_ = horns;
    }
    uint32_t horns() const { return horns_; }
private:
    uint32_t horns_;
};
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("Goat")
    throws!("Goat::Goat")
}

fn graze() -> Result<u32, autocxx::Exception> {
    autocxx::stack_slot!(storage);
    let goat = storage.try_emplace(ffi::Goat::new(1))?;
    Ok(goat.horns())
}

fn main() {
    assert_eq!(graze().unwrap(), 1);
}
}
)
```

When a constructor throws, the storage which had been set aside for the object
is released without any destructor running on it - the object never existed.
Whichever of its members had already been constructed are destroyed by C++
itself as the exception unwinds, exactly as they would be in a C++ program.

### What a designation covers

`throws!("Goat::Goat")` marks every constructor of `Goat`, because all of them
share that C++ name; there is no spelling which picks out one overload. A
constructor which is marked but which never actually throws is fallible all the
same - `throws!` describes what C++ is allowed to do, not what it did - and its
`Result` is simply always `Ok`. Constructors nobody has named are untouched:
they keep the infallible `impl New` they always had.

Naming the class alone - `throws!("Goat")` - also marks its constructors, since
`throws!` matches a trailing qualified name. Prefer `Goat::Goat`: the short form
would equally match a free function called `Goat`.

One kind of constructor the designation cannot reach is a copy or move
constructor the class declares for itself. Those become `moveit`'s `CopyNew`
and `MoveNew`, whose methods return nothing and so have nowhere to put an
exception; `throws!("Goat::Goat")` names them along with the rest, but leaves
them as they were, and a copy or move constructor which throws still terminates
the process. The same goes for a destructor, which becomes `Drop` - and which
should not throw in C++ either. Only the value constructors of the class become
fallible.

## Functions which return a class by value

A `throws!` function which returns a non-POD type by value is built the same
way as a constructor - C++ writes the result into a place Rust provides - so it
hands back an `impl TryNew` and is finished with the same `try_` methods:

```rust,ignore
let made = ffi::make_goat(2).try_within_unique_ptr()?;
```

## Subclasses

If the C++ superclass's constructor can throw, so can the constructor of the
peer object `autocxx` generates for your subclass, and that peer constructor is
the one to name: `throws!("MySubclassCpp::MySubclassCpp")`. Implement
[`CppPeerConstructor::try_make_peer`](https://docs.rs/autocxx/latest/autocxx/subclass/trait.CppPeerConstructor.html)
as well as `make_peer`, and construct the subclass with `try_new_rust_owned`,
`try_new_cpp_owned` or `try_new_self_owned`. Designating the peer's constructor
also withholds the implementation `autocxx` writes for itself where the
superclass has a single no-argument constructor, so the implementation below is
what a subclass of any superclass needs:

```rust,ignore
impl CppPeerConstructor<ffi::MySubclassCpp> for MySubclass {
    fn make_peer(&mut self, holder: CppSubclassRustPeerHolder<Self>)
        -> cxx::UniquePtr<ffi::MySubclassCpp> {
        self.try_make_peer(holder).expect("the superclass constructor threw")
    }

    fn try_make_peer(&mut self, holder: CppSubclassRustPeerHolder<Self>)
        -> Result<cxx::UniquePtr<ffi::MySubclassCpp>, autocxx::Exception> {
        ffi::MySubclassCpp::new(holder, self.arg)
    }
}
```

Note that there is no finisher on that last line. A peer's `new` hands back the
`cxx::UniquePtr` itself rather than something to place, so the fallible one
hands back the `Result` and there is nothing left to do to it.
[The subclass chapter](rust_calls.md#subclasses-without-a-safety-policy) says
why. The constructor of a concrete template instantiation behaves the same way,
for the same reason - see [`instantiable!`](https://docs.rs/autocxx/latest/autocxx/macro.instantiable.html).

## How it works

Under the hood, `autocxx` leverages [cxx's native exception handling](https://cxx.rs/binding/result.html).
When a function is marked with `throws!`, the generated cxx bridge declaration
uses `Result<T>` as the return type. This causes cxx to wrap the C++ call in a
try-catch block which converts a caught `std::exception` (or derived type) to
`cxx::Exception`.

cxx catches nothing else, so `autocxx` calls every designated function through
a small C++ wrapper of its own which catches everything. A `std::exception`
goes on to cxx as it is. Anything else is replaced by a `std::runtime_error`
whose `what()` is `C++ threw an exception which is not a std::exception`. The
exception is caught on the C++ side of the boundary and never unwinds into
Rust.

What this covers is an exception thrown by the designated function. The
limitations below list what still terminates the process.

The Rust function you call wraps that bridge declaration. It converts the
`cxx::Exception` cxx reports into an `autocxx::Exception`, which provides:
- `what()`, the exception message
- `Display`, which prints the message
- `Debug`, which prints what `cxx::Exception`'s `Debug` prints
- `std::error::Error`, with no further source
- `Send` and `Sync`, so `?` takes it into `Box<dyn std::error::Error + Send + Sync>`
  or `anyhow::Error`
- `From` conversions to and from `cxx::Exception`, so `?` also works inside a
  function declared to return either of the two

## Upgrading from `cxx::Exception`

Earlier versions of `autocxx` handed back `cxx::Exception` from every `throws!`
binding. They now hand back `autocxx::Exception`, which wraps it.

These keep compiling unchanged:
- `is_err()`, `unwrap()`, `expect()`, `what()`, `to_string()` and `{}`
  formatting on a binding's result
- `?` on a binding's result inside a function returning
  `Result<_, cxx::Exception>`
- `?` on a `Result<_, cxx::Exception>` inside a function returning
  `Result<_, autocxx::Exception>`
- `?` into `anyhow::Error` or `Box<dyn std::error::Error + Send + Sync>`

These stop compiling. Each has a one-line fix:

| What stops compiling | The fix |
|---|---|
| A binding's result stored where the old type is written out, in a `let` or a field: `let r: Result<u32, cxx::Exception> = ffi::f();` | Write `autocxx::Exception`, or convert: `ffi::f().map_err(cxx::Exception::from)` |
| A binding's result returned as it is from a function declared with the old type: `fn g() -> Result<u32, cxx::Exception> { ffi::f() }` | Add `?` and `Ok(..)`: `Ok(ffi::f()?)`, or declare `g` with `autocxx::Exception` |
| A `TryNew<Output = T, Error = cxx::Exception>` bound on a throwing constructor's recipe | `TryNew<Output = T, Error = autocxx::Exception>` |
| A hand-written `CppPeerConstructor::try_make_peer` returning `Result<UniquePtr<MySubclassCpp>, cxx::Exception>` | Return `Result<UniquePtr<MySubclassCpp>, autocxx::Exception>` |
| A closure or function typed on the old error: `.map_err(\|e: cxx::Exception\| ...)` | Write `autocxx::Exception` in the parameter's type; a closure may drop the annotation instead |
| A binding's error put where inference has already fixed the old type, such as pushing it onto a `Vec` which holds a `cxx::Exception`, or returning it from one branch of a function returning `impl Error` whose other branch returns a `cxx::Exception` | Convert it with `.into()` |
| `?` into your own error type which implements only `From<cxx::Exception>` | Add `impl From<autocxx::Exception> for MyError`, or convert first: `.map_err(cxx::Exception::from)?` |

A function declared with the new type keeps working with code which still
produces a `cxx::Exception`:

```rust,ignore
fn run() -> Result<u32, autocxx::Exception> {
    let first = ffi::count_goats()?; // an autocxx::Exception
    let second = older_helper()?; // a cxx::Exception, converted by ?
    Ok(first + second)
}
```

## Limitations

* **Exceptions which are not a `std::exception`**: an `int`, a bare string
  literal or a class of your own which derives from nothing arrives as an
  `Err` like any other. Its message is always
  `C++ threw an exception which is not a std::exception`; the value thrown is
  not kept.

* **Undesignated throwing functions**: if C++ throws out of a function no
  `throws!` names, the process terminates whatever the exception's type. That
  is true of constructors too, so a constructor which can throw needs
  designating even if you intend to treat the exception as fatal.

* **Copy and move constructors and destructors**: these stay infallible
  whatever `throws!` says, as [What a designation covers](#what-a-designation-covers)
  explains, so one which throws terminates the process.

* **Virtual methods of a class named in `subclass!`**: `autocxx` forwards these
  through traits whose methods return plain values, so an exception thrown from
  one terminates the process. A wildcard passes over them. Naming one in
  `throws!` is a build error, except as [Wildcards](#wildcards) describes.

* **A function which throws in spite of its own `noexcept`**: C++ itself calls
  `std::terminate` as the exception leaves such a function, before anything
  `autocxx` generates can catch it.

* **`as_new` with a throwing constructor**: `as_new` takes a `New`, so a
  `throws!` constructor cannot be handed straight to a C++ function which takes
  its argument by value - the call would have nowhere to report a failure that
  happened while assembling its arguments. Construct the object first, with
  `try_within_unique_ptr()` or a `stack_slot!`, and pass what you get with
  `as_mov` or `as_copy`.

* **Performance**: Exception handling adds minimal runtime overhead - the
  cost is only incurred when an exception actually occurs.

* **MSVC**: an exception model must be selected, or cl.exe emits no
  unwind tables: exceptions still propagate and get caught, but
  destructors in intervening frames are skipped, so every throwing call
  leaks its owning temporaries. The `cc::Build` returned by
  `autocxx-build`'s `Builder` passes `/EHsc` for the code it compiles.
  Two things stay outside its reach: C++ you compile separately (via
  `autocxx-gen`, CMake, or another `cc::Build`) needs a compatible
  exception model of its own, and the `cxx` crate's own runtime
  (`cxx.cc`) is compiled by cxx's build script, which currently passes
  no `/EH` flag — set `CXXFLAGS=/EHsc` in your build environment to
  cover it until that is fixed upstream.
