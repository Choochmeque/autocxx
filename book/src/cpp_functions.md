<!-- description: Call C++ functions and methods from Rust with autocxx: value and rvalue parameters, default arguments, overloads, operators and member function templates. -->

# C++ functions

Calling C++ functions is largely as you might expect.

## Value and rvalue parameters

Functions taking [non-POD](cpp_types.md) value parameters can take a `cxx::UniquePtr<T>`
or a `&T`. This gives you the choice of Rust semantics - where a parameter
is absorbed and destroyed - or C++ semantics where the parameter is copied.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"
Goat::Goat() : horn_count(0) {}
void feed_goat(Goat) {}
",
"#include <cstdint>

struct Goat {
    Goat();
    uint32_t horn_count;
};

void feed_goat(Goat g); // takes goat by value
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("Goat")
    generate!("feed_goat")
}

fn main() {
    let goat = ffi::Goat::new().within_unique_ptr(); // returns a cxx::UniquePtr, i.e. a std::unique_ptr
    // C++-like semantics...
    ffi::feed_goat(&goat);
    // ... you've still got the goat!
    ffi::feed_goat(&goat);
    // Or, Rust-like semantics, where the goat is consumed.
    ffi::feed_goat(goat);
    // No goat any more...
    // ffi::feed_goat(&goat); // doesn't compile
}
}
)
```

Specifically, you can pass anything which implements [`ValueParam<T>`](https://docs.rs/autocxx/latest/autocxx/trait.ValueParam.html).

If you're keeping non-POD values on the Rust stack, you need to explicitly use [`as_mov`](https://docs.rs/autocxx/latest/autocxx/prelude/fn.as_mov.html) to indicate that you want to consume the object using move semantics:

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"
Blimp::Blimp() : tons_of_helium(3) {}
void burst(Blimp) {}
",
"#include <cstdint>

struct Blimp {
    Blimp();
    uint32_t tons_of_helium;
};

void burst(Blimp b); // consumes blimp,
    // but because C++ is amazing, may copy the blimp first.
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("Blimp")
    generate!("burst")
}

fn main() {
    moveit! {
        let mut blimp = ffi::Blimp::new();
    }
    ffi::burst(&*blimp); // pass by copy
    ffi::burst(as_copy(blimp.as_ref())); // explicitly say you want to pass by copy
    ffi::burst(as_mov(blimp)); // consume, using move constructor
}
}
)
```

RValue parameters are a little simpler, because (as you'd hope) they consume
the object you're passing in.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"
Cake::Cake() {}
void eat(Cake&&) {}
",
"#include <cstdint>

struct Cake {
    Cake();
    uint32_t tons_of_sugar;
};

void eat(Cake&& c); // consumes the cake. You can't have your cake and eat it.
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("Cake")
    generate!("eat")
}

fn main() {
    moveit! {
        let mut stack_cake = ffi::Cake::new();
    }
    ffi::eat(stack_cake);
    // No more cake.

    // Still peckish.
    let heap_cake = ffi::Cake::new().within_unique_ptr();
    ffi::eat(heap_cake);
    // Really no more cake now.
}
}
)
```

## Default parameters

A function whose last parameters have default arguments is bound with every
argument, and also once for each number of those arguments you may leave out:
`f_omit1` takes all but the last argument, `f_omit2` all but the last two, and
so on. C++ supplies what is left out, exactly as at any call written in C++, so
a default may be a temporary, a move-only value or a call, and is evaluated
afresh each time.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"#include <cstdint>
#include <string>

inline std::string label(uint32_t id, uint32_t width = 4, const std::string& prefix = \"#\") {
    std::string digits = std::to_string(id);
    while (digits.size() < width) {
        digits = \"0\" + digits;
    }
    return prefix + digits;
}

class Counter {
public:
    Counter(uint32_t start, uint32_t by = 1) : value(start), step(by) {}
    uint32_t advance(uint32_t times = 1) { value += step * times; return value; }
private:
    uint32_t value;
    uint32_t step;
};
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("label")
    generate!("Counter")
}

fn main() {
    assert_eq!(ffi::label_omit2(7).to_str().expect("ASCII"), "#0007");
    assert_eq!(ffi::label_omit1(7, 2).to_str().expect("ASCII"), "#07");
    let mut counter = ffi::Counter::new_omit1(10).within_unique_ptr();
    assert_eq!(counter.pin_mut().advance_omit1(), 11);
    assert_eq!(counter.pin_mut().advance(3), 14);
}
}
)
```

