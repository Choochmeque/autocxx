<!-- description: Catch C++ exceptions in Rust with the autocxx throws! directive: Result return types, wildcards, throwing constructors, exception classes and thrown values. -->

# C++ Exceptions

C++ exceptions are supported via the `throws!` directive. When a function is marked
with `throws!`, its Rust binding returns `Result<T, autocxx::Exception>` instead of `T`,
allowing you to handle C++ exceptions that propagate across the FFI boundary.
Constructors take a slightly different shape, for reasons the
[Constructors](#constructors) section explains. To get at what a class of your
own carries, register it with `exception!`: see
[Exception classes](#exception-classes).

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
`std::exception`. A class registered with `exception!` also arrives as a copy,
whether or not it derives from `std::exception`, as
[Exception classes](#exception-classes) describes, and a registered string,
number or enum arrives as its value, as
[Thrown strings and values](#thrown-strings-and-values) describes.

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
| `moveit! { let x = ...; }` | `slot!(storage);` then `storage.try_emplace(...)` | `Result<Pin<MoveRef<T>>, autocxx::Exception>` |

There is deliberately no `Result<impl New, _>`: that would decide whether
construction failed before the constructor had run, whereas a C++ constructor
only throws once it is under way. `impl TryNew` says the right thing - the
place stays uninitialized when construction fails - and it is why the method
names differ rather than just the return types.

### On the stack

`moveit!` reserves stack storage and constructs into it in a single `let`,
which leaves nowhere for a failure to go. So the two halves are written
separately: `slot!`, from the prelude, reserves the storage, and its
`try_emplace` constructs into it. That half is an ordinary expression which
takes `?`:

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
    slot!(storage);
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

## Exception classes

A `std::exception` brings its message across and nothing else. When C++ throws
a class of your own which carries more, register it with `exception!` and the
`autocxx::Exception` you get back holds a copy of the thrown object, with the
ordinary generated methods:

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"
#include <cstdint>
#include <stdexcept>
class ParseError : public std::runtime_error {
public:
    ParseError(uint32_t line, uint32_t column)
        : std::runtime_error(\"unexpected token\"), line_(line), column_(column) {}
    uint32_t line() const { return line_; }
    uint32_t column() const { return column_; }
private:
    uint32_t line_;
    uint32_t column_;
};
inline uint32_t parse(uint32_t input) {
    if (input == 0u) throw ParseError(3u, 7u);
    return input;
}
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("parse")
    throws!("parse")
    exception!("ParseError")
}

fn main() {
    match ffi::parse(0) {
        Ok(_) => panic!("parse(0) succeeded"),
        Err(mut e) => {
            assert!(e.is::<ffi::ParseError>());
            match e.take_as::<ffi::ParseError>() {
                Some(pe) => assert_eq!((pe.line(), pe.column()), (3, 7)),
                None => panic!("no copy: {e}"),
            }
            // The message stays after the copy is taken.
            assert_eq!(e.what(), "unexpected token");
        }
    }
}
}
)
```

`e.is::<T>()` asks whether the error holds a copy as a `T` without taking it.
`e.take_as::<T>()` hands the copy over as a `cxx::UniquePtr<T>`, so it needs
`mut e`. Registering a class also generates it with its methods, exactly as
`generate!` would, so `generate!("ParseError")` is not needed. Naming it there
too, or using `generate_all!`, changes nothing.

A class which derives from nothing is registered the same way. Its message is
still the fixed one for an exception which is not a `std::exception`, but the
copy carries what it was thrown with:

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"
#include <cstdint>
class ValveError {
public:
    explicit ValveError(uint32_t pressure) : pressure_(pressure) {}
    uint32_t pressure() const { return pressure_; }
private:
    uint32_t pressure_;
};
inline void open_valve(uint32_t pressure) {
    if (pressure > 10u) throw ValveError(pressure);
}
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("open_valve")
    throws!("open_valve")
    exception!("ValveError")
}

fn main() {
    assert!(ffi::open_valve(5).is_ok());
    let mut e = ffi::open_valve(12).unwrap_err();
    assert_eq!(e.what(), "C++ threw an exception which is not a std::exception");
    assert_eq!(e.take_as::<ffi::ValveError>().unwrap().pressure(), 12);
}
}
)
```

### Naming the class

Name the class as C++ spells it, with its namespaces and any enclosing classes:
`exception!("io::Socket::Error")`. The flattened `io::Socket_Error` spelling
`generate!` accepts works too. A standard library class such as
`exception!("std::runtime_error")` registers like any other.

A name which matches nothing is a build error, as for other directives. So is a
class no copy can be made of: an abstract one, one whose copy constructor or
destructor is deleted or private, one the included headers only declare and
one Rust cannot own through a `cxx::UniquePtr`. A typedef or a template
instantiation is refused too: name the class itself. An enum registers as
[Thrown strings and values](#thrown-strings-and-values) describes.

### What `None` means

`take_as::<T>()` answers `None` and `is::<T>()` answers `false` when there is
no copy to hand over:

* what C++ threw is not a `T`, nor a class derived from `T`;
* the copy constructor threw, or memory ran out while copying; the error still
  arrives, with its message;
* the `include_cpp!` block which generated the function does not register `T`.
  Each block answers for the classes it registers, so a class registered in
  another block does not count;
* the copy was already taken.

An error made from a `cxx::Exception` holds no copies, as does one thrown while
cxx itself builds an argument for the call, before `autocxx`'s wrapper runs.

### Class hierarchies

`is` and `take_as` ask the question a C++ `catch (const T&)` asks: is the
thrown object a `T`? A copy is made for each registered class the thrown object
is, so with `IoError`, `NetworkError` and `TimeoutError` all registered, a
thrown `TimeoutError` is all three. Test the most derived class first. Only
registered classes can be told apart: `RefusedError` below is not registered,
so it shows up as the `NetworkError` it derives from. A copy taken as a base
class is made by the base's copy constructor, so it is sliced and its virtual
methods run the base's versions.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"
#include <cstdint>
#include <exception>
class IoError : public std::exception {
public:
    explicit IoError(uint32_t code) : code_(code) {}
    uint32_t code() const { return code_; }
    virtual uint32_t severity() const { return 1u; }
    const char* what() const noexcept override { return \"I/O failed\"; }
private:
    uint32_t code_;
};
class NetworkError : public IoError {
public:
    explicit NetworkError(uint32_t code) : IoError(code) {}
    uint32_t severity() const override { return 2u; }
};
class TimeoutError : public NetworkError {
public:
    explicit TimeoutError(uint32_t seconds) : NetworkError(110u), seconds_(seconds) {}
    uint32_t seconds() const { return seconds_; }
    uint32_t severity() const override { return 3u; }
private:
    uint32_t seconds_;
};
class RefusedError : public NetworkError {
public:
    RefusedError() : NetworkError(111u) {}
};
inline void fetch(uint32_t what) {
    if (what == 1u) throw TimeoutError(30u);
    if (what == 2u) throw NetworkError(101u);
    if (what == 3u) throw RefusedError();
}
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("fetch")
    throws!("fetch")
    exception!("IoError")
    exception!("NetworkError")
    exception!("TimeoutError")
}

fn describe(mut e: autocxx::Exception) -> String {
    // Most derived first: a TimeoutError is a NetworkError and an IoError too.
    if let Some(t) = e.take_as::<ffi::TimeoutError>() {
        format!("timed out after {}s", t.seconds())
    } else if let Some(n) = e.take_as::<ffi::NetworkError>() {
        format!("network error {}", n.code())
    } else if let Some(io) = e.take_as::<ffi::IoError>() {
        format!("I/O error {}", io.code())
    } else {
        format!("something else: {e}")
    }
}

fn main() {
    assert!(ffi::fetch(0).is_ok());
    assert_eq!(describe(ffi::fetch(1).unwrap_err()), "timed out after 30s");
    assert_eq!(describe(ffi::fetch(2).unwrap_err()), "network error 101");
    // Not registered, so it can only be told apart as a NetworkError.
    assert_eq!(describe(ffi::fetch(3).unwrap_err()), "network error 111");

    let e = ffi::fetch(1).unwrap_err();
    assert!(e.is::<ffi::IoError>() && e.is::<ffi::NetworkError>());
    assert!(e.is::<ffi::TimeoutError>());

    // Exactly a NetworkError: nothing registered which derives from it.
    let e = ffi::fetch(2).unwrap_err();
    assert!(e.is::<ffi::NetworkError>() && !e.is::<ffi::TimeoutError>());

    // One copy per registered class, each sliced to its own class.
    let mut e = ffi::fetch(1).unwrap_err();
    assert_eq!(e.take_as::<ffi::IoError>().unwrap().severity(), 1);
    assert_eq!(e.take_as::<ffi::TimeoutError>().unwrap().severity(), 3);
    // Taking is destructive.
    assert!(e.take_as::<ffi::TimeoutError>().is_none());
}
}
)
```

### Constructors and subclasses

A `throws!` constructor or a function returning a class by value works the
same way. The `Err` of `try_within_unique_ptr()`, `try_within_box()`,
`try_within_cpp_pin()` and a stack slot's `try_emplace()` holds the copies.
So does the `Err` of a subclass's `try_make_peer` and its `try_new_*`
constructors, when the superclass constructor throws a registered class:

```rust,ignore
let mut e = MySubclass::try_new_rust_owned(MySubclass::default()).unwrap_err();
if let Some(bad) = e.take_as::<ffi::BadConfig>() {
    // ...
}
```

### This is an unchecked promise

An `autocxx::Exception` is `Send` and `Sync`, so it may move to another thread
and its copies with it, to be taken there and destroyed there. `autocxx` cannot
see what a class's copy constructor and destructor do, so registering a class
is your word that:

1. copying an object of it is safe even while the same exception object is
   being caught and copied on two threads at once;
2. a copy stays valid after the original exception and the call's arguments
   are gone, so it holds no pointer or reference into either;
3. a copy may be used and destroyed on a thread other than the one which made
   it.

An ordinary exception class holding a message and some numbers keeps all
three. One holding a pointer into the object which threw it, or relying on
thread-local state, does not. Safe Rust holding its copy may then reach freed
memory or race, with no `unsafe` block anywhere near the call.

Registering `const char*` or `char*` is a promise too: that every such pointer
a designated function throws is null or points at text ending in a NUL byte
which is still alive when the exception is caught, such as a string literal.
The text is read where the wrapper catches it, after the throwing function's
frames are gone, so a pointer into a local buffer or a local `std::string`
does not keep it. Registering `std::string`, a scalar or an enum asks nothing
of you.

### What it costs

Nothing for a block which uses no `exception!`: its bindings are exactly what
they are without the directive. Where a block does use one, a successful call
allocates nothing and copies nothing. On the error path the thrown object is
copied once for each registered class it is, while it is being caught.

## Thrown strings and values

C++ code also throws strings, numbers and enum values. The message of such an
error is the fixed `C++ threw an exception which is not a std::exception`,
whatever was thrown: `what()` never carries a thrown string. Register the type
with `exception!` and the error keeps what was thrown, read with the same `is`
and `take_as` as a class.

A thrown string is taken as a `cxx::CxxString`. Register `std::string` for a
thrown `std::string` and `const char*` for a string literal:

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"
#include <string>
inline void open_door(int code) {
    if (code == 0) throw \"the door is jammed\";
    if (code == 1) throw std::string(\"the door is locked\");
}
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("open_door")
    throws!("open_door")
    exception!("const char*")
    exception!("std::string")
}

fn main() {
    let mut e = ffi::open_door(autocxx::c_int(0)).unwrap_err();
    assert_eq!(e.what(), "C++ threw an exception which is not a std::exception");
    let text = e.take_as::<cxx::CxxString>().unwrap();
    assert_eq!(text.to_str().unwrap(), "the door is jammed");

    let mut e = ffi::open_door(autocxx::c_int(1)).unwrap_err();
    assert_eq!(e.take_as::<cxx::CxxString>().unwrap().to_str().unwrap(), "the door is locked");
}
}
)
```

A number or an enum value is taken by value, as the Rust type `autocxx` gives
that C++ type everywhere else: `int` is `autocxx::c_int`, `int32_t` is `i32`
and an enum is the type `autocxx` generates for it. Registering an enum
generates it, as registering a class does.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"
#include <cstdint>
enum class Fault : uint8_t { overheated = 1, unplugged = 2 };
inline void boil(int32_t step) {
    if (step == 0) throw 5;
    if (step == 1) throw Fault::unplugged;
}
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("boil")
    throws!("boil")
    exception!("int")
    exception!("Fault")
}

