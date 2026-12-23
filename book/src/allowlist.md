<!-- description: How include_cpp! decides what to bind: the generate! directives which name C++ types and functions, whole namespaces, POD types and the safety policy. -->

# The allowlist and `include_cpp` syntax

To include C++ in your Rust codebase using `autocxx`, you will need
at least one [`include_cpp` macro](https://docs.rs/autocxx/latest/autocxx/macro.include_cpp.html).

The simplest is:

```rust,ignore
use autocxx::prelude::*;

include_cpp! {
    #include "my_header.h"
    generate!("MyAPIFunction")
}
```

You need to include [`generate!` directives](https://docs.rs/autocxx/latest/autocxx/macro.generate.html)
for every *type* or *function* you wish to access from Rust. You don't need to specify this for member functions
of types that you've added - they'll be generated automatically. (If a particular member function can't
be generated, some placeholder item with explanatory documentation [will be generated instead](workflow.md)).

Directives name C++ items as C++ spells them from the global namespace: `ns::Widget`, or
`ns::Outer::Inner` for a class nested in another. A leading `::` is accepted and means the same,
so `generate!("::ns::Widget")` and `generate!("ns::Widget")` are one request, and so is a name
inside template arguments: `concrete!("ns::Box<::ns::Widget>", WidgetBox)`. `::` alone names the
global namespace, which no directive takes; `generate_all!()` generates everything in it.

Various other directives are possible inside this macro, most notably:

* You can ask to generate all the items in a namespace using
  [`generate_ns!`](https://docs.rs/autocxx/latest/autocxx/macro.generate_ns.html). Unlike
  `generate!`, whole-namespace generation is tolerant: items which can't be generated get a
  placeholder, whereas anything you name explicitly and which can't be generated fails the build.
* You might sometimes want to ask that a type is generated as 'plain old data' using
  [`generate_pod!`](https://docs.rs/autocxx/latest/autocxx/macro.generate_pod.html) instead of `generate!` -
  see the chapter on [C++ types](cpp_types.md).
* A class with `begin` and `end` can be iterated from Rust once named in
  [`iterable!`](iteration.md).
* You'll probaly want to specify a [`safety!` policy](safety.md)

See [the docs.rs documentation for the full list](https://docs.rs/autocxx/latest/autocxx/).