Constructors get `new_omit1` and so on, which construct the object however
`new` would: `.within_unique_ptr()`, `.within_box()` or `moveit!`. An overload
named `foo1` gives `foo1_omit1`. A doc comment on each form says which
arguments it leaves out. The forms inherit everything else from the full
function. The directives which name it apply to each form as they apply to
the function:

- `throws!`: every form throws as the function does;
- `returns_borrow_from!`: a form keeping the parameter it names returns a
  borrow from that parameter, and a form leaving it out is not generated;
- `callback!`: a form keeping the callback and its context takes one closure
  for them, as the function does. A form leaving out both is generated
  without the directive, there being nothing for it to apply to: C++
  supplies the defaults for both. A form leaving out one but not the other is
  not generated;
- `block_functions!`: blocks the function and every form of it.

A form is `unsafe` for what it takes, as any function is: `peek_omit1()` for
`int peek(const int* p = nullptr)` is safe, since the pointer it leaves out
is one C++ supplies. Without a `safety!` directive every form is `unsafe`.

A function `autocxx` cannot bind because of a parameter with a default
argument still gets the forms which leave that parameter out: for
`Ring(hash_fn hash = &md5)`, where `hash_fn` has no binding, there is no
`Ring::new` but there is `Ring::new_omit1()`. The note on the full function
says why it was refused. A form keeping such a parameter is not generated,
nor is a form returning a reference, since which argument it borrows from
cannot be checked against the full function. A `callback!` directive naming
such a function is obeyed by the forms which leave out what it was refused
for and keep the callback and its context; where there is none, the
directive is a build error, as for any function `autocxx` refuses.

For a virtual function the defaults are the ones the class you call it on
declares, as in C++: calling `scaled_omit1` on a `Shape` uses `Shape`'s
default even where the object is a `Square` whose override declares another.

A member a class inherits gets the forms on the class too, each calling the
member on the base which declares it, with that base's defaults. So does a
member of a class template on an instantiation named by `instantiable!`,
static ones included, and on a class deriving from that instantiation. On the
instantiation, a member gets forms only where the class template declares no
other member of its name, and an instantiation which declares others, an
explicit specialization say, fails the C++ build rather than letting the call
select one of them.

A form is left out, with a note in its place, where a C++ call leaving out
those arguments might not reach the function:

- another declaration of the same name accepts that many arguments of types
  which may be the same, references and `const` aside, as `f(uint32_t)` does
  beside `f(uint32_t, uint32_t = 2)`, so the call could select it or be
  ambiguous. The form passes arguments of exactly the types the function
  declares, so a declaration taking other types there loses to it, as it
  would to a call written in C++: `Tok(char, bool = false)` and
  `Tok(const std::string&, bool = false)` get `new_omit1` and `new1_omit1`,
  each constructing through its own declaration. Integer types
  count as one type, since two spellings may name the same type on some
  platform. A function pointer, a pointer to `void` and a number, class,
  union or enum `autocxx` generates are never one another's type, so
  `Args(void (*usage)(int), int = 0)` keeps `new_omit1` beside the class's
  own copy constructor; any other pointer may still be either of the first
  two. A declaration whose parameter types `autocxx` could not convert
  counts as taking any type, and one which binds by reference an argument
  whose type may be the same could make the call ambiguous, so both withhold
  the form too. The note names both C++ declarations;
- the name also belongs to a function template, a using-declaration or a
  declaration `autocxx` was not told about, whose parameters it cannot see;
- a `returns_borrow_from!` directive names a parameter the form leaves out;
- a `callback!` directive pairs a parameter the form leaves out with one it
  keeps.

A C++ function which already has a form's name keeps it, and the full
function's doc comment says that form was not generated.

## Return values

