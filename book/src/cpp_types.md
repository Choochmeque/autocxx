<!-- description: How autocxx binds C++ structs, classes and enums: POD and non-POD types, construction, templates and concrete!, std::array, std::pair and smart pointers. -->

# C++ structs, enums and classes

If you add a C++ struct, class or enum to the [allowlist](allowlist.md), Rust bindings will be generated to that type and to any methods it has.
Even if you don't add it to the allowlist, the type may be generated if it's required by some other function - but in this case
all its methods won't be generated.

Rust and C++ differ in an important way:

* In Rust, the compiler is free to pick up some data and move it to somewhere else (in a `memcpy` sense). The object is none the wiser.
* In C++, once created, an object stays where it is, until or unless it has its "move constructor" invoked.

This makes a big difference: C++ objects can have self-referential pointers, and any such pointer would be invalidated by Rust doing
a memcpy. Such self-referential pointers are common - even some implementations of `std::string` do it.

## POD and non-POD

When asking `autocxx` to generate bindings for a type, then, you have to make a choice.

* *This C++ type is trivial*. It has no destructor or move constructor (or they're trivial), and thus Rust is free to move it around the stack as it wishes. `autocxx` calls these types POD ("plain old data"). Alternatively,
* *This C++ type has a non-trivial destructor or move constructor, so we can't allow Rust to move this around*. `autocxx` calls these types non-POD.

POD types are nicer:

* You can just use them as regular Rust types.
* You get direct field access.
* No funny business.

Non-POD types are awkward:

* You can't just _have_ one as a Rust variable. Normally you hold them in a [`cxx::UniquePtr`](https://docs.rs/cxx/latest/cxx/struct.UniquePtr.html), though there are other options.
* Fields are read through generated accessors rather than directly. `autocxx` gives every public
  data member a method of the same name: a `b` field is read with `obj.b()`. A field Rust could
  hold by value comes back by value, anything else comes back as a reference borrowed from the
  object, and an array or reference member gets a documented refusal instead of an accessor.
  See [setting fields](#setting-fields-of-a-non-pod-type) for writing one.
* You can't even have a `&mut` reference to one, because then you might be able to use [`std::mem::swap`](https://doc.rust-lang.org/stable/std/mem/fn.swap.html) or similar. You can have a `Pin<&mut>` reference, which is more fiddly.
* You can't send one to another thread, or share one between threads: they're neither `Send` nor `Sync`, because `autocxx` can't know whether your C++ type tolerates that. See [thread safety](safety.md#thread-safety) if you know that yours does.

By default, `autocxx` generates non-POD types. You can request a POD type using [`generate_pod!`](https://docs.rs/autocxx/latest/autocxx/macro.generate_pod.html). Don't worry: you can't mess this up. If the C++ type doesn't in fact comply with the requirements for a POD type, your build will fail thanks to some static assertions generated in the C++. (If you're _really_ sure your type is freely relocatable, because you implemented the move constructor and destructor and you promise they're trivial, you can override these assertions using the C++ trait `IsRelocatable` per the instructions in [cxx.h](https://github.com/dtolnay/cxx/blob/master/include/cxx.h)).

See [the chapter on storage](storage.md) for lots more detail on how you can hold onto non-POD types.

A function pointer field of a POD type is an `Option<unsafe extern "C" fn(..)>`,
except where calling through it from Rust would be wrong at the machine level,
where it is an `autocxx::UnboundFunctionPointer` of the same size; see
[function pointers](rust_calls.md#function-pointers).

A POD type is neither `Clone` nor `Copy` unless you ask for it.
[`derive!("Point", "Clone")`](#extra-derives) gives it a `Clone` that clones
each field: the same copy C++ makes of a type whose copy constructor is
trivial. That `Clone` does not call the type's own C++ copy constructor and
`derive!` does not check whether C++ allows copying at all. To copy through
the C++ copy constructor instead, use `CopyNew`, which `autocxx` implements
for a type with an accessible copy constructor taking a `const` reference. A
`Clone` can be built on it (with `moveit!` in scope from `autocxx::prelude`):

```rust,ignore
impl Clone for ffi::Ticket {
    fn clone(&self) -> Self {
        moveit! { let copy = autocxx::moveit::new::copy(self); }
        autocxx::moveit::MoveRef::into_inner(std::pin::Pin::into_inner(copy))
    }
}
```

### Setting fields of a non-POD type

A public data member of scalar, enumeration or pointer type also gets a setter,
`set_` and the member's name, which takes the object as `Pin<&mut Self>` and
assigns the member in C++:

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"#include <cstdint>
#include <string>
struct Bob {
    Bob() : name(\"bob\"), count(1) {}
    std::string name;
    uint32_t count;
};
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("Bob")
}

fn main() {
    let mut bob = ffi::Bob::new().within_unique_ptr();
    bob.pin_mut().set_count(5);
    assert_eq!(bob.count(), 5);
}
}
)
```

A pointer member's setter is `unsafe`, as every function taking a raw pointer
is. A `volatile` member is written by a volatile store in C++.

There is no setter for a `const` member, a reference, an array, a bitfield, a
`std::nullptr_t`, a function pointer or a member of class type,
`std::string` included: assigning a class calls its assignment operator, which
C++ may have deleted. A class deriving from another gets no setters for the
base's members; reach them through the base, as you reach their getters. A
static data member's setter is an associated function of the class instead; see
[static data members](other_features.md#static-data-members).

Where the class already has something called `set_<name>` - a member function
of its own or of a base, whatever its access, or another member whose getter
has that name - that keeps the name and the member gets no setter. A class
template instantiation among the bases counts as a base here. Where a base has
bases `autocxx` does not see, such as those a class template gives its
instantiations, one of them may declare the name, and the member gets no
setter either. So does a
member whose setter would take a name the numbering of
[overloads](cpp_functions.md#overloads---and-identifiers-ending-in-digits) may
give: a member `x1` gets no setter beside a member function `set_x`, whose
second overload is `set_x1`. The getter's documentation says why.

## Construction

Constructing a POD object is simple: call its `new` associated function. [Bob's your uncle!](https://en.wikipedia.org/wiki/Bob%27s_your_uncle)

Multiple constructors (aka constructor overloading) follows the same [rules as other functions](cpp_functions.html#overloads---and-identifiers-ending-in-digits).

Constructing a non-POD object requires two steps.

* Call the `new` associated function in the same way. This will give you something implementing [`autocxx::moveit::New`](https://docs.rs/autocxx/latest/autocxx/moveit/new/trait.New.html)/
* Use this to make the object on the heap or stack, in any of the following ways:

| Where you want to create it | How to create it | What you get | Example |
| --------------------------- | ---------------- | ------------ | ------- |
| C++ heap (*recommended for simplicity*) | [`Within.within_unique_ptr()`](https://docs.rs/autocxx/latest/autocxx/trait.Within.html) or [`UniquePtr::emplace`](https://docs.rs/autocxx/latest/autocxx/moveit/new/trait.Emplace.html#method.emplace) | [`cxx::UniquePtr<T>`](https://docs.rs/cxx/latest/cxx/struct.UniquePtr.html) | `let mut obj = ffi::Goldfish::new().within_unique_ptr()` or `let mut obj = UniquePtr::emplace(ffi::Goldfish::new())` |
| Rust heap | [`Within.within_box()`](https://docs.rs/autocxx/latest/autocxx/trait.Within.html) or [`Box::emplace`](https://docs.rs/autocxx/latest/autocxx/moveit/new/trait.Emplace.html#method.emplace) | `Pin<Box<T>>` | `let mut obj = ffi::Goldfish::new().within_box()` or `let mut obj = Box::emplace(ffi::Goldfish::new())` |
| Rust stack | [`moveit` macro](https://docs.rs/autocxx/latest/autocxx/moveit/macro.moveit.html) | `Pin<MoveRef<T>>` | `moveit! { let mut obj = ffi::Goldfish::new() }` |

For heap construction, the prefix (`emplace`) and postfix (`.within_...`) forms are exactly identical. Choose whichever suits your needs best.

Rust's own [`std::pin::pin!`](https://doc.rust-lang.org/std/pin/macro.pin.html) macro is *not* a substitute for `moveit!` here, even though both produce a pinned stack value. `pin!` pins a value you already own; `autocxx::moveit::New::new` only ever writes into a place you hand it, and there's no way to obtain a non-POD object as a plain Rust value to hand to `pin!` in the first place - that's precisely the point of non-POD types. Writing `std::pin::pin!(ffi::Goldfish::new())` compiles, but pins the `New` recipe itself rather than a `Goldfish`, and the object never gets constructed.



### Should you construct on the Rust heap or the C++ heap?

Use `.within_unique_ptr()` to create objects on the C++ heap. This gives you a [`cxx::UniquePtr<T>`](https://docs.rs/cxx/latest/cxx/struct.UniquePtr.html) which works well with other autocxx and cxx APIs.

There is a small disadvantage - [`cxx::UniquePtr<T>`](https://docs.rs/cxx/latest/cxx/struct.UniquePtr.html) is able to store `NULL` values. Therefore, each time you use the resulting object, there is an `unwrap()` (explicit or implicit). If this bothers you, use the `Box` option instead which can never be `NULL`.

### Construction sounds complicated. Do you have a code example?

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"void A::set(uint32_t val) { a = val; }
uint32_t A::get() const { return a; }",
"#include <stdint.h>
#include <string>
struct A {
    A() {}
    void set(uint32_t val);
    uint32_t get() const;
    uint32_t a;
};
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("A")
}

fn main() {
    moveit! {
        let mut stack_obj = ffi::A::new();
    }
    stack_obj.as_mut().set(42);
    assert_eq!(stack_obj.get(), 42);

    let mut heap_obj = ffi::A::new().within_unique_ptr();
    heap_obj.pin_mut().set(42);
    assert_eq!(heap_obj.get(), 42);

    let mut another_heap_obj = ffi::A::new().within_box();
    another_heap_obj.as_mut().set(42);
    assert_eq!(another_heap_obj.get(), 42);
}
}
)
```

### Layout checks

Building an object on the Rust heap or the Rust stack means Rust allocates the space and C++
constructs the object in it, so the two have to agree on how big the object is and how it is
aligned. `autocxx` takes both numbers from clang when it reads your headers, and checks them twice
at build time for every class it generates. An [abstract class](#abstract-types) gets only the
first check, because Rust never stores one.

* The generated C++ has a `static_assert` on `sizeof` and `alignof`. It fails when your C++ compiler
  lays the class out differently from the clang which read the header. The two read the same
  declarations, so they were told different things about them: a different `-std`, a `-D` one of
  them did not get, another target or another standard library. Give `autocxx` the flags your
  compiler has, with
  [`Builder::extra_clang_args`](https://docs.rs/autocxx-engine/latest/autocxx_engine/struct.Builder.html#method.extra_clang_args);
  [the chapter on building](building.md) has the details.
* The generated Rust has the same check against the Rust type. It fails when `autocxx` wrote a Rust
  type of the wrong size or alignment, and the error names the class and both numbers:
  ``the Rust type autocxx generated for `Goldfish` is ... bytes and the C++ type is ...``. That is a
  bug in `autocxx`, not in your code. Please [report it](reporting_bugs.md) with the declaration of
  the class. Until it is fixed, [`block!`](https://docs.rs/autocxx/latest/autocxx/macro.block.html)
  keeps the class out of your bindings; functions which name a blocked class are not generated
  either.

A [POD type](#pod-and-non-pod) gets more, because Rust reads and writes its fields in place,
and a field Rust puts somewhere other than C++ does would read the wrong bytes with nothing to say so:

* The generated Rust holds each field to the offset clang measured for the member it holds, each base
  class to the offset of its field, and each bitfield's accessors to the bit clang put the member at.
  A failure names the class, the member and both offsets:
  ``the Rust type autocxx generated for `Goldfish` puts its field for `fins` at byte ... and the C++
  type puts the member at byte ...``. That too is a bug in `autocxx`; please report it, and use
  `generate!` rather than `generate_pod!` for the class until it is fixed.
* The generated C++ holds your compiler to the same offset for each public member, and checks that
  the declared type of each public bitfield is as wide and as signed as the Rust accessor reads it.
* The generated C++ checks that your compiler lays structs out by the same rules as the clang
  `autocxx` read your headers with, which covers the private members and bitfield positions C++
  cannot name. A flag which changes those rules, such as `-fpack-struct` or `-mms-bitfields`, has to
  be given to both: to the clang arguments `autocxx` gets and to the compiler building your C++.

A class whose layout has no Rust rendering at all - a second base class with data, a base class whose
tail padding holds the next member, a union member - is not made POD in the first place, and
`generate_pod!` says why.

## Enums

A C++ enum object may hold values no enumerator names - `FLAG_A | FLAG_B`
converted back to the enum type is ordinary C++ - so `autocxx` binds an enum
as a newtype over its underlying type, with an associated constant per
enumerator:

```rust,ignore
// enum class Colour : int { Red, Green };
#[repr(transparent)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Colour(pub i32);
impl Colour {
    pub const Red: Colour = Colour(0);
    pub const Green: Colour = Colour(1);
}
```

What you get:

* `ffi::Colour::Red` is a constant, not a variant. Constants compare with `==`
  and work as patterns, so a `match` works as long as it has a wildcard arm,
  which is reached by any value that is none of the enumerators:

  ```rust,ignore
  match colour {
      ffi::Colour::Red => "red",
      ffi::Colour::Green => "green",
      _ => "something else",
  }
  ```

* `.0` is the value as the fixed-width integer of the underlying type's width
  and signedness as the C++ compiler sees it: `i32` for `enum E : int`, `u8`
  for `enum E : unsigned char`. An enum over `bool` holds a `bool`, and one
  over `char16_t`, `char32_t`, `char8_t` or `wchar_t` holds `autocxx`'s
  wrapper of that type, such as `autocxx::c_char16_t`. An enum with no fixed
  underlying type gets whatever type the compiler picks, which differs between
  targets: MSVC picks `int`, while gcc and clang pick `unsigned int` for one
  whose enumerators are all non-negative. Name the underlying type in C++ if
  you intend to write `.0`'s type down.
* `ffi::Colour(7)` builds any value. C++ can hold every value of the underlying
  type in an enum with a fixed underlying type, which every `enum class` has.
  An enum without one holds only the values in the bit range its enumerators
  span, and passing it any other value is undefined behaviour in C++: that is
  yours to avoid.
* The enum is `Copy`, `Clone`, `PartialEq`, `Eq`, `Hash` and `Default` (the
  zero of its integer). [`derive!`](#extra-derives) adds more.
* It passes by value, is a field of a `generate_pod!` struct, a `std::array`
  element and the type of a variable. Containers, pairs, maps and `iterable!`
  hand out references to it like any other type held by value, and a value
  copied out of a map or a thrown exception is handed over as it is.
* The enumerators of an anonymous enum are constants of its integer type. One
  declared inside a class is named after the class: `LOW` in `struct A { enum {
  LOW }; }` is `ffi::A_LOW`. Each one is asked for by that name, as in
  `generate!("A_LOW")`: generating `A` does not bring them. One declared in a
  namespace keeps its own name in that namespace: `Y` in `namespace n { enum {
  Y }; }` is `ffi::n::Y`, asked for as `generate!("n::Y")`. One which hides a
  class of its name leaves the name to the class and is left out with a note.
* An enum declared inside a class template is not bound. Each specialization
  has an enum of its own: `S<int>::E` and `S<char>::E` are two types. `S::E`
  names none. So `generate!("S::E")` is an error saying why. A function naming
  `S<int>::E`, directly or through a typedef, is left out with a note.
  An instantiation made from a partial specialization has the enums that
  partial specialization declares. They are left out in the same way.
  So is a member enum explicitly specialized for one specialization,
  `template <> enum S<int>::E : int { .. };`, which has its own enumerators.
  Declare the enum outside the template to bind it.
* The type is generated in your crate, so you can give it methods and traits of
  your own with an `impl ffi::Colour` block.

[`enum_style!`](https://docs.rs/autocxx/latest/autocxx/macro.enum_style.html)
picks another representation for particular enums:

| Style | What you get | Good for |
| ----- | ------------ | -------- |
| `NewtypeEnum` | The newtype above. This is the default, so naming it changes nothing. | Values which may be arbitrary integers |
| `BitfieldEnum` | The same newtype, plus `|`, `&`, `|=` and `&=` | Flags |
| `RustifiedEnum` | A native Rust `enum` | Closed sets of values |
| `RustifiedNonExhaustiveEnum` | The same, marked `#[non_exhaustive]`, so your `match`es need a catch-all arm | Closed sets which C++ may extend later |

The directive takes the style first, then any number of enum names, and may be
repeated to give different styles to different enums:

```rust,ignore
enum_style!(BitfieldEnum, "FileFlags", "WindowFlags")
enum_style!(RustifiedEnum, "ErrorCode")
```

Name each enum exactly as you would in `generate!` - so a namespaced enum is
`ns::Thing`, and an enum nested inside a class is `Outer_Inner`, because that
is the name `bindgen` gives it. Asking for two different styles for the same
enum is an error, as is anything that isn't a plain name.

### Native Rust enums

`RustifiedEnum` makes the enum a Rust `enum`, which you can `match`
exhaustively and cast with `as`. In asking for it you promise that C++ only
ever stores one of the enumerators: a Rust `enum` holding any other value is
undefined behaviour. `autocxx` keeps the checks it can make. A value copied out
of a map or a thrown exception is checked against the enumerators, and a map
panics, naming the value, where it is none of them. No reference to one is
handed out of a container, pair, map or `iterable!`, and a struct holding one
gets no zero-filled `Default`.

### Enums which keep the checks

Three kinds of newtype enum keep the checks a Rust enum has:

* an enum over `bool`, which holds only `false` and `true`;
* an enum another `include_cpp!` block generates, taken with
  `extern_cpp_type!`, whose values are checked against its enumerators when
  copied out, unless it is a `BitfieldEnum`: this block cannot see which type
  the other one made of it, so no reference to one is handed out either;
* an enum over `wchar_t`, whose width and signedness differ by target, which is
  not copied out of maps or exceptions, and no reference to which is handed
  out of a container.

A C++ variable named as an enum in the same scope is not bound: the newtype's
constructor holds that name in Rust.

### Upgrading from Rust enums

Before this version an enum was a native Rust `enum` by default. With the
newtype:

* `ffi::E::A` is a constant, not a variant, so `use ffi::E::*` no longer
  brings the enumerators into scope; name them as `E::A`.
* A `match` needs a wildcard arm, and an existing wildcard arm becomes
  reachable: it is where a value no enumerator names goes.
* `e as i32` becomes `e.0`, which is the fixed-width integer, `bool` or
  character wrapper described above.
* `Debug`, where you derive it, prints the value, as in `Colour(1)`, rather
  than an enumerator's name.
* Derives which assume a Rust `enum`, such as `num_enum::TryFromPrimitive`,
  need `RustifiedEnum`; a serde derive now (de)serializes the integer rather
  than a variant name.
* `Option<E>` is no longer the size of `E`: the newtype has no niche.
* Hashing and equality follow the integer. Ordering, where you derive it, does
  too.

To keep a native Rust `enum` for a particular enum, name it with
`enum_style!(RustifiedEnum, "E")`, and see [above](#native-rust-enums) for what
that promises.

### A bitfield enum

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"enum FileFlags : int {
    READ = 1 << 0,
    WRITE = 1 << 1,
    EXECUTE = 1 << 2,
};
inline bool is_writable(FileFlags flags) { return flags & FileFlags::WRITE; }
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    enum_style!(BitfieldEnum, "FileFlags")
    generate!("is_writable")
}

fn main() {
    let flags = ffi::FileFlags::READ | ffi::FileFlags::WRITE;
    assert!(ffi::is_writable(flags));
    assert!(!ffi::is_writable(ffi::FileFlags::READ));
}
}
)
```

## Extra derives

The Rust types `autocxx` generates carry only the derives it needs itself, so
by default you cannot print a generated struct or compare two of them. Use
[`derive!`](https://docs.rs/autocxx/latest/autocxx/macro.derive.html) to ask
for more:

```rust,ignore
derive!("Point", "Debug", "PartialEq")
```

Name the type exactly as you would in `generate!`, and write each trait as you
would inside `#[derive(..)]` - a path works too, so a derive macro from another
crate can be asked for as `"num_enum::TryFromPrimitive"`. It is then your job
to have that macro in scope, and to make sure the type can satisfy the trait:
`Clone` needs every field to be `Clone`, and so on. `autocxx` does not check,
so an impossible request comes back from `rustc` rather than from `autocxx`.

The trait goes onto the type `autocxx` re-exports, which means `derive!` works
for a `generate_pod!` type or an enum, and is refused for anything else -
everything else is an opaque type with no fields, precisely because Rust must
not look inside it, so there would be nothing for a derive to work from.
`Default` on a native Rust enum is refused too: nothing makes one enumerator of
a C++ enum the default, and a derived `Default` on an enum with no variant
marked `#[default]` does not compile. A newtype enum derives `Default` already,
as the zero of its integer, so asking for it again changes nothing.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"#include <cstdint>
struct Point {
    uint32_t x;
    uint32_t y;
};
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate_pod!("Point")
    derive!("Point", "Debug", "PartialEq")
}

fn main() {
    let a = ffi::Point { x: 1, y: 2 };
    let b = ffi::Point { x: 1, y: 2 };
    assert_eq!(a, b);
    assert_eq!(format!("{:?}", a), "Point { x: 1, y: 2 }");
}
}
)
```

## `std::array`

A `std::array<T, N>` crosses as a Rust `[T; N]`: `cxx` spells a Rust array as
`std::array<T, N>`, so what the bridge declares is the type the header was
written with, and there is no wrapper in between.

By value it crosses in either direction, as a copy. Behind a reference it
crosses as the array itself, `const std::array<T, N>&` arriving as `&[T; N]`
and `std::array<T, N>&` as `Pin<&mut [T; N]>` - the same spellings every other
C++ reference gets - so what C++ writes through one is what Rust reads back.
Returning a reference works the same way, with the lifetime taken from the
receiver as usual.

```cpp
uint32_t sum(const std::array<uint8_t, 4>& a);
void bump(std::array<uint8_t, 4>& a);
```

```rust,ignore
let a = [1u8, 2, 3, 4];
assert_eq!(ffi::sum(&a), 5);
let mut b = [10u8, 20, 30, 40];
ffi::bump(std::pin::Pin::new(&mut b));
assert_eq!(b, [11u8, 21, 31, 41]);
```

The element can be any type which crosses by value itself, and the rule is the
same by value and behind a reference:

* one of `cxx`'s own atoms - `uint8_t` or `int8_t`, a `float` or a `double`, a
  `bool`, a `char`;
* an integer whose width the platform chooses, such as `int` or `unsigned` and
  the typedefs to them, `uint32_t` and `size_t` among them. Those arrive as the
  matching `autocxx::c_*` newtype, so `std::array<uint32_t, 4>` is
  `[autocxx::c_uint; 4]`;
* a class or enum `autocxx` passes by value, which for a class means one
  `generate_pod!` accepts.

Three things do not cross:

* An element `autocxx` will not pass by value, which is a class it can hold
  only behind a pointer. An array of those is not a run of bytes to be moved
  whole.
* A reference to a C array - `const T (&)[N]` rather than `const
  std::array<T, N>&`. Both reach `autocxx` as `&[T; N]`, but they are different
  C++ types and `cxx` writes the `std::array` for either, so only the
  `std::array` is bound. An array parameter written without a reference is
  unaffected: C++ decays it to a pointer before `autocxx` sees it, and it is
  bound as that pointer.
* Either of them behind a pointer, whatever qualifies the array: `int (*)[3]`
  and `const int (*)[3]` are refused alike.

Each gets a refusal which says so. `std::array<T, 0>` gets one too: C++ gives
the empty array a size and Rust's `[T; 0]` has none, so they are not the same
object.

The pointer rule covers data members as well as signatures. A struct with a
field such as `const int (*rows)[3]` cannot be `generate_pod!`, and the
directive naming it fails the build. The `const` form of such a field used to
be accepted while the unqualified one was refused. `generate!` still binds the
struct, as an opaque type.

## `std::pair`

A `std::pair` autocxx binds has `first()` and `second()`. Each returns a shared
reference to that member of the pair, which borrows the pair:

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"#include <string>
#include <utility>
struct Item {
    explicit Item(int id) : id(id) {}
    int id;
};
inline int id_of(const Item& item) { return item.id; }
class Inventory {
public:
    Inventory() : best_{3, Item(7)} {}
    std::pair<int, Item> best() const { return best_; }
private:
    std::pair<int, Item> best_;
};
inline const std::pair<std::string, int>* named() {
    static const std::pair<std::string, int> p{std::string(\"ada\"), 4};
    return &p;
}
inline int total(const std::pair<int, Item>& p) { return p.first + p.second.id; }",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("Inventory")
    generate!("named")
    generate!("id_of")
    generate!("total")
}

fn main() {
    let inventory = ffi::Inventory::new().within_unique_ptr();
    let best = inventory.best();
    assert_eq!(best.first().0, 3);
    assert_eq!(ffi::id_of(best.second()).0, 7);
    assert_eq!(ffi::total(&best).0, 10);
    // SAFETY: points at a static which is never mutated.
    let named = unsafe { &*ffi::named() };
    assert_eq!(named.first().to_str().unwrap(), "ada");
    assert_eq!(named.second().0, 4);
}
}
)
```

A member arrives as an item of a range does, as [Items](iteration.md#items)
lists: a class autocxx binds, `std::string` as `cxx::CxxString`, `bool`, an
integer type, `float` or `double`. A member which is itself a `std::pair` or a
standard container arrives as that type, with its own accessors or operations.
A member's top-level `const` is dropped: `first()` of
`std::pair<const int, Item>` returns `&autocxx::c_int`. `std::pair<const int,
Item>` and `std::pair<int, Item>` stay two types all the same.

A pair is one Rust type however it is reached: by reference, in the
`cxx::UniquePtr` a by-value return arrives in, as an element of a standard
container or an item of an `iterable!` range, or through a typedef. It stays
the C++ object, so a pair Rust holds can be passed to a C++ function taking
one. Two exceptions:

* a pair with a `std::string` member which is the element of a standard
  container is a Rust type of its own beside the one a signature spelling
  `std::pair<std::string, Item>` gets. An item of the container cannot be
  passed to a function taking the other, though both have their accessors;
* a pair a `concrete!` directive names by its text, as [Naming an
  instantiation](#naming-an-instantiation-concrete) lists, gets `first()` and
  `second()` only where a signature reaches it as well.

An accessor is left out, never refused, where it cannot be generated. The pair
stays as usable as it was and its documentation says what is missing and why:

* a member which is an enum that [keeps the checks](#enums-which-keep-the-checks)
  (a native Rust enum, one over `bool` or `wchar_t`, or one imported from
  another block), a pointer, an array, a character type or `volatile` costs
  the pair that member's accessor alone: `std::pair<int, Colour>` with a
  native Rust `Colour` keeps `first()`. A typedef is seen through: a member whose type is
  `using Register = volatile int;` is `volatile`;
* so does a member class nothing else in the block binds, or a class or
  instantiation the member needs in turn. Name a class in `generate!` or take
  it from another block with `extern_cpp_type!`. Name an instantiation in
  `concrete!`;
* both accessors are left out where a member is a reference, only declared,
  abstract or has a destructor nothing outside it may call, typedefs again
  seen through. The pair keeps
  working by reference and pointer as before;
* both are left out under `safety!(unsafe_references_wrapped)`;
* a pair whose binding already has a method of that name keeps that method.

An accessor needs the C++ definition of the pair. A header which names a pair
only by pointer, over a type whose instantiation does not compile, builds
without that definition. With the accessors generated the build fails
instead, with the compiler's error for that instantiation.

`first()` and `second()` are methods of the generated type itself. A method of
either name you add to a pair type in an `impl` block of your own no longer
compiles beside them and has to go. One from a trait of your own still
compiles but is no longer the one a call reaches.

## Forward declarations

A type which is incomplete in the C++ headers (i.e. represented only by a forward
declaration) can't be held in a `UniquePtr` within Rust (because Rust can't know
if it has a destructor that will need to be called if the object is dropped.)
Naturally, such an object can't be passed by value either; it can still be
referenced in Rust references.

## Generic (templated) types

If you're using one of the generic types which is supported natively by cxx,
e.g. `std::unique_ptr`, it should work as you expect. For other generic types,
we synthesize a concrete Rust type, corresponding to a C++ typedef, for each
concrete instantiation of the type. Such generated types are always opaque, so
by default that's enough to pass them
between return types and parameters of other functions within [`cxx::UniquePtr`](https://docs.rs/cxx/latest/cxx/struct.UniquePtr.html)s
but not really enough to do anything else with these types yet[^templated].

[^templated]: Future improvements tracked [here](https://github.com/google/autocxx/issues/349)

An
[`instantiable!`](https://docs.rs/autocxx/latest/autocxx/macro.instantiable.html)
directive naming one of them goes further: it gives the instantiation a `new()`,
unless its class template declares other constructors and no default one or
declares the default one deleted or not public, and binds the member functions
its class template declares, so that an
`ffi::Boba` can be made and asked to do things. `bindgen` tells `autocxx`
nothing at all about a specialization, so that directive is you vouching for
what it generates and your C++ compiler is the arbiter; see its documentation
for what is claimed and for the members it cannot reach. Each member is called
through a pointer typed with the member as the class template declares it, so
an instantiation which declares one otherwise - an explicit specialization, or
one where a constraint leaves only another member of that name - fails the
C++ build rather than converting the value or calling the other member. A
member which names the class template itself takes or returns the
instantiation: inside `template <class T> class Boba`, `Boba` and `Boba<T>`
mean the instantiation the member is called on, so `bool same(const Boba&)
const` is bound as `same(&self, other: &ffi::Boba)`. Under a non-type template
parameter, as in `template <int N> class Point`, only the plain `Point` counts;
a member naming `Point<N>` or `Point<N + 1>` is left out with a note. A
conversion operator is bound as on a class, `operator bool` as `to_bool`, unless
it converts to a template parameter. The class template's static data members
are bound on the instantiation too; see
[static data members](other_features.md#static-data-members). A class
deriving from the instantiation gets its member functions and the constructor
too;
see
[inherited member functions](#inherited-member-functions). Otherwise,
to make these types more useful, you might have to add extra C++ functions to
extract data or otherwise deal with them.

If you already use `instantiable!`, note what it now does beyond the
instantiation itself: the instantiation gets the static data members of its
class template, and a class deriving from an instantiation it names gets the
member functions bound on the instantiation and, where the rules for inherited
members allow, `new()`. The class gets no member the instantiation does not
have bound, so your C++ build compiles the same member bodies as before. A
method of that name which your own Rust `impl` block gives the class now
clashes with the generated one.

An instantiation with `begin` and `end` can also be walked from Rust: see
[Iterating C++ ranges](iteration.md).

An alias template names the type it stands for with the arguments put in.
With `template <class T> using Id = T;`, `Id<Point>` is a `Point` in a
signature. One naming no class is that type with its typedefs looked
through: `Id<int32_t>` is an `int`, an `autocxx::c_int`, as C++ resolves it.

### Naming an instantiation: `concrete!`

autocxx names each instantiation it binds after its C++ spelling:
`Tea<Tapioca>` is `ffi::Tea_Tapioca_AutocxxConcrete`. A reference among the
arguments is written out and the name ends differently, so `std::pair<A&, B&>`
is `ffi::std_pair_A_ref_B_ref_AutocxxConcreteRef` and no name an
instantiation without one gets is taken. A pointer is written out the same
way: `Tea<Tapioca*>` is `ffi::Tea_Tapioca_ptr_AutocxxConcretePtr`, and
`std::pair<A&, B*>` is `ffi::std_pair_A_ref_B_ptr_AutocxxConcreteRefPtr`.
Pointers and references inside a function type's parameters are not written
out. A
[`concrete!`](https://docs.rs/autocxx/latest/autocxx/macro.concrete.html)
directive gives one instantiation a name of your choosing:

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"#include <string>
struct Tapioca {
  std::string yuck;
};
template<typename Floaters>
struct Tea {
  Tea() : floaters(nullptr) {}
  Floaters* floaters;
};
inline Tea<Tapioca> prepare() {
  Tea<Tapioca> mixture;
  // prepare...
  return mixture;
}
inline void drink(const Tea<Tapioca>&) {}
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("prepare")
    generate!("drink")
    concrete!("Tea<Tapioca>", Boba)
}

fn main() {
    let nicer_than_it_sounds: cxx::UniquePtr<ffi::Boba> = ffi::prepare();
    ffi::drink(&nicer_than_it_sounds);
}
}
)
```

The directive names a C++ type, not a spelling of one. autocxx asks clang
which type the text names, so every signature using that type gets `ffi::Boba`
however the header spells it: through a typedef of an argument, with default
arguments written out or left off, `uint32_t` where the directive says
`unsigned int`. The text may be a typedef of the instantiation, through any
number of typedefs. The text has to be a type C++ can name at global scope after
the headers the block includes; one which is not fails the block with an error
naming the directive.

The type keeps everything autocxx generates for that instantiation under the
new name. A standard container iterates and has `len()`; a set or map has its
lookups; a map has its whole surface, `new()` included; a `std::pair` has
`first()` and `second()`. What autocxx generates beside the type follows the
name: the iterator of `concrete!("std::set<Item>", ItemSet)` is
`ffi::ItemSet_autocxx_iterator`. The type is generated even where no signature
uses it, and so may be owned: it gets its `UniquePtr` support, a standard
container's included.

Other instantiations of the same template keep the names autocxx gives them.

A directive whose text autocxx cannot read argument by argument names its text
instead, as every `concrete!` did before: the C++ typedef is that text, and a
signature gets the type only where it spells it the same way. That is a class
nested in an instantiation, such as `Outer<int>::Inner`; an instantiation with
a non-type or template template argument or a parameter pack; one with an
argument the headers only declare, or declare inside a class or a function;
one with an argument of a kind autocxx does not tell from
others, such as a reference, a function type, `wchar_t`, `long double` or
anything `volatile`; and a type autocxx binds as a `cxx` type, such as
`std::vector<int>`, or through a [`smart_pointer!`](#your-own-smart-pointers)
template. A directive naming one
over an argument the headers only declare still gets its `UniquePtr` support,
which the C++ compiler refuses if destroying the type needs the argument
complete. An instantiation with a non-type or template template argument, such
as `concrete!("Buffer<16>", Buf16)`, is generated under the chosen name and
can be owned, but a signature using it stays unbound: bindgen cannot name such
an instantiation in a signature. `instantiable!` gives such a type `new()`
and the member functions of its class template whose signatures do not depend
on a template parameter, such as `int32_t size() const`; one which does, such
as `Buffer<N> twice() const`, is left out with a note. Its call, comparison,
conversion and other operators are bound as on a class, as `call`,
`operator_eq`, `to_bool`, `operator_add` and the like. bindgen reports no
member function of a class template with a template template parameter, so an
instantiation of one gets none, and its documentation says so.

These are refused, each with an error naming the directive:

* two directives naming one type, whatever their texts;
* a name the headers this block includes give a class, an enum, a typedef of
  another type, a function, a variable or a namespace at global scope. A
  typedef of the very type by the chosen name satisfies the directive
  instead: the type takes the typedef's place under that name, and a
  `#[cxx::bridge]` of your own or another block imports it by it;
* for a type autocxx generates an iterator beside, a name whose iterator,
  `<name>_autocxx_iterator` or `<name>_autocxx_get_all_iterator`, is a name
  the headers or another directive use;
* an instantiation written through an alias template autocxx cannot see
  through.

Naming a `std::pair` gives it `first()` and `second()` where it had none
before, when no signature reached it. Those are methods of the type itself, so
a call such as `pair.first()` reaches them before a method of the same name
from a trait of your own; the trait's still compiles, and is reached by its
path: `MyTrait::first(&pair)`.

What other directives take for such a type:

* `instantiable!` takes the directive's text or the chosen name. Another
  spelling of the type names nothing. On a standard container or a map it
  asks for the container's own `new()`, and is refused where that is left
  out (see [Changing a container](iteration.md#changing-a-container)). It is
  refused, with an error naming the directive, for any other instantiation
  autocxx names by all of its arguments, which it reaches only by reference:
  an instantiation of a class template with a type parameter no data member
  uses, which bindgen drops, is one;
* `iterable!` takes the C++ spelling or the chosen name;
* `block!` and `movable!` take C++ names only: `block!` a template's or a
  class's, `movable!` a map's mapped class, which an instantiation is not;
* `exclude_impls!` and `exclude_utilities!` apply to the whole block.

### In several `include_cpp!` blocks

Name an instantiation with `concrete!` in one block and import it into the
others with `extern_cpp_opaque_type!`, giving the instantiation as C++ spells
it and the Rust path of the named type:

```rust,ignore
include_cpp! {
    #include "store.h"
    safety!(unsafe_ffi)
    generate!("Item")
    concrete!("std::set<Item>", ItemSet)
    generate!("make_set")
}
include_cpp! {
    #include "store.h"
    name!(ffi2)
    safety!(unsafe_ffi)
    extern_cpp_type!("Item", crate::ffi::Item)
    extern_cpp_opaque_type!("std::set<Item>", crate::ffi::ItemSet)
    generate!("set_size") // takes a const std::set<Item, std::less<Item>>&
}
```

The text names a C++ type, as `concrete!`'s does, so it need not be spelled as
the defining block spells it. Every use of that type in the importing block is
`ffi::ItemSet`, however the header spells it: in a signature, through a typedef
of an instantiation, as a member of a `std::pair` the block binds, or as the
mapped map of a map it binds. The last segment of the Rust path is the name the
importing block declares the type by, a C++ typedef of the instantiation, so it
has to be the name the defining block's directive chose. That holds where the
defining block's name is a header's typedef too: beside
`typedef Interval<int> IntInterval;` and a defining block's
`concrete!("Interval<int>", IntInterval)`, import it with
`extern_cpp_opaque_type!("Interval<int>", crate::ffi::IntInterval)`, and the
header's `IntInterval` is that type in the importing block as well.

Only the instantiation's text does this. A directive naming a typedef,
`extern_cpp_type!("IntInterval", ...)`, imports what it always did: the
typedef's own spelling is the imported type, and every other spelling of the
instantiation stays the block's own type, with its own methods. Beside a
`concrete!("Interval<int>", Own)` in the same block, the typedef is the
imported type and every other spelling is `Own`: two Rust types, each for
its own spellings.

The importing block makes nothing of the type: no methods, no iterator, no
smart-pointer support. What the type can do is what the defining block gave
it, and nothing else: its iteration, lookups, map methods, pair accessors and
its ownership support. A function of the importing block returning the type by
value constructs it straight into a `UniquePtr`, as
`std::unique_ptr<T>(new T(f()))`, which needs the defining block's
`UniquePtr` support. From C++17 that moves nothing; before C++17 the type
still needs an accessible copy or move constructor, though the compiler may
elide the call. Where that block made none, under
`exclude_impls!`, the importing block fails to compile with an error that the
type is not a `UniquePtrTarget`, pointing at the defining block's declaration
of it.

The directive asserts that both blocks see the same C++ type, compiled
compatibly: the same definitions, the same macros, the same ABI. autocxx checks,
through `cxx`, that the importing block names the type as the defining block
does, but it cannot check its layout. Two blocks compiled against different
definitions of the type, or one with libstdc++'s old `std::string` ABI and one
with the new, are undefined behavior rather than an error.

`extern_cpp_type!` takes an instantiation the same way, with what it promises
for any type: a Rust type of your own, laid out as the C++ type is, which
by-value returns are constructed into. That suits a `#[repr(C)]` struct of your
own for a trivial instantiation, such as `fx_Vec2<double>`. An instantiation
another block names is opaque and zero-sized in Rust, so where a function of
the importing block returns one by value, `extern_cpp_type!` of it fails to
compile with a message pointing to `extern_cpp_opaque_type!`.

These are refused, each with an error naming the directive:

* text which is not a type C++ can name at global scope after the headers the
  block includes;
* an instantiation autocxx cannot identify by its template and arguments: what
  `concrete!` would name by its text, a type autocxx binds as a `cxx` type such
  as `std::vector<int>`, and an instantiation written through an alias
  template;
* a `concrete!` directive and an import naming one type by its text, or two
  imports naming one type by their texts;
* a name a `concrete!` directive of the block gives another type, a name the
  headers give anything but a typedef of the type, and a name autocxx gives
  the iterator beside a type a `concrete!` directive of the block names.

What cannot be imported this way:

* an instantiation the defining block does not name with `concrete!`: the name
  autocxx generates for one, such as `Interval_int_AutocxxConcrete`, is not the
  name its bridge declares it by, so the importing block fails to compile with
  a type mismatch on `ExternType::Id`;
* an instantiation by a typedef's name, or by a name the importing block's
  headers do not declare: give the instantiation's text instead.

In the importing block, a typedef of a standard container which bindgen writes
without its arguments, such as `using Items = std::set<Item>;`, is a type of
its own, not the import.

Several blocks may also each bind the same instantiation without naming it,
by value, by reference or in a `UniquePtr`. So may they each bind the same
holder: a `std::unique_ptr`, `std::shared_ptr` or `std::weak_ptr` of a `const`
type, a `std::vector` of pointers or a
[`smart_pointer!`](#your-own-smart-pointers) template. Each block names its own
copy of the type's `UniquePtr`, `SharedPtr` and `WeakPtr` support and of a
holder's helpers, so the crate links. Each block also declares a Rust type of
its own: `ffi::IntRange` and `ffi2::IntRange` are distinct types for one C++
type. Blocks with identical contents, `name!` included, still name their copies
alike and collide; that can only happen in two modules or two crates.

Write a `concrete!` directive in one block only: the same `concrete!` in two
blocks defines the type's support twice, which GNU ld, lld and the MSVC linker
reject. A class is the same: generate it in one block and import it into the
others with `extern_cpp_type!`. When two blocks of one build both generate such
a type, the build fails with an error naming the type, the blocks and the
import; [Large codebases](large_codebase.md#one-type-or-function-in-several-blocks)
says which blocks one build compares. [Maps](maps.md#two-include_cpp-blocks)
says what a map over an imported class keeps.

A `#[cxx::bridge]` of your own names a `concrete!` type the same way:
`type Boba = crate::ffi::Boba;`.

### Templates bindgen writes without some of their parameters

bindgen writes a class template instantiation with only the template
parameters it found used. For a template where it drops some, autocxx names a
specialization by every one of its arguments instead. That covers standard
containers such as `std::set`, `std::multiset`, `std::list`,
`std::forward_list`, `std::deque` and `std::unordered_set` as well as a
template of your own with a parameter nothing in its definition uses. It also
covers a template bindgen does write whose argument, at any depth, is such an
instantiation: `Range<std::set<Item>>`.

Such a type is opaque. A function or method may take or return one by
reference or through a pointer, so you can borrow one from C++ and hand it
back to C++. A data member of one is the same type, so its accessor hands back
what such a function takes, and a base class of one is named by every
argument in the notes on the class deriving from it. A member written through
an alias template which reorders the arguments of what it aliases is the
specialization the alias names. A standard container among these iterates
and has `len` and `is_empty` with no directive, as
[Standard containers](iteration.md#standard-containers) lists. A set or
multimap over a `bool`, integer or `std::string` key also has `contains`, and
`count` and `get_all` where it may hold a key more than once, as
[Looking up a key](iteration.md#looking-up-a-key) describes. Through
`Pin<&mut>` these containers also change, as
[Changing a container](iteration.md#changing-a-container) describes. Walk any other
with [`iterable!`](iteration.md). Every spelling of one
specialization is one Rust type: `std::set<Item>`, `std::set<Item,
std::less<Item>>` and a spelling through an alias template.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"#include <cstdint>
#include <set>
struct Item {
    explicit Item(int v) : value(v) {}
    bool operator<(const Item& other) const { return value < other.value; }
    int value;
};
class Catalogue {
public:
    Catalogue() : featured_{Item(7), Item(3)} {}
    const std::set<Item>& featured() const { return featured_; }
private:
    std::set<Item> featured_;
};
inline uint32_t count(const std::set<Item>& items) {
    return static_cast<uint32_t>(items.size());
}",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("Catalogue")
    generate!("count")
}

fn main() {
    let catalogue = ffi::Catalogue::new().within_unique_ptr();
    assert_eq!(ffi::count(catalogue.featured()), 2);
}
}
)
```

A function returning one by value hands it to Rust in a
[`cxx::UniquePtr`](https://docs.rs/cxx/latest/cxx/struct.UniquePtr.html),
which destroys it when dropped. A `std::unique_ptr` or `std::shared_ptr` of
one in a signature is bound as well. The `std::unique_ptr` is filled with
`new T(...)` from the returned value, which moves it. A type which can be
neither moved nor copied is constructed in place only from C++17, so with an
earlier standard such a return does not compile. A type whose destructor the
generated code may not call fails the C++ build with a message naming the
function. One specialization owned in several `include_cpp!` blocks gets
`UniquePtr` support of its own in each, as does a `std::unique_ptr`,
`std::shared_ptr` or `std::weak_ptr` of a `const` one.

Which standard library templates take this route depends on the standard
library: a template may drop a parameter in libc++ and keep it in libstdc++ or
the MSVC standard library. `std::optional<Item>` is bound by reference either
way.

A typedef in your header keeps the Rust type it always had.
`using ItemSet = std::set<Item>;` is `ffi::ItemSet`, while a signature spelling
`std::set<Item>` gets another Rust type for the same C++ type, so a reference
to one is not accepted where the other is expected. Where a header uses both, a
C++ function converting one to the other bridges them:

```cpp
inline const ItemSet& as_item_set(const std::set<Item>& items) { return items; }
```

Iteration named for one of the two in `iterable!` is not on the other. The
directly spelled container iterates with no directive; the typedef only once
named in `iterable!`.
(`std::map` and `std::unordered_map` are different: their typedefs are Rust
aliases of the one type. See [Maps](maps.md).)

A typedef whose template arguments hold, at any depth, a template bindgen
writes with none of its arguments is a Rust alias of the type the direct
spelling gets. With libstdc++, `std::ostream` is one: bindgen writes
`std::basic_ostream<char, std::char_traits<char>>` with a bare
`std::char_traits`.

A type autocxx binds its own way keeps that route however it is spelled:
`std::vector<int, std::allocator<int>>` is a `CxxVector`. In a function's
parameters and return type `std::basic_string<char>` is `std::string`, a
`CxxString`, with or without its default arguments written out, and
`std::basic_string_view<char>` is `std::string_view`. A field spelled
`std::basic_string<char>` gets no accessor, and one spelled
`std::basic_string_view<char>` also costs its class the constructors autocxx
would otherwise generate.

These are refused, with an error saying why:

* taking one by value or returning one by `const` value, which could only be
  copied into its `UniquePtr`. Take it by `const` reference instead, or reach
  the function through a C++ function of your own which takes it by reference
  and passes it on;
* an argument clang cannot spell: a protected or private member class, an
  incomplete class, a non-type argument or a function type. Every argument
  has to be a builtin type, a pointer to a complete type or a complete class
  or enum declared public in a namespace or in a class which is not a
  template;
* an instantiation holding a template bindgen writes with none of its
  arguments where autocxx cannot name it by all of them: with libstdc++,
  `std::wostream`, as no specialization is named by a `wchar_t` argument;
* a template among the arguments, at any depth, which a use of its own would
  be refused for: one `block!` names, one named by a Rust keyword or
  `std::function`;
* a member template of a class;
* a partial specialization the header instantiates, which bindgen gives only
  an opaque blob;
* an instantiation of a template a `smart_pointer!` directive names, which
  keeps the route that directive gives it.

### Types bindgen cannot name

Where `bindgen` cannot name a C++ type it writes an opaque blob of bytes of
the same size and alignment instead. That is enough for a field, but in a
signature it would compile and be the wrong function, so `autocxx` leaves out
any function or method whose signature reaches such a type, and the note in
its place says so. These are the types it happens to:

* an instantiation of a class template with a non-type parameter, such as
  `Buffer<16>`. `concrete!` binds the type itself and `instantiable!` beside
  it the member functions whose signatures do not depend on a template
  parameter, but no other signature reaches it. A C++ function of your own can
  do what the signature would have done;
* a type C++ reaches only through a `using` declaration `bindgen` could not
  follow. It follows one written at namespace scope for a type C++ declared;
  what is left is one written in a class, one whose target is not a declared
  type (an alias for a pointer, say) and a name several of them answer to.
  Spell the type in the header through the namespace which declares it;
* a pointer to a function or to a member function declared with a calling
  convention Rust has no ABI for, such as `preserve_most`. A C++ function of
  your own can take or return what calls through it;
* `std::function` with libstdc++ or libc++, outside the forms
  [callbacks](rust_calls.md#callbacks) describes.

## Your own smart pointers

A class template which holds a pointer to its argument - `scoped_refptr<T>`,
`intrusive_ptr<T>`, whatever your codebase calls its own - is one of those
opaque instantiations, and so by default there is no way to reach what it points
at. A
[`smart_pointer!`](https://docs.rs/autocxx/latest/autocxx/macro.smart_pointer.html)
directive naming the *template* says that it is a smart pointer, and every
instantiation of it then has a `get` method answering with a raw pointer to the
payload:

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"#include <cstdint>
struct Milk {
  uint32_t creaminess;
};
template<typename T>
class Jug {
public:
  Jug() : contents(nullptr) {}
  explicit Jug(T* contents) : contents(contents) {}
  Jug(Jug&& other) : contents(other.contents) { other.contents = nullptr; }
  ~Jug() { delete contents; }
  T* get() const { return contents; }
private:
  T* contents;
};
inline Jug<Milk> fetch() { return Jug<Milk>(new Milk{7}); }
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("fetch")
    generate_pod!("Milk")
    smart_pointer!("Jug")
}

fn main() {
    let jug = ffi::fetch();
    // Safe: `fetch` hands back a jug with milk in it, and the milk lives as
    // long as the jug does.
    let milk = unsafe { &*jug.get() };
    assert_eq!(milk.creaminess, 7);
}
}
)
```

The claim the directive makes is that `p.get()` on a `const` instantiation
yields a `T*`, and your C++ compiler is what checks it: the generated shim is
declared returning `T*` and calls `get()`, which does not compile if there is no
such member or if what it returns will not convert. `bindgen` reports the
members a class template declares, but not an inherited one, not a member
function template, and nothing whatsoever about a *specialization* - so autocxx
cannot tell a template with no `get` from one whose `get` it was not told about,
and does not refuse either. A directive which matches no instantiation *is* an
error, since the accessor you asked for would otherwise silently not be
there.

Under `safety!(unsafe_references_wrapped)` the accessor is an `unsafe fn`
answering with a `CppRef` instead of a raw pointer, since safe code may
dereference one of those.

`autocxx` never guesses. A class with a `get`, or one written to look exactly
like `std::unique_ptr`, is treated like any other template until you say
otherwise.

An instantiation which appears *only* as a template argument of something else -
`Carton<Jug<Milk>>` and nothing more - does not get the accessor, because
`autocxx` names such an argument without converting it.

What you can do with one of these is otherwise what you could always do with an
opaque instantiation: receive it from C++, hold it, hand it back, and drop it,
which destroys it in C++. `get` is the whole of what the directive adds - there
is no way to make one from Rust and no way to copy one - so a reference-counted
pointer can be moved from the Rust side but not shared from it.

## Implicit member functions

Most of the API of a C++ type is contained within the type, so `autocxx` can
understand what is available for Rust to call when that type is analyzed.
However, there is an important exception for the so-called special
member functions, which will be implicitly generated by the C++ compiler for
some types. `autocxx` makes use of these types of special members:
* Default constructor
* Destructor
* Copy constructor
* Move constructor

Explicitly declared versions of these special members are easy: `autocxx` knows
they exist and uses them.

`autocxx` currently uses its own analysis to determine when implicit versions of
these exist. This analysis tries to be conservative (avoid generating wrappers
that require the existence of C++ functions that don't exist), but sometimes
this goes wrong and understanding the details is necessary to get the correct
Rust wrappers generated.

In particular, determing whether an implicit version of any of these exists
requires analyzing the types of all bases and members. `autocxx` only analyzes
types when requested, because some may be un-analyzable. If the types of any
bases or members are not analyzed, `autocxx` will assume a public destructor
exists (in the absence of any other destructors), and avoid using any other
implicit special member functions. Notably this includes the default
constructor, so types with un-analyzed bases or members and no explicit
constructors will not get a `make_unique` or `new` generated. If `autocxx` isn't
generating a `make_unique` or `CopyNew` or `MoveNew` for a type which permits
the corresponding operations in C++, make sure the types of all bases and
members are analyzed or implement it explicitly.

A base or member which is an instantiation of a class template, such as
`Wrapper<int>`, is analyzed as that instantiation. `autocxx` runs the same
rules over the class template's bases and members, with the arguments in place
of the template's parameters, and over the constructors, destructor and
assignment operators the class template declares. A copy constructor of the
class template whose parameter `autocxx` cannot read is taken to be `T(T&)`,
which copies no `const` object. A base of the class template which names one of
its parameters, `B<T>`, is analyzed as the instantiation it becomes. This covers
an instantiation of the primary template only.

A constructor template counts as a constructor, so a class or class template
which declares one has no implicit default constructor. One whose parameters
all have defaults or are packs, as in `template <class... T> Widget(T&&...)`, is
itself a default constructor and gives `new()`, unless it is deleted. Where
something may constrain it, such as `std::enable_if_t`, a class still gets
`new()` for your C++ compiler to check. Nothing is claimed for an instantiation
of a class template.

C++ compiles what a class template provides only when something uses it. The
copy constructor `Wrapper(const Wrapper& o) : value(o.value) {}` is there for
`Wrapper<T>` whatever `T` is, and calling it is an error where `T` cannot be
copied. `autocxx` cannot tell beforehand, so a class with a base or member of
such a type does not get what would use:

* a constructor the class template writes out, not as `= default`
* a default member initializer which depends on a template parameter, other than
  `{}` or `nullptr` for a pointer, which only the default constructor uses.

Where the class template writes out its destructor, has a virtual member function
which is not pure or computes the `noexcept` of a defaulted constructor or
destructor, the class counts as holding something un-analyzed. You can write the
constructor out in the class itself, where your C++ compiler checks it.

C++ may also pick a constructor template such as `template <class U> Widget(U&&)`
ahead of `Widget(const Widget&)` for moving a `Widget`. Where that template is
deleted or private, nothing which would move a `Widget` through its copy
constructor gets `MoveNew`. Where `autocxx` cannot tell whether C++ picks it, a
class still gets the `MoveNew` for your C++ compiler to check and nothing is
claimed for an instantiation of a class template.

A class holding or deriving from `Widget` moves it by that template too, so it
gets no `MoveNew` unless the template is certain to take the `Widget` and is
deleted or private. C++ then deletes the class's own move constructor and moves
the class by its copy constructor.

These count as un-analyzed:

* An explicit or partial specialization. It declares members of its own, which
  `autocxx` does not see.
* An instantiation of a class template which has a constructor, the destructor or
  an `operator=` specialized for some arguments or declared with a `requires`
  clause. Its special members depend on the arguments.
* A class template with a base naming a parameter, where the base's class
  template has an explicit or partial specialization anywhere or `bindgen`
  writes the base without part of what its arguments say, as it writes
  `B<const T>` and `B<T *>` as `B<T>`.
* A class template with a member naming a parameter in the arguments of another
  class template, as `B<T>` does. A member of type `T`, a pointer, an array of
  `T` or a standard type such as `std::unique_ptr<T>` is analyzed.
* An instantiation whose class template `bindgen` could only write as bytes,
  which is any with a non-type parameter.
* An instantiation with an argument the header only declares. The constructors
  C++ writes for it destroy its members and that can need the argument
  complete.

A `std::vector` member can be copied where its element type can be: a pointer,
a `std::vector` whose own element can be copied, or a type whose copy
constructor `autocxx` found callable. C++ declares the vector's copy
constructor whatever the element, but calling it copies each element.

A member or base which declares a copy constructor and no move constructor is
moved by its copy constructor, so the class holding it still gets `MoveNew`. A
base's copy constructor serves where the derived class may call it, protected
included. A class whose defaulted move constructor C++ defines as deleted,
because a member or base cannot be moved, is moved by its copy constructor
too: overload resolution ignores such a move constructor. Neither counts
where the class being moved declares a constructor template which may take the
object ahead of its copy constructor: a class holding or deriving from one gets
no `MoveNew` through it.

A `const` member with a default member initializer (`const int x = 5;`)
keeps the default constructor which C++ would otherwise delete, and `autocxx`
binds it. So does a `const` member of a class type which gives itself a value
when default-initialized: one whose default constructor the C++ source
provides (`C() {}`, or `C();` defined elsewhere), or one whose members each
have an initializer or are of such a type and whose bases are such types
too. A class with nothing to give a value to, such as an empty one, does not
count, because compilers differ on it. A `const` member of a scalar type, or of a class whose implicit or
`= default` default constructor leaves a scalar member unset, deletes it.

A special member function declared `= default` which the C++ rules define as
deleted - a member or base has no accessible version of it, or the class has a
reference member with no initializer or a `const` member of the kind above -
is not bound; its
documentation stub says why. Clang's
[-Wdefaulted-function-deleted](https://clang.llvm.org/docs/DiagnosticsReference.html#wdefaulted-function-deleted)
flag (enabled by default) warns about such declarations too.

Where the target is MSVC, a class holding a base both as a virtual base and as
a base subobject of its own (`struct D : B, C {}` with `B : virtual A` and
`C : A`) gets no copy or move constructor unless it writes one out, not as
`= default`. The MSVC compiler rejects the ones it writes for such a class
(error C2594) where clang and GCC accept them. The class's documentation says
so. Where a class the headers declare has a virtual base, a class whose bases
reach a class `autocxx` cannot see past gets none either, since `autocxx`
cannot tell whether it holds that base twice: a blocked base, say, or one with
a base `bindgen` does not name. A class deriving from one or holding one by
value loses the copy and move constructors C++ would write for it too.

A member whose type bindgen cannot represent is one `autocxx` cannot see
inside. Which types those are depends on the standard library: with libc++
they include `std::istringstream` and `std::atomic<int>`. An instantiation of a
class template with a non-type parameter is one with any library. A
`std::atomic` is known whatever its argument: C++ never copies or moves one, so
a class holding one gets neither unless it writes a copy or move constructor of
its own. For any other such member `autocxx` assumes
it can be copied and moved, which is right for most standard containers but
not for a stream. The generated C++ asks the compiler before it copies or
moves the class, so where the assumption is wrong the build stops with a
message such as `autocxx assumed Stream is copyable, as it does when it cannot
see inside one of its members, and C++ says it is not`. For a copy or move
constructor C++ declares implicitly, the message names the directive which
removes it, here `block_constructors!("Stream")`. That directive withdraws
every special member C++ declares implicitly for the class: its default, copy
and move constructors and its destructor, as far as autocxx would otherwise
generate them. The message lists the ones this class loses. Constructors and a
destructor the header declares stay. Where the destructor was an implicit one,
a `Stream` held in a `Box` or on the stack is then never destroyed: keep one in
a `UniquePtr`. A copy constructor the header declares `= default` has no such
directive.
A class C++ cannot move at all also fails in the `std::vector` support `cxx`
generates for it.

A C++ type whose destructor is inaccessible - `private`, `protected`, or
`= delete`d, whether declared that way or made so by a base or member - is one
Rust could never destroy. `autocxx` therefore does not generate any way for
Rust to own one[^inaccessible-destructor]: no `new`, no `make_unique`, no
`CopyNew` or `MoveNew`. Its methods are still generated, so you can call them
through a reference or pointer that C++ hands you, which is how such types are
normally meant to be used. Asking for the constructor anyway gives a compile
error naming the reason. A function returning one by value, or taking one by
value, is left out with a note saying so: C++ destroys such a value where the
call is made, and the generated code may not. So is a Rust subclass's override
of such a virtual method, which leaves a non-pure one to the superclass and
refuses a `subclass!` whose superclass declares one pure virtual. A pair,
standard container or map holding by value a class whose destructor is
deleted is left out the same way where it is passed or returned by value; one
whose destructor is only private may be destroyed by a container it befriends,
so that is left to the C++ build.

A `std::vector<T>` Rust owns, which is what a function returning one by value
or a `std::unique_ptr<std::vector<T>>` hands over, needs `cxx`'s `CxxVector`
support for `T`. The C++ behind it moves elements into and out of the vector
and destroys them, so `autocxx` adds it for a class anyone may move and
destroy without calling a `[[deprecated]]` member. A class which declares no
move constructor counts as movable, as it does in C++, where its copy
constructor is a public `T(const T&)` written out, or one C++ declares
implicitly, which it deletes in a class declaring a move assignment operator.
So a class declaring a destructor or a copy assignment operator and no other
special member is movable where its bases and members can be copied. For any
other class
such a function is left out with a note saying why. An abstract class is the
exception: `cxx` gives it support of its own, which never moves an element.
Taking or returning the vector by reference asks nothing of `T` and is still
bound.

Many of the special members may be overloaded in C++. This generally means
adding `const` or `volatile` qualifiers or extra arguments with defaults.
`autocxx` avoids using any overloaded special members because choosing which
one to call from Rust gets tricky.

[^inaccessible-destructor]: Until this was fixed, such a type could be
constructed and put in a `Box` or on the stack, and its memory was then freed
without running any C++ destructor - leaking whatever resources the C++
implementation tracked. See
[here](https://github.com/google/autocxx/issues/829).

## Inherited member functions

C++ calls an inherited member on the object which inherits it - `derived.foo()`
- and `bindgen` reports nothing of the sort: a base class arrives as a field of
the derived class, and the base's members as functions over the base's own
type. So `autocxx` binds each public member of each public base a second time,
against the classes which inherit it, and the Rust method is where C++ puts it.

The call itself is made in C++, on the object cast to the base -
`static_cast<const Base&>(d).foo(args)`. That is what dispatches a virtual
member on the object's own dynamic type, what adjusts `this` for a base which
does not sit at the start of the derived class, and what makes the Rust method
call the member whose signature it was generated from rather than whatever the
deriving class might declare under the same name. Adding the base to your
`generate!` list is not needed for any of it - if you do, you also get the
base's own type and an `AsRef` upcast to it, and both routes work.

A base written through a typedef or an alias declaration, as in
`struct Derived : BaseAlias`, is the class the alias names. Everything below
holds for it as for that class. So do the upcast, `override_inherited!` and
the pure virtual methods a Rust subclass implements.

A class which holds a base more than once gets no upcast to it, since C++ finds
that conversion ambiguous.

A member is bound this way only where `autocxx` can say that
`derived.foo(args)` would have named it, so several shapes are left alone: a
name the deriving class declares itself, or one a class between it and the base
declares, since either hides the inherited member; a name two bases both
declare, which C++ calls ambiguous rather than choosing; a base reached over
anything but public inheritance, which is not a conversion a caller may make;
a base reached by more than one path, which is more than one base subobject
unless the paths meet at a virtual base, which C++ shares between them; a base
whose C++ name `bindgen` never reported, which the cast could not write; and a
name the base merges with a `using` declaration of its own, since `bindgen`
does not say which members that brings in. Static members are not imported, a
static call having no receiver to make it on, and neither are data members.

Two bases declaring a name are not ambiguous where one is a virtual base of the
other and the class holds it once, as at the bottom of a diamond where one side
overrides a method of the shared base. C++ finds the member of the side
declaring it again, and `autocxx` binds that one.

Some classes on the way up hide what lies past them. One is a base `autocxx`
does not bind, such as one a `block!` directive names: `autocxx` knows its
bases but not what it declares. Another is a class with a base `bindgen` does
not name, such as a class template instantiation. Where the way up passes
through one, `autocxx` cannot tell what C++ name lookup finds beyond it. A
member it would find only there is not bound. The class's documentation then
says it may leave out inherited members and names the class `autocxx` cannot
see past.

A blocked class is still a base of the classes deriving from it, with the
bases it has itself. A using-declaration naming a member of a class above it
binds that member as it would without the `block!` directive.

A name the base overloads, with other member functions or with a member
function template, is imported member by member. The call to each one
goes through a pointer to member whose type is that member's own signature -
`R (Base::*)(A, B) const` - so the Rust method reaches the declaration it was
generated from, whatever default arguments or overload resolution would have
chosen, and a virtual member still dispatches on the object's dynamic type. A
public instance member function is imported where `autocxx` can write its
signature exactly. Left out are static members, member function templates,
`volatile`, `&&`-qualified and variadic members, members `autocxx` cannot bind
on the base itself and members whose signature it cannot write exactly, such as
one returning a `const`-qualified value. Where anything is left out the
deriving class gets one note for the name, listing what and why; private and
deleted overloads are not listed, no caller being able to reach them. The
imports are numbered on the deriving class as its own overloads are, in the
order the base declares them, and a numbered import never takes a name that
any member of the deriving class or of a base it imports from already has in
C++. Each one's doc comment gives the C++ signature it binds:

```cpp
class Base {
public:
    uint32_t get(uint32_t a) const;
    uint32_t get(uint32_t a, uint32_t b = 0) const;
    void set(uint32_t a);
    void set(const std::string& s);
};
class Derived : public Base {};
```

```rust,ignore
let mut d = ffi::Derived::new().within_unique_ptr();
d.get(1); // get(uint32_t) const
d.get1(1, 0); // get(uint32_t, uint32_t) const
d.pin_mut().set(1); // set(uint32_t)
```

Three kinds of declaration hide an inherited member in C++ which `bindgen` does
not describe well enough for `autocxx` to notice: a member of an anonymous
union, an unnamed `enum`'s enumerators, and a member function template. Where a
class hides an inherited `foo` with one of those, `autocxx` binds `foo` anyway,
and the binding calls the base's member - the name reads as C++'s would not,
but it does what it says.

An `enum class`'s enumerators are members of the enumeration rather than of the
class the enum is nested in, so one named after an inherited member hides
nothing and the member is bound as usual.

A member a class re-exports with `using Base::foo;` is bound too, by a pass of
its own. That is how C++ reaches a member of a *private* base and how it widens
the access of a protected one, so its call is made on the object itself - there
being no cast to a private base to make. A chain of them, `using Mid::foo;`
naming a class which took `foo` by `using Base::foo;` itself, is followed to
`Base`, unless a class on the way declares a `foo` of its own beside it.

Where `Base` declares several members named `foo`, each is bound on the class
in its own right, numbered like the class's own overloads, so no call is left
to overload resolution; a form leaving out defaulted arguments calls by name
only where no other member could take that call. Over a public base reached
once, each is called through
a pointer to member typed with its exact signature and taken on the class
itself, which reaches the protected members the declaration makes public. Over
a private or protected base the member is called by name, so it is bound only
where no other declaration of `foo` in `Base` accepts its number of arguments
and no member function template of that name exists. Beside a `foo` the class
declares itself, a member of `Base` is bound only where it is public and no
own `foo` may hide it. What is left out is listed, with why, in one note on the
class, a member function template of the name included.

A static member function the declaration brings in is bound as one of the
class's own, `Derived::make(args)`, and the generated C++ calls it on the class
too. A static member needs no conversion to `Base`, so this works over a private
base and for one `Base` keeps protected. It is called by name where lookup in
the class finds it alone, and through a pointer typed with its declaration
where it is one of several members named `make`, static or not, beside the
class's own `make` or a member function template of the name. One an own
`make` may hide is left out with a note. A form leaving out defaulted arguments
calls it by name on the class where lookup there finds only `Base`'s members of
the name and no other of them takes that call.

A public using-declaration of a member type, `using Base::value_type;`, makes
the type a member of the class, and `autocxx` re-exports it under the name it
gives the class's own member types:

```rust,ignore
let v: ffi::Derived_value_type = 4; // the same type as ffi::Base_value_type
```

This works for a typedef, a nested class and an enumeration `Base` declares,
through a chain of using-declarations and for a class in a namespace or nested
in another. The member type is generated wherever the class is, whether or not
`Base` is. One `Base` only inherits is not re-exported, and a note says so.

One `Base` keeps protected or private, or declares in a class which is, is
public in the class all the same, and C++ code outside can name it only as
`Derived::value_type`. `autocxx` generates it as the class's own member type,
`ffi::Derived_value_type`, and never under `Base`'s name. What is declared in a
nested class goes with it, and the class's methods take and return it. Where
several classes make one such type public, the first one declared owns it and
the others re-export it. A class `Base` keeps protected and names only through
an alias the class makes public is generated under the alias's name. An alias
written with a type code outside still cannot name, such as a `const` alias of
such a class, is left out with a note.

A public using-declaration of a public or protected data member makes it a
public member of the class. A static one gets the associated constant
or the accessors it gets on its own class, as members of the class:
`Derived::count()` and `Derived::set_count()` read and write `Derived::count`.
One which is not static and not public in `Base` gets the accessors a public
member of a non-POD class gets, which read and write it on the class, on a POD
class too. (A public one is reached through the accessors of `Base`.) This works through a chain of
using-declarations and over a private base. A using-declaration in a protected
or private section binds nothing, as the class's own members there get no
accessors either.

An enumerator a public using-declaration names, `using Base::Red;`, is an
associated constant of the class, typed by its enumeration, and so is each
enumerator of the enumeration a public C++20 `using enum Colour;` names:

```rust,ignore
let c: ffi::Base_Colour = ffi::Derived::Red;
```

The enumeration is generated with the class. `using enum` finds it as C++ does,
in the class and its bases and then in the enclosing namespaces, through their
inline and unnamed namespaces, using-declarations and using-directives. One `Base` keeps
protected binds too: Rust code uses the constant without naming its type, as
C++ code outside the class does. An enumerator of an unnamed enumeration is
bound only as the constant `generate!("Base_Red")` asks for, and a `using enum`
naming its enumeration through a template specialization binds nothing; each
leaves a note.

A public using-declaration which binds nothing on the class leaves a note in its
place, a method named after what it names: one naming a member function
template or a bitfield, say. One naming a member of a class template's
instantiation is described with [instantiation bases](#instantiation-bases-and-using-declarations).

`using Base::Base;` gives the class the constructors it inherits, as C++ does:
each public constructor of `Base` taking arguments other than its copy and move
constructors, numbered after the class's own, whatever the access of the
using-declaration itself. A public constructor of `Base` taking no arguments is
inherited only where the class declares a constructor of its own, a copy or move
constructor included: otherwise C++ declares the class an implicit default
constructor, and that is the one used. One which C++ defines as deleted, as
`Base() = default;` is over a `const` member with no value, is not inherited.
That is C++17's rule. clang and GCC apply it at earlier standards too, but MSVC
does not, so for an MSVC target the default constructor is inherited only where
the headers are parsed as C++17 or later, and the generated C++ must then be
compiled at that standard as well. A class inherits what its base inherited in turn, and the base may be named
through an alias.

```cpp
struct Base {
    Base();
    explicit Base(uint32_t a);
};
struct Derived : public Base {
    using Base::Base;
};
```

```rust,ignore
let d = ffi::Derived::new().within_unique_ptr(); // the implicit Derived()
let e = ffi::Derived::new1(7).within_unique_ptr(); // Base(uint32_t)
```

An inherited constructor takes every argument, a defaulted one included, and is
called by constructing the class with them. So `autocxx` leaves one out where
that construction might pick something else: where the class declares a
constructor, of any access, which accepts as many arguments; where another
using-declaration in the class inherits one which does, deleted or inaccessible
ones and those its base inherited in turn included; where either of those is a
constructor template; and where its one parameter names the class or one of its
bases, directly or through a typedef. This is stricter than C++, which may still
pick the inherited one by its parameter types.

C++ initializes the rest of the class as its implicit default constructor
would. `autocxx` inherits nothing where it cannot establish that this works: a
const or lvalue reference member without a default member initializer, an
rvalue reference member, a member or other base it does not know to be
default-constructible, or a virtual base anywhere among the class's bases. Nor does it inherit from a base the class has
more than once, or from a class template instantiation, whose constructors it
does not bind. A public using-declaration which brings in none leaves a note
saying why. An abstract class gets none, as it gets none of its own, while a
`subclass!` of it gets each.

A class whose base is an instantiation of a class template, such as
`class B : public S<A>`, binds its own members and any constructor it writes
out in the C++ source. What it inherits from `S<A>` is bound only once an
[`instantiable!`](https://docs.rs/autocxx/latest/autocxx/macro.instantiable.html)
directive names that instantiation, through a `concrete!` name or a typedef:

```rust,ignore
include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("B")
    concrete!("S<A>", SA)
    instantiable!("SA")
}
```

`B` then gets the member functions the class template `S` declares, called
through a pointer to member typed with that declaration, so a member the
instantiation declares differently fails the C++ build rather than calling
something else. So does a member whose body does not compile for `A`: the
directive is your word that it does. A class deriving from `B` gets them too.
`B` also gets the `new()` C++ gives it implicitly or as `= default`, since the
directive vouches for a default constructor and a destructor of `S<A>`. It
vouches for no copy or move constructor, so `B` gets none.

A static member of `S` is bound as a static of `B` and called on `SA`. A member
naming `S` itself, `const S&` say, takes or returns `SA` on `B` as it does on
`SA`.

Left out, each with a note in its place: a member not bound on `SA` itself
(one `block_functions!` names there, say), a member whose
signature mentions the template's parameter, one `B` hides by declaring the
same name, one whose Rust name `B` already uses and, as for any base, a
conversion operator. So is a name two
instantiation bases of `B` both declare, which C++ finds ambiguous on `B`.
`B` gets nothing from an instantiation it holds more than once, whatever the
access or virtuality of the paths to each copy, nor from one it reaches only
through a virtual base. Nothing is bound from an
instantiation of a partial specialization or from an explicit specialization,
whose members need not be the ones the template declares. An explicit
instantiation, `template struct S<A>;`, has the template's members and binds as
any other.
Nor is anything bound from a standard library template. The members of a named base beside the instantiation
are still not bound on `B`.

The instantiation may have a non-type argument, as in `class P : public
Point<2>` with `concrete!("Point<2>", Point2)`. `autocxx` then knows the
instantiation only by the directive's text, which has to spell the base as C++
does once aliases are followed and default arguments filled in, spacing aside:
`Point< 2 >` names that base, while `Point<1 + 1>` or `Point<>` names none.

`throws!` designates an inherited member under the instantiation's names,
its typedefs included, and under `B`'s: `throws!("SA::f")` and
`throws!("B::f")` each make `B`'s `f` fallible.

Without the directive, nothing inherited from `S<A>` is bound. Nor is a
constructor which C++ declares for `B` implicitly or which is written
`= default`: `autocxx` cannot tell whether C++ provides one without
understanding the base. The generated type's documentation says so and names
the base where it can. Write the constructor out (`B() {}`) or make one through
a C++ factory function. Reach an inherited member through a C++ function which
takes the class.

### Instantiation bases and using-declarations

With the directive, a using-declaration in `B` naming the instantiation, as
`using S<A>::f;`, `using S::f;` through the injected class name or
`using SA::f;` through a typedef, changes nothing where it is public: `B` gets
`f` as it inherits it. One in a protected or private section gives `f` that access on
`B`, so `B` gets a note in its place, and a using-declaration of `f` naming
another base hides it. As in C++ lookup the class nearest `B` which declares
`f` decides, so a public using-declaration in `B` makes callable what a base
of `B` narrowed or hid.

Whatever else such a declaration names gets a note on `B` which spells the
instantiation as the header writes it and says why nothing is bound: a data
member, a member type, an enumerator or a member `S` keeps protected, a member
of an instantiation no `instantiable!` directive names and one reached over a
private or a virtual base. `using S<A>::S;` inherits no constructor, and says so.

The using-declarations a class template writes itself bind nothing on its
instantiations, whether they name a parameter, as `using T::f;` in
`template <class T> struct D : T`, a class, as `using Base::f;`, or an
instantiation which depends on a parameter, as `using S<T>::f;`. bindgen
reports nothing of what one names once the template is instantiated. Each
instantiation an `instantiable!` directive names gets a note for each of them,
a using-enum-declaration and inherited constructors included.

## Abstract types

`autocxx` does not allow instantiation of abstract types[^abstract] (aka types with pure virtual methods).

A class can inherit a pure virtual method through a base `autocxx` does not
read, such as one a `block!` directive names. It is abstract all the same:
where `autocxx` cannot read every base of a class, it asks the compiler whether
the class is abstract. A Rust subclass of such a class is refused, since
`autocxx` cannot see which pure virtual method the subclass would override.

An abstract type also needs a virtual destructor before `autocxx` offers Rust a
way to own one. No object of an abstract class exists, so every pointer to one
points at an object of some derived class; if the destructor is not virtual,
`delete`ing through that pointer runs the wrong one, which is undefined
behaviour and which clang reports as `-Wdelete-abstract-non-virtual-dtor` and
MSVC as C5205.

The C++ `cxx` generates for `UniquePtr<T>`, and for `SharedPtr<T>`'s
raw-pointer constructor, deletes through a `T*` exactly that way.
`CxxVector<T>` is a different case with the same outcome: no element of an
abstract type could ever be constructed, so nothing is there to delete, but the
destructor which would still gets instantiated and the compiler still reports
it. So for an abstract type with no virtual destructor `autocxx` adds none of
those, nor `WeakPtr<T>`, which destroys nothing itself but is of no use without
`SharedPtr<T>`. The generated type's documentation says so. As with an inaccessible destructor, the type and its
methods are still generated and can be used through a reference or pointer C++
hands you. Adding `virtual ~T();` to the C++ class is what makes it ownable.

What `autocxx` actually knows is that it *found* no virtual destructor. If the
class inherits one from a base you did not ask `autocxx` to generate, adding
that base to your `generate!` list is what lets `autocxx` see it.

Only the support `autocxx` adds of its own accord comes back. A C++ function
which itself names a `std::unique_ptr<T>` for such a `T` is still bound, and
`cxx` still generates the deleting glue for it, so such a header can still fail
to compile. Refusing those signatures with a diagnostic instead is a job for a
future release.

[^abstract]: `autocxx`'s determination of abstract types is a bit approximate and
[could be improved](https://github.com/google/autocxx/issues/774).