This example calls C++ which throws. Each function named in `throws!` returns
`Result<T, autocxx::Exception>`, so a thrown exception arrives as an `Err`
carrying its `what()` message and Rust's `?` works on it. A constructor named
there is finished with `try_within_unique_ptr()`. `exception!` keeps a copy
of what was thrown: here a `ParseError` class with the column it failed at
and a thrown `int`.

Run it with `cargo run`. With MSVC, set `CXXFLAGS=/EHsc` so that `cxx`'s own
runtime is compiled with an exception model too.
