# Naming

## Namespaces

The C++ namespace structure is reflected in mods within the generated
ffi mod. However, at present there is an internal limitation that
autocxx can't handle multiple types with the same identifier, even
if they're in different namespaces. This will be fixed in future.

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

## Nested types

There is support for generating bindings of nested types, with some
restrictions. Currently the C++ type `A::B` will be given the Rust name
`A_B` in the same module as its enclosing namespace.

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

## Overloads

See [the chapter on C++ functions](cpp_functions.md).

## Names ending in an underscore

A class, a method, a free function, a field or a namespace whose C++ name
ends in an underscore keeps that name in Rust: `Range_` is `ffi::Range_`, its
constructor is `ffi::Range_::new()` and a method `size_()` is called as
`size_()`.

A C++ name which is a Rust keyword gets a trailing underscore instead, so a
method `type()` is called as `type_()`. Where a class also has a member C++
really calls `type_`, the keyword keeps `type_` and the other is numbered,
`type_1`, whichever of the two the header declares first. Between two free
functions so named, the one the header declares first keeps `type_`.

Where two overloads of a member ending in an underscore take the same number
of arguments, the first one the header declares is numbered after the others: `bar_(uint32_t)`, `bar_(uint64_t)` and `bar_(uint16_t)` are
`bar_2`, `bar_` and `bar_1`. The same goes for the constructors of a class
whose name ends in one.
