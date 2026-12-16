This example calls C++ overloaded operators from Rust. Each operator is a
method named after it: `a + b` is `a.operator_add(&b)`, `v += w` is
`v.operator_add_assign(&w)`, `-v` is `v.operator_neg()` and `v[i]` is
`v.operator_index(i)`. An operator whose class is its right operand, such as
`2.0 * v`, is `v.operator_rmul(2.0)`, and writing one to a standard stream,
`out << v`, is `v.write_to(out)`.

`Vec2` is plain old data, so its results are Rust values; `Polygon` lives
behind a `UniquePtr`. The example also shows how to put a Rust trait such as
`std::ops::Add` on top of the generated methods.