Any C++ function which returns a [non-POD](cpp_types.md) type to Rust in fact gives you an opaque
object implementing [`autocxx::moveit::New`](https://docs.rs/autocxx/latest/autocxx/moveit/new/trait.New.html).
This enables you to "emplace" the resulting object either on the stack or heap,
in exactly the same way as if you're constructying an object. See [the section on construction](cpp_types.md#construction)
for how to turn this opaque object into something useful (spoiler: just append `.within_unique_ptr()`).

## Overloads - and identifiers ending in digits

C++ allows function overloads; Rust doesn't. `autocxx` follows the lead
of `bindgen` here and generating overloads as `func`, `func1`, `func2` etc.
This is essentially awful without `rust-analyzer` IDE support - see the
[workflows chapter](workflow.md) for why you should be using an IDE.

Each overload, the one which keeps the plain name included, carries a doc
comment giving the C++ signature it binds, so the IDE has something to show
you: `saw` says ``C++: overload `saw(const View&)`.`` and `saw1` says
``C++: overload `saw(const Tree&)`, declaration 2 of that name, counting in the
order autocxx met them.`` Read the position rather than the digits: a suffix
skips any number already taken by a real function in the same scope, so
`func3` is not necessarily the fourth `func`. The count is in the order `autocxx` met the
declarations, which is usually the header's order but not guaranteed to be - a
member function template, for one, is met after every ordinary method. The
same note names the C++ function behind a name Rust would not accept as an
identifier, where `type` reaches you as `type_`.

Overloads are numbered within the Rust scope their bindings land in: a
namespace's free functions among themselves, and a class's member functions,
static member functions and constructors among themselves. Nothing in another
scope moves a number: a member function or data member `func1` of a class, or
overloads of `func` in another class or namespace, leave free functions `func`
named `func` and `func1`. Within a class, an overload numbered into the name of
a data member's getter keeps it: beside member functions `func(int)` and
`func(double)`, which are `func` and `func1`, a data member `func1` is read
through `func11`.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"
void saw(const View&) {}
void saw(const Tree&) {}",
"
#include <string>
struct View {
    std::string of_what; // go and watch In Bruges, it's great
};

struct Tree {
    int dendrochronologically_determined_age;
};

void saw(const View&);
void saw(const Tree&);
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("Tree")
    generate!("View")
    generate!("saw")
    generate!("saw1")
}

fn main() {
    let view = ffi::View::new().within_unique_ptr();
    ffi::saw(&view);
    let tree = ffi::Tree::new().within_unique_ptr();
    ffi::saw1(&tree); // yuck, overload
}
}
)
```

Defaults can also be left out: see [default parameters](#default-parameters).

Each binding of an overload calls the declaration it was made from, even
where a call by name could not tell two apart: `foo(uint32_t)` beside
`foo(uint32_t, uint32_t = 0)`, whose default argument lets a one-argument call
match both, or `foo(X)` beside `foo(const X&)`. The C++ `autocxx` generates for
it calls through a pointer typed with that declaration, which selects exactly
that overload; a virtual member still dispatches to its override. A
declaration is called by name where `autocxx` cannot write its type out
exactly, where it is a member function declared `preserve_none` and where
`consteval` or an attribute such as `pass_object_size` forbids taking the
address of one of its name. So is a constructor, which has no address to select it by. Where such a
call cannot tell two declarations apart, because the other takes the same
parameters followed by ones with default arguments, as `T(uint32_t)` beside
`T(uint32_t, uint32_t = 0)` does, the shorter one is left out with a note
naming the other, which binds and is called with every argument written out.
Where one takes by value a parameter the other takes by reference, as
`T(X)` beside `T(const X&)` does, both are left out with a note.
A default argument counts wherever the header gives it, as in C++: on the
first declaration, on a later one or on the out-of-line definition of a
member function.

## Methods

Calling a *const* method is simple:

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"
class Sloth {
public:
    void sleep() const {} // sloths unchanged by sleep
};
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("Sloth")
}

fn main() {
    let sloth = ffi::Sloth::new().within_unique_ptr();
    sloth.sleep();
    sloth.sleep();
}
}
)
```

Calling a non-const method is a bit more of a pain. Per `cxx` norms, all mutable
references to C++ objects must be [pinned](https://doc.rust-lang.org/std/pin/).
In practice, this means you must call [`.pin_mut()`](https://docs.rs/cxx/latest/cxx/struct.UniquePtr.html#method.pin_mut)
every time you call a method:

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"
class Sloth {
public:
    void unpeel_from_tree() {} // sloths get agitated when removed from
        // trees, probably shouldn't be const
};
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("Sloth")
}

fn main() {
    let mut sloth = ffi::Sloth::new().within_unique_ptr();
    sloth.pin_mut().unpeel_from_tree();
    sloth.pin_mut().unpeel_from_tree();
}
}
)
```

## Ref-qualified methods

A method qualified with `&` is called just like any other method - autocxx
always has an lvalue to call it on, so the qualifier makes no difference to
how you use it.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"
#include <cstdint>
class Sloth {
public:
    uint32_t claws() const & { return 3; }
};
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("Sloth")
}

fn main() {
    let sloth = ffi::Sloth::new().within_unique_ptr();
    assert_eq!(sloth.claws(), 3);
}
}
)
```

A method qualified with `&&` is a different matter: it can only be called on an
object which is about to be discarded, and autocxx only ever holds a C++ object
behind a reference or a smart pointer. There's no way to express that, so no
bindings are generated for such methods. The rest of the type is unaffected,
and the generated code carries an explanation where the method would have been.

