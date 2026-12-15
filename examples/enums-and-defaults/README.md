This example shows how C++ enums and default arguments look from Rust. An enum
is a newtype over its underlying integer with a constant per enumerator, so
any value C++ stores survives the trip and a `match` ends in a wildcard arm.
`enum_style!(BitfieldEnum, ...)` adds `|` and `&` for flags. A function or
constructor with default arguments also gets `_omit1`, `_omit2` and so on,
each leaving out that many trailing arguments for C++ to fill in.

Run it with `cargo run`.
