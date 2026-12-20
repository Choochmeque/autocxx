<!-- description: How autocxx names C++ items in Rust: namespaces as modules, anonymous namespaces, nested types, overloaded functions and names ending in an underscore. -->

# Naming

## Namespaces

The C++ namespace structure is reflected in mods within the generated
ffi mod. Types and functions of the same name in different namespaces stay
apart, each in the mod of its own namespace.

A C++ namespace named `std` becomes `ffi::std`, which appears as soon as a
bound signature mentions a type such as `std::ostream`. After `use ffi::*;` a
plain `use std::...` is then ambiguous: write `::std::...` for Rust's own, or
import the items you need by name.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"
void generations::hey_boomer() {}
void submarines::hey_boomer() {}",
"
namespace generations {
  void hey_boomer();
}
namespace submarines {
  void hey_boomer();
}
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("submarines::hey_boomer")
    generate!("generations::hey_boomer")
}

fn main() {
    ffi::generations::hey_boomer(); // insults your elders and betters
    ffi::submarines::hey_boomer(); // launches missiles
}
}
)
```

A namespace named after a Rust keyword gets a trailing underscore on the
Rust side: C++'s `namespace loop` is the mod `ffi::loop_`. Directives name
it the same way, as `generate!("loop_::f")` or `generate_ns!("loop_")`.
This includes the keywords Rust cannot write as raw identifiers, such as
`self` and `crate`. The generated C++ still calls the namespace `loop`.
`iterable!` is the exception: it names the range as C++ spells it,
`iterable!("loop::Inventory")`, because C++ is what is asked about it.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"
uint32_t loop::spin(uint32_t times) { return times * 2; }",
"
#include <cstdint>
namespace loop {
  uint32_t spin(uint32_t times);
}
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("loop_::spin")
}

fn main() {
    assert_eq!(ffi::loop_::spin(2), 4);
}
}
)
```

A name a `using` brings into a namespace from elsewhere has nothing generated
under it: `using a::T;` in `namespace b`, `using namespace a;` there or
`using enum a::E;`. Name the item where it is declared instead, as
`generate!("a::T")`. A directive naming `b::T` fails with an error which says
which item that is, or which enumeration an enumerator comes from.

## Anonymous namespaces

autocxx does not bind a type declared in an anonymous namespace, whether that
namespace is at the top level, inside a named namespace or inside another
anonymous one, nor a type in a named namespace inside an anonymous one. Nor
does it bind anything which names such a type: a function, a method or a data
member's accessor which takes or returns one by value, by reference or through
a pointer. A template argument naming one counts too, at any depth, in the
standard library's templates such as `std::vector<A>`, `std::map<int, A>` or
`std::function<int(const A&)>` and in the header's own such as `Wrap<A*>`.

Each of those appears in the bindings as an item whose documentation names
the type that stopped it. The rest of the header binds as usual, so a class
holding one, deriving from one or with a method taking one keeps its other
members. A `generate!` naming such a function fails with the same reason, as
does a `generate_pod!` for a struct holding such a type. A `generate!` naming
the type itself reports that nothing was generated.

A typedef in an anonymous namespace to a type autocxx binds works like any
other typedef, a template argument included. Functions and variables in an
anonymous namespace are not bound either: bindgen puts them in a module named
after an internal id, `_bindgen_mod_id_<n>`, which changes as the header does
and which no directive can name.

To use such a type from Rust, move it into a named namespace. Where the header
cannot change, write a wrapper in C++ which takes and returns only types
autocxx binds:

```cpp
namespace {
struct Reading { int celsius; };
inline Reading sample() { return Reading{21}; }
}

// Bound: its signature names nothing from the anonymous namespace.
inline int sample_celsius() { return sample().celsius; }
```

## Nested types

There is support for generating bindings of nested types, with some
restrictions. Currently the C++ type `A::B` will be given the Rust name
`A_B` in the same module as its enclosing namespace.
Where that namespace also declares a type `A_B`, that one keeps the name
and the nested type is numbered, `A_B1`, saying why in its documentation.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"
struct Turkey {
    struct Duck {
        struct Hen {
            int wings;
        };
    };
};
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate_pod!("Turkey_Duck_Hen")
}

fn main() {
    let _turducken = ffi::Turkey_Duck_Hen::new().within_box();
}
}
)
```

A type, typedef, `using` alias or enum declared in a class may be a template
argument of what a function takes or returns, such as
`std::reverse_iterator<Mol::iterator>`, whether or not it is generated itself.
A typedef or alias declared `private` or `protected` cannot be.

## Overloads

See [the chapter on C++ functions](cpp_functions.md).

## Names ending in an underscore

A class, a method, a free function, a field or a namespace whose C++ name
ends in an underscore keeps that name in Rust: `Range_` is `ffi::Range_`, its
constructor is `ffi::Range_::new()` and a method `size_()` is called as
`size_()`.

A C++ name which is a Rust keyword gets a trailing underscore instead, so a
method `type()` is called as `type_()`. Where a member, a free function or a
variable C++ really calls `type_` sits beside it, that one keeps `type_`
whichever of the two the header declares first. The keyword's takes the next
free numbered name, `type_1`, or one after every overload of `type_` where
there are several. A directive may name such an item as C++ does:
`generate!("type")` reaches the item C++ calls `type` whatever Rust calls it.

A variable, constant or function numbered away from the name it asked for
says why in its documentation, beside its C++ name, and so do a data member's
accessor numbered away from a method's name, a type made for a template
instantiation named otherwise because a class holds its name, and the note
left for a function hidden by a type. Overloads say which overload they are
instead.

Where two overloads of a member ending in an underscore take the same number
of arguments, the first one the header declares is numbered after the others: `bar_(uint32_t)`, `bar_(uint64_t)` and `bar_(uint16_t)` are
`bar_2`, `bar_` and `bar_1`. The same goes for the constructors of a class
whose name ends in one.