## `consteval` functions

C++ lets only a constant expression call a `consteval` function; a call from
Rust passes values known only at run time. A `consteval` function or
static member which takes no parameters is bound and called by name, which is
a constant expression. Any other `consteval` function, member function or
constructor is not bound: the rest of its class or header is, and the
generated code carries an explanation where it would have been. Naming one on
its own in `generate!` is an error saying why. A Rust subclass cannot
override a `consteval` virtual; a class declaring a pure one cannot be
subclassed from Rust. A Rust subclass of a class with a `consteval` virtual is
not exercised on MSVC. `constexpr` functions are bound like any other.

## Inline functions the headers do not define

C++ requires an inline function to be defined in every translation unit which
calls it, and the C++ autocxx generates is one. An inline function or member
function the headers declare without defining it, `inline void f();`, is
therefore not bound: the rest of its class is, and the generated code carries
an explanation where it would have been. Naming one on its own in `generate!`
is an error saying why. Declared as a constructor, an assignment operator or a
destructor, it counts as one no generated code can call, as a deleted one
does. Define the function in a header the `include_cpp!` block includes.

A deleted function is never bound, and is noted as deleted, whether or not it
gives a reason: C++26's `= delete("use g instead")` is a deletion like
`= delete`.

## Calling conventions

A function, method, constructor or operator declared with a calling convention
other than the default one binds like any other. Rust calls C++ which
`autocxx` generates and which calls the function by name, so the C++ compiler
applies the convention. That covers the conventions Rust has no ABI for, such
as `preserve_most`, `preserve_all`, `preserve_none`, `swiftcall`, `regcall`,
`intel_ocl_bicc` and `aarch64_vector_pcs`, as well as those the Rust target
lacks, such as `__vectorcall` or `sysv_abi` on Windows and `ms_abi` elsewhere.
The members of a class template bound for an instantiation are no exception.

Where the generated C++ takes the function's address, to select one overload
among several, it declares the pointer with the same convention, spelled for
whichever of clang, GCC and MSVC builds it. clang declares no pointer to a
member function with `preserve_none`, so such a member is called by name; one
which only such a pointer could select among its overloads is left out with a
note saying so.

These are refused by design, with an error or note giving the reason:

* `aarch64_sve_pcs` and `riscv_vector_cc`, which pass scalable vectors, a type
  Rust has none of;
* a convention libclang reports only as unexposed, which `autocxx` cannot
  write in C++;
* a variadic function, whatever its convention, also one which declares no
  parameter before the ellipsis, `int f(...)`;
* `__clrcall`, the convention of code compiled for the .NET runtime, which
  clang does not parse;
* a pointer to a function or to a member function declared with any
  convention other than the default one, as a parameter or return:
  [callbacks](rust_calls.md#callbacks) carry the default convention only. One
  whose convention Rust has no ABI for is a
  [type bindgen cannot name](cpp_types.md#types-bindgen-cannot-name).

A Rust subclass overrides a virtual function declared with a convention other
than the default one like any other: the C++ override `autocxx` generates
repeats the convention, as does the destructor it declares where the
superclass's virtual destructor has one.

## `static` functions

A function declared `static` at namespace scope, `static inline` included, has
no symbol other files can link against: every file including the header gets
a copy of its own. autocxx calls one through a `static` wrapper in the C++ it
generates, which includes the header, so the copy Rust calls is the generated
file's. That shows where the function keeps state:

* A `static` local variable inside the function is the generated file's. Calls
  from Rust all see the same one, which is not the one C++ code elsewhere sees
  when it calls the function from its own file.
* A variable with internal linkage the function reads at namespace scope in
  the header, one declared `static` or `const` without `extern`, is the
  generated file's copy as well, at an address no other file's copy has.
* Each `include_cpp!` block generates a file of its own, so two blocks
  generating the same function call two copies with separate state.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"#include <cstdint>

static inline int32_t next_id() {
    static int32_t counter = 0;
    return ++counter;
}
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("next_id")
}

fn main() {
    assert_eq!(ffi::next_id(), 1);
    assert_eq!(ffi::next_id(), 2);
}
}
)
```

A function in an anonymous namespace binds by the name of the enclosing scope,
and calls the copy in the C++ file autocxx generates; see
[anonymous namespaces](naming.md#anonymous-namespaces).

## Conversion operators

A public conversion operator is bound as a method called `to_` and the type it
converts to:

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"
#include <cstdint>
class Unit {
public:
    Unit() : id(3) {}
    uint32_t id;
};
class Sloth {
public:
    Sloth() {}
    operator double() const { return 1.5; }
    explicit operator bool() const { return true; }
    operator const Unit&() const { return unit; }
private:
    Unit unit;
};
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("Unit")
    generate!("Sloth")
}

fn main() {
    let sloth = ffi::Sloth::new().within_unique_ptr();
    assert_eq!(sloth.to_double(), 1.5);
    assert!(sloth.to_bool());
    let unit: &ffi::Unit = sloth.to_Unit();
    let _ = unit;
}
}
)
```

