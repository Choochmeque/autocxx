This example hands Rust code to C++ in the three shapes C++ takes callbacks
in. A `std::function` parameter takes any closure which is `Send`, `Sync` and
`'static`. A function pointer parameter takes a Rust function or a closure
which captures nothing. A function pointer with a `void*` context, named in
`callback!`, takes one closure whose lifetime the directive's `scope` states:
`call` for a closure used only during the call, which may borrow locals, and
`notified` for one C++ keeps until it calls a destroy function. A
`std::function` C++ returns is called from Rust with `call`.

Run it with `cargo run`.