fn main() {
    let mut e = ffi::boil(0).unwrap_err();
    assert!(e.is::<autocxx::c_int>());
    assert_eq!(e.take_as::<autocxx::c_int>(), Some(autocxx::c_int(5)));

    let mut e = ffi::boil(1).unwrap_err();
    assert!(matches!(e.take_as::<ffi::Fault>(), Some(ffi::Fault::unplugged)));
}
}
)
```

What `exception!` registers besides classes, and what each is taken as:

| `exception!` | `take_as::<T>()` gives |
|---|---|
| `"std::string"`, `"const char*"`, `"char*"` | `Option<cxx::UniquePtr<cxx::CxxString>>` |
| an enum, such as `"ns::Fault"` | `Option<ffi::ns::Fault>` |
| `"bool"` | `Option<bool>` |
| `"char"` | `Option<std::os::raw::c_char>` |
| `"int8_t"` to `"uint64_t"`, also as `"std::int8_t"` and so on | `Option<i8>` to `Option<u64>` |
| `"signed char"`, `"unsigned char"` | `Option<i8>`, `Option<u8>` |
| `"short"`, `"int"`, `"long"`, `"long long"` and their `unsigned` forms | `Option<autocxx::c_short>` ... `Option<autocxx::c_ulonglong>` |
| `"size_t"` | `Option<usize>` |
| `"float"`, `"double"` | `Option<f32>`, `Option<f64>` |

A few things work as C++'s own `catch` does:

* A number is matched by the exact type thrown, with no conversion: `throw 5;`
  throws an `int`, which `exception!("long")` does not keep.
* A string literal is a `const char*`. `exception!("const char*")` and
  `exception!("char*")` mean the same: either keeps a thrown string literal as
  well as a thrown `char*`. `exception!("std::string")` keeps neither.
  `take_as::<CxxString>()` gives the text of a thrown string of any kind the
  block registers.
* The text is copied into a `std::string` where it is caught, so it no longer
  depends on the pointer once the call returns. A null pointer gives no copy.
  What a pointer must point at is
  [an unchecked promise](#this-is-an-unchecked-promise).
* A `CxxString` holds the bytes C++ threw. `to_str()` fails on bytes which are
  not UTF-8, where `to_string_lossy()` still reads them.
* Two spellings of one C++ type, `int` and `int32_t` say, each keep the value,
  as the Rust type of that spelling: `take_as::<autocxx::c_int>()` and
  `take_as::<i32>()` both give it.
* A thrown enum value which is none of the enum's enumerators is handed over as
  it is. An enum which
  [keeps the checks](cpp_types.md#enums-which-keep-the-checks) is the
  exception: a native Rust enum or one over `bool` has no value to stand for
  it, so `is` answers `false` and `take_as` answers `None`, and an enum over
  `wchar_t` cannot be registered.

References, pointers other than `const char*` and `char*`, arrays, `void`,
wide and Unicode strings and characters, `std::string_view`, `long double` and
typedefs are refused at build time, with a message listing what `exception!`
accepts.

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

Where the `include_cpp!` block registers types with `exception!`, each
wrapper's handler first rethrows the exception being handled once per
registered type, inside a `try` which catches it as that type. Where a class
matches, its copy constructor copies it. A string is copied into a
`std::string` and a number or an enum value is kept as it is. The copies go to
Rust through a hidden parameter of the wrapper. The `autocxx::Exception` owns
them from then on. Nothing of the exception itself is kept.

The Rust function you call wraps that bridge declaration. It converts the
`cxx::Exception` cxx reports into an `autocxx::Exception`, which provides:
- `what()`, the exception message
- `Display`, which prints the message
- `Debug`, which prints what `cxx::Exception`'s `Debug` prints
- `std::error::Error`, with no further source
- `Send` and `Sync`, so `?` takes it into `Box<dyn std::error::Error + Send + Sync>`
  or `anyhow::Error`
- `From` conversions to and from `cxx::Exception`, so `?` also works inside a
  function declared to return either of the two. The conversion to a
  `cxx::Exception` destroys any copies the error held.
- `is` and `take_as`, for the copies described in
  [Exception classes](#exception-classes) and
  [Thrown strings and values](#thrown-strings-and-values)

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
  `C++ threw an exception which is not a std::exception`. The value thrown is
  not kept unless its type is registered with `exception!`.

* **What is not kept**: a thrown string or value is kept only as a type
  `exception!` registers, matched exactly. Wide and Unicode strings and
  characters, `std::string_view` and `long double` cannot be registered. An
  exception nested with `std::throw_with_nested` is copied only as the outer
  class.

* **Undesignated throwing functions**: if C++ throws out of a function no
  `throws!` names, the process terminates whatever the exception's type. That
  is true of constructors too, so a constructor which can throw needs
  designating even if you intend to treat the exception as fatal.

* **Copy and move constructors and destructors**: these stay infallible
  whatever `throws!` says, as [What a designation covers](#what-a-designation-covers)
  explains, so one which throws terminates the process.

* **Allocation failure in generated container methods**: the container
  methods and iterators `autocxx` generates are `noexcept`. Where one of them
  allocates and `std::bad_alloc` is thrown, the process terminates. `throws!`
  does not change this: it names your C++ functions, not these methods.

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
  `try_within_unique_ptr()` or a stack slot, and pass what you get with
  `as_mov` or `as_copy`.

* **Performance**: Exception handling adds minimal runtime overhead - the
  cost is only incurred when an exception actually occurs. With classes
  registered, that cost includes one copy of the thrown object per registered
  class it is.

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