The name comes from the target type as the declaration spells it:

* A class, an enum or a typedef gives its own name, without the namespaces or
  classes around it: `operator ns::Unit()` is `to_Unit` and
  `operator uint32_t()` is `to_uint32_t`.
* A builtin type of several words joins them with `_`: `operator unsigned int()`
  is `to_unsigned_int`.
* `const`, `volatile`, `*`, `&` and template arguments are left out:
  `operator const Unit&()` is `to_Unit` too.
* Where that gives two conversion operators of one class the same name but
  their target types are spelled differently, each is named from the whole
  spelling instead, with `*` read as `ptr`, `&` as `ref` and `&&` as
  `rvalue_ref`. `operator Unit()` beside `operator const Unit&()` gives
  `to_Unit` and `to_const_Unit_ref`; `operator a::Len()` beside
  `operator b::Len()` gives `to_a_Len` and `to_b_Len`.
* A `const` and a non-`const` conversion operator to one type are numbered as
  [overloads](#overloads---and-identifiers-ending-in-digits) are: `to_uint32_t`
  and `to_uint32_t1`.
* A method the class declares under the same name keeps it, and the conversion
  operator takes the next free number: `to_double1` beside a `to_double()`.

Each binding's doc comment says which conversion operator it calls, such as
``C++: conversion operator `operator double() const`.``

Directives name a conversion operator by its C++ name, the target type spelled
as the declaration spells it or as the type a typedef names, spaced in any
way (see [the allowlist](allowlist.md)): `throws!("Sloth::operator double")`, and
`throws!("Length::operator uint32_t")` or `throws!("Length::operator unsigned
int")` for an `operator uint32_t()`. A using-declaration naming a base's
conversion operator, `using Base::operator uint32_t;`, binds it on the deriving
class as `to_uint32_t`.

An `explicit` conversion operator is bound like any other. A virtual one
dispatches to the override. The result comes back as any method's does: a
class by value as something to put in a `UniquePtr` with
`.within_unique_ptr()`, a `std::string` as a `UniquePtr<CxxString>`, a
reference as a reference borrowing from the receiver and a pointer as a raw
pointer. The binding calls the conversion operator itself, so a conversion
operator to the class's own base, which C++ never uses for a conversion, is
called all the same.

The generated code carries a note where a conversion operator is not bound:

* under the name its binding would have had, for one autocxx cannot bind - one
  returning an rvalue reference, one declared `volatile` or `&&`, or one
  converting to a type autocxx cannot represent, such as `long double`, a
  pointer to function or a type with a `__restrict` below its top level -
  saying why;
* under `conversion_operator`, for a deleted one;
* on a class deriving from the class which declares it, under the name it has
  on that class. A derived class does not get its bases' conversion operators
  unless a using-declaration names them. A `const` one is reachable through the
  derived class's `AsRef` impl for the base.

A private or protected conversion operator, a conversion operator template and
a conversion operator of a class template are neither bound nor noted; a pure
virtual private or protected one still makes its class abstract. A Rust
subclass cannot override a virtual conversion operator. On an [`instantiable!`](cpp_types.md#generic-templated-types)
instantiation of a class template with no type parameter, a conversion
operator is left out with a note.

## Call operators

A public call operator is bound as a method called `call`:

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"
#include <cstdint>
class Adder {
public:
    Adder() : total(0) {}
    uint32_t operator()(uint32_t a, uint32_t b) const { return a + b; }
    uint32_t operator()(uint32_t a) { total += a; return total; }
private:
    uint32_t total;
};
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("Adder")
}

fn main() {
    let mut adder = ffi::Adder::new().within_unique_ptr();
    assert_eq!(adder.call(2, 3), 5);
    assert_eq!(adder.pin_mut().call1(4), 4);
}
}
)
```

Several call operators of one class are numbered as
[overloads](#overloads---and-identifiers-ending-in-digits) are: `call`, `call1`
and so on, each binding's doc comment saying which one it calls, such as
``C++: overload `operator()(uint32_t, uint32_t) const`.`` A method called
`call` keeps that name where the class declares it, inherits it from a public
base or brings it in with a using-declaration. The call operators then take the
numbered names after it.

The binding takes the receiver as any method does: by `&self` for a `const`
call operator and by `Pin<&mut Self>` otherwise. Parameters and the result are
converted as any method's are, and a call operator with default arguments
gets [shorter forms](#default-parameters) such as `call_omit1`. A C++23 static call operator is bound as an associated function. A
virtual call operator dispatches to the override, and a pure virtual one makes
its class abstract. A class deriving from one which declares a call operator
gets it too, unless it declares one of its own, and `using Base::operator();`
brings the base's in beside the deriving class's own. `throws!` names a call
operator by its C++ name: `throws!("Adder::operator()")`.

The generated code carries a note where a call operator is not bound:

* under the name its binding would have had, for one autocxx cannot bind - one
  declared `volatile` or `&&`, one taking a C++23 explicit object parameter or
  a variadic one - saying why;
* under `call_operator`, for a deleted one.

A private or protected call operator, a call operator template (which is what a
generic lambda has) and a call operator of a class template are neither bound
nor noted, nor is the call operator of a lambda; a pure virtual private or
protected one still makes its class abstract. A Rust subclass cannot
override a virtual call operator. On an [`instantiable!`](cpp_types.md#generic-templated-types) instantiation of a class
template with no type parameter, a call operator is bound as on a class.

## Comparison operators

A public comparison operator is bound as a method named for its comparison:
`operator==` is `operator_eq`, `operator!=` is `operator_ne`, `operator<` is
`operator_lt`, `operator<=` is `operator_le`, `operator>` is `operator_gt` and
`operator>=` is `operator_ge`.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"
#include <cstdint>
class Version {
public:
    Version(uint32_t value) : v(value) {}
    bool operator==(const Version& o) const { return v == o.v; }
    bool operator<(const Version& o) const { return v < o.v; }
    friend bool operator!=(const Version& a, const Version& b) { return a.v != b.v; }
private:
    uint32_t v;
};
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("Version")
}

impl PartialEq for ffi::Version {
    fn eq(&self, other: &Self) -> bool {
        self.operator_eq(other)
    }
}

fn main() {
    let a = ffi::Version::new(1).within_unique_ptr();
    let b = ffi::Version::new(2).within_unique_ptr();
    assert!(a.operator_lt(&b));
    assert!(a.operator_ne(&b));
    assert!(*a != *b);
}
}
)
```

