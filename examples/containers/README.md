This example works with standard containers a C++ class or function hands
over. A `std::map` comes with `get`, `index_mut`, `try_insert`,
`insert_or_assign`, `erase` and a `for` loop over its entries. A `std::set`
has `contains` and `try_insert`, a `std::multimap` has `count` and `get_all`
over its `std::pair` entries and a `std::list` has pushes and pops at either
end. Everything stays in C++ memory: nothing is copied into a Rust collection
unless you collect it yourself.

Run it with `cargo run`.
