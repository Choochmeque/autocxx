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

A name a `using` brings into a namespace from elsewhere can be named there
too. Given `using a::T;` in `namespace b`, or `using namespace a;` there,
`generate!("b::T")` generates `a::T` and re-exports it as `ffi::b::T`. What
is found is what C++ finds for `b::T`: a name `b` declares itself comes
first, and a using-directive is followed on through the directives of the
namespace it nominates. Functions found in several namespaces are one
overload set, numbered as overloads are. A type found in two namespaces is
one C++ does not let `b::T` name, and the directive fails with an error
naming both. An enumerator `using enum a::E;` brings in is a constant of the
enumeration's type, `ffi::b::One`, equal to `ffi::a::E::One`. Where nothing
could be generated for what the name finds, the error says which item that
is.

## Anonymous namespaces

What an anonymous namespace declares is named in Rust as C++ names it, by the
enclosing scope: a struct `Reading` declared in a `namespace {}` inside
`namespace sensors` is `ffi::sensors::Reading`, and a directive names it
`sensors::Reading`. Types, functions, methods, constants, variables C++ cannot
assign and anything naming such a type bind as they would anywhere else,
template arguments, function pointers and callbacks included. Each C++ file
has a copy of what an anonymous namespace declares, and the bindings reach the
copy in the file autocxx generates, which includes the header.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"
namespace sensors {
namespace {
struct Reading { int celsius; };
constexpr int OFFSET = 2;
inline int adjusted(const Reading& r) { return r.celsius + OFFSET; }
}
}
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate_pod!("sensors::Reading")
    generate!("sensors::adjusted")
    generate!("sensors::OFFSET")
}

fn main() {
    let r = ffi::sensors::Reading { celsius: 19 };
    assert_eq!(ffi::sensors::adjusted(&r), autocxx::c_int(21));
    assert_eq!(ffi::sensors::OFFSET, 2);
}
}
)
```

Where the enclosing scope declares a name an anonymous namespace inside it
declares too, C++ finds the scope's own by that name, and so does Rust: that
declaration binds with a note naming the other, which is not bound, nor is
anything naming it, a class deriving from it included. This holds whether or
not a directive reaches the scope's declaration, and a class of the scope
hides a function or variable of the anonymous namespace as well. What a
namespace left out this way declares is listed as not bound. At the top level
the C++ autocxx generates writes such a name without qualification, which
finds both, so neither binds; a constant is the exception, as it is read in
Rust alone. A name two anonymous namespaces declare in one scope, one of them
through an inline namespace or nested in the other, binds from neither. Each
declaration left out has a note which says why.

A class or enum whose name a function, variable or enumerator of its scope
hides, `struct B` beside `enum E { B }`, binds and is written in the generated
C++ as `struct B`. So does a member class hidden by a data member, member
function or enumerator of its class, written `struct Outer::Node`, and a class
beside a using-declaration which brings in only a function. As a template
argument such a class is not bound, with a note: C++ would have to spell the
specialization `std::map<int, struct B>`.

These stay unbound, each with a note:

* a Rust closure for a `std::function` whose signature names such a type, and
  a Rust subclass's override of a virtual method which does. C++ calls either
  through a function naming the type, which has internal linkage and so has to
  be defined in each C++ file which calls it, while the Rust side's is defined
  in the one cxx generates;
* a `subclass!` of a class declared in an anonymous namespace, as the C++
  subclass autocxx generates is one class shared by the C++ files of the
  bindings, and each has a superclass of its own;
* a variable C++ may assign, as Rust could reach only the generated file's
  copy. See [variables](other_features.md#variables-and-constants).

An `extern_cpp_type!` naming a type a header of the block declares in an
anonymous namespace, or a specialization of such a template or with such an
argument, is an error: each C++ file has a type of its own by that name, so
the type the other block binds is not this one. Where the enclosing scope
declares a type of that name itself, that type is the one imported.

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

A nested class may be abstract, and may be the superclass of a Rust
subclass. The `subclass!` directive names it as C++ does,
`subclass!("A::B", MySub)`, and its traits are named after its Rust name:
`A_B_methods` and `A_B_supers`.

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
The identifier `_`, which C++ allows and Rust does not, is treated the same
way: an item or namespace C++ calls `_` is `__` in Rust, and
`generate!("n::_")` reaches it.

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