No trait is implemented for you: a class may compare in ways `PartialEq` and
`PartialOrd` do not describe. An implementation autocxx made would also collide
with your own. The three lines above are all it takes where the class's
`operator==` is the equality you want.

A comparison operator declared outside the class - a friend, a hidden friend
defined inside the class or a function at namespace scope - is bound as a
method of the class its first parameter is, by `const` reference or by value,
where that class is generated. Each binding calls exactly the declaration it is named for: a
member, or a function C++ also declares at namespace scope, through a pointer
of its own type. A hidden friend has no name to take a pointer to, so its
binding compares the two operands with the operator expression, `a != b`, as
C++ code does. It is bound only where that expression is certain to call it:

* the class of its first parameter declares it, so argument-dependent lookup
  finds it there;
* that class declares no conversion function, which would let the built-in
  comparisons of the converted value compete with it;
* C++ declares no other operator of its kind over the class, or as a member of
  a base.

A comparison operator whose first parameter is anything else is not bound. Nor
is one declared `consteval`, which only a constant expression may call.

An operand a comparison operator takes by value - the class itself, another
class, a POD or a `std::string` - is taken by reference in its binding, as
one taken by `const` reference is: `bool operator==(Version o) const` and
`friend bool operator<(Version a, Version b)` are `a.operator_eq(&b)` and
`a.operator_lt(&b)`. When the binding is called, C++ copies the argument into
the parameter with the class's copy constructor, and a first operand taken by
value is copied from the object the method is called on.

Several comparison operators of one kind in one class, such as `operator==`
taking the class beside one taking an integer, are numbered as
[overloads](#overloads---and-identifiers-ending-in-digits) are: `operator_eq`,
`operator_eq1` and so on, the class's own operators before those declared
outside it, each binding's doc comment saying which one it calls.
The binding takes the receiver as any method does: by `&self` for a `const`
operator and by `Pin<&mut Self>` otherwise. The result need not be `bool`. A
defaulted operator, C++20's `bool operator==(const T&) const = default;`, is
bound too, unless C++ defines it as deleted, as it does where a member has no
such comparison. Only the operators C++ declares are bound: C++20 also rewrites `a !=
b` from `operator==` and `a < b` from `operator<=>`, which autocxx does not.
`throws!` names a comparison operator by its C++ name:
`throws!("Version::operator<")`.

The generated code carries a note where a comparison operator is not bound:

* under the name its binding would have had, for one autocxx cannot bind - a
  deleted or unavailable one, a `consteval` one, one declared `volatile`, one
  returning a reference beside a parameter taken by reference, one taking its
  first operand by rvalue reference, one taking by value a class with no
  public copy constructor, an abstract class, a class whose destructor is not
  public or an instantiation of a class template, whose copy constructor is
  not known, or a hidden friend autocxx cannot be certain to call - saying
  why;
* under the next free numbered name, for one whose name a method the class
  declares already has: a C++ method called `operator_eq` keeps its name;
* under `operator_cmp`, for `operator<=>`, which autocxx does not bind.

A binding refers to the operator it calls, as every binding refers to its
function. To leave out one C++ declares and never defines, name it in
`block_functions!` as you would any function:
`block_functions!("Version::operator<")`.

A private or protected comparison operator, a comparison operator template and
a comparison operator of a class template are neither bound nor noted. A Rust
subclass cannot override a virtual comparison operator. On an [`instantiable!`](cpp_types.md#generic-templated-types)
instantiation of a class template with no type parameter, a comparison operator
is bound as on a class.

## Other operators

The other overloadable operators are bound as methods named after them, as the
comparison operators are:

| C++ | Rust |
|---|---|
| `a + b`, `a - b`, `a * b`, `a / b`, `a % b` | `operator_add`, `operator_sub`, `operator_mul`, `operator_div`, `operator_rem` |
| `a & b`, `a \| b`, `a ^ b`, `a << b`, `a >> b` | `operator_bitand`, `operator_bitor`, `operator_bitxor`, `operator_shl`, `operator_shr` |
| `a = b` | `operator_assign` |
| `a += b` and the other compound assignments | `operator_add_assign`, `operator_bitor_assign` and so on |
| `-a`, `+a`, `!a`, `~a`, `*a` | `operator_neg`, `operator_pos`, `operator_not`, `operator_compl`, `operator_deref` |
| `++a`, `--a` | `operator_inc`, `operator_dec` |
| `a++`, `a--` | `operator_post_inc`, `operator_post_dec` |
| `a[i]` | `operator_index` |

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"
#include <cstdint>
#include <ostream>
#include <sstream>
#include <string>
class Money {
public:
    explicit Money(int64_t cents) : c(cents) {}
    int64_t cents() const { return c; }
    Money operator+(const Money& o) const { return Money(c + o.c); }
    Money& operator+=(const Money& o) { c += o.c; return *this; }
    Money operator-() const { return Money(-c); }
    friend Money operator*(int64_t k, const Money& m) { return Money(k * m.c); }
    friend std::ostream& operator<<(std::ostream& os, const Money& m) {
        return os << m.c / 100 << '.' << (m.c % 100) / 10 << m.c % 10;
    }
private:
    int64_t c;
};
class Text {
public:
    Text() {}
    Text(const Text&) = delete;
    std::ostream& stream() { return out; }
    std::string str() const { return out.str(); }
private:
    std::ostringstream out;
};
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("Money")
    generate!("Text")
}

fn main() {
    let price = ffi::Money::new(250).within_unique_ptr();
    let mut total = price.operator_add(&price).within_unique_ptr();
    total.pin_mut().operator_add_assign(&price);
    assert_eq!(total.cents(), 750);
    assert_eq!(price.operator_neg().within_unique_ptr().cents(), -250);
    assert_eq!(price.operator_rmul(4).within_unique_ptr().cents(), 1000);
    let mut text = ffi::Text::new().within_unique_ptr();
    total.write_to(text.pin_mut().stream());
    assert_eq!(text.str().to_str().expect("utf-8"), "7.50");
}
}
)
```

As with comparisons, no trait is implemented for you; an `impl Add` or
`impl Display` calling these methods is yours to write where the operator means
what the trait does.

`operator_assign` is bound for each `operator=` the class declares, on a POD
type as on any other, and runs the C++ operator where a Rust assignment of a
POD value would copy its bytes. It returns what the operator returns, as the
compound assignments do.

The postfix `operator++(int)` and `operator--(int)` take no `int`: their
bindings pass C++ the `0` that tells them from the prefix forms. A
reference an operator returns beside several references it takes borrows
from all of them, since C++ does not say which it points into: the result
outlives none of the operands. A mutable reference borrows from the operands
taken by mutable reference alone, as `v += w` returns `v` and `out << v`
returns `out`. A directive [names the one](references_etc.md#saying-which-parameter-a-returned-reference-borrows-from)
where that is too strict, by the name C++ gives the operand, the one the
method is called on included.

An operator declared outside the class - a friend, a hidden friend or a
function at namespace scope - is a method of the class its first operand is,
where that class is generated. One whose first operand is not a generated class
is a method of its second operand's class under a reflected name: `2 * m`,
`operator*(int, const Money&)`, is `m.operator_rmul(2)`, and so on for each
binary operator, `operator_radd` to `operator_rshr`. `operator<<` and
`operator>>` taking a standard stream first are `write_to` and `read_from`,
methods of the class written or read, taking the stream. Calls follow the rules
for comparison operators: a function C++ also declares at namespace scope is
called through a pointer of its own type, and a hidden friend through the
operator expression, only where the class it is a method of declares it and
C++ declares no other operator of its kind over the same operand types.

Several operators of one kind are numbered as comparison operators are, the
class's own first: `operator_add`, `operator_add1`. A unary and a binary `-`
are different operators, `operator_neg` and `operator_sub`. The members a base
declares are bound on a derived class as its other methods are. `throws!` names
an operator by its C++ name: `throws!("Money::operator/")`, or
`throws!("operator-")` for one at namespace scope.

The generated code carries a note under the name a binding would have had, for
an operator autocxx does not bind:

* `operator->`, `operator->*`, unary `operator&`, `operator,`, `operator&&`,
  `operator||` and `operator co_await`, which change what the expression means
  rather than computing a value, and the allocation functions `operator new`
  and `operator delete`;
* a literal operator, such as `operator""_km`, or an operator template, one
  declared in a namespace noted on the first class or enumeration among its
  operands;
* an operator over enumerations and no generated class, noted on the
  enumeration: its Rust type may be an `enum`, which a value the operator
  returns, flags combined, need not be one of;
* a `consteval` one;
* one taking the class it would be a method of by value, where that class
  cannot be copied, or by rvalue reference;
* a hidden friend which only the operands of another class find, or which
  another declaration of the same operator over the same types competes with;
* a compound assignment whose first operand is no class, which has no
  reflected form;
* an `operator=` declared `= default`, which C++ defines as deleted where a
  member or base cannot be assigned, or declared by a class template.

An operator a class template declares, as a member or as a friend, is bound on
an [`instantiable!`](cpp_types.md#generic-templated-types) instantiation of it
as the template's other members are, where its signature names no template
parameter other than the class itself, which stands for the instantiation:
`Vec2 operator+(const Vec2&) const` on `Vec2<uint8_t>` takes and returns that
instantiation. A member is bound on a class deriving from the instantiation
too. A friend follows the rules above for an operator declared outside a class,
except that it is called by name, `operator+(a, b)`, which finds it by
argument-dependent lookup and finds no member of its operator, and is checked
to return what the class template declares: an explicit specialization
declaring it with another return type fails to build, while one declaring
other operand types is called as C++ calls it with the binding's operands. A
friend operator template, and a friend taking the instantiation by value as
the operand the method is called on, are noted: nothing autocxx is told says
whether an instantiation can be copied. A private or protected
operator is neither bound nor noted. A Rust subclass cannot override a virtual
operator.

## Member function templates

```cpp
class Sloth {
public:
    template<typename T> void hang_from(T branch);
};
```

Calling `hang_from` means choosing what `T` is, and nothing autocxx generates
can say so: a `cxx::bridge` names C++ functions, and the function you want here
does not exist until something names the arguments which would instantiate it.
There is no turbofish for a C++ template. So no bindings are generated for a
member function template. The rest of the type is unaffected, and the generated
code carries an explanation where the method would have been - which is the
point of this, because such a member used to be simply missing, with nothing in
the bindings to say it had ever been declared.

To call one, give C++ a name for the instantiation you want and bind that:

```cpp
inline void hang_from_branch(Sloth& sloth, Branch branch) {
    sloth.hang_from(branch);
}
```

An explicit specialization written in the header is not enough on its own: C++
does provide a callable function that way, but libclang reports it outside the
class rather than as a member of it, so autocxx does not reach it. The wrapper
is the reliable route.

The same applies to the member functions of a class template, which are
described under [generic types](cpp_types.md#generic-templated-types):
those *are* bound for an instantiation you declare `instantiable!`, and a member
function template among them is the one kind which is not.
