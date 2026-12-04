# Iterating C++ ranges

A C++ class with `begin` and `end` can be walked from Rust. Name it in an
`iterable!` directive and it gets an `iter` method and an `IntoIterator`
implementation for a shared reference, so a `for` loop and the iterator
adaptors work on it. Each item is a shared reference to an element the range
holds.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"#include <list>
#include <string>
class Item {
public:
    Item(std::string name, int weight) : name_(name), weight_(weight) {}
    const std::string& name() const { return name_; }
    int weight() const { return weight_; }
private:
    std::string name_;
    int weight_;
};
class Inventory {
public:
    Inventory() {
        items_.emplace_back(\"rope\", 3);
        items_.emplace_back(\"lamp\", 2);
        items_.emplace_back(\"map\", 1);
    }
    std::list<Item>::const_iterator begin() const { return items_.begin(); }
    std::list<Item>::const_iterator end() const { return items_.end(); }
private:
    std::list<Item> items_;
};",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("Inventory")
    generate!("Item")
    iterable!("Inventory")
}

fn main() {
    let inventory = ffi::Inventory::new().within_unique_ptr();
    let mut names = Vec::new();
    for item in &*inventory {
        names.push(item.name().to_str().unwrap().to_string());
    }
    assert_eq!(names, ["rope", "lamp", "map"]);
    let heavy = inventory.iter().filter(|item| item.weight().0 > 1).count();
    assert_eq!(heavy, 2);
}
}
)
```

## Naming the range

The directive takes a C++ type, spelled as C++ would spell it at global scope
after the headers you include: `iterable!("ns::Inventory")`,
`iterable!("Outer::Inner")` or `iterable!("Grid<Cell>")`. The range may be:

* a class or struct, including one nested in another class;
* an instantiation of a class template, including a standard container such
  as `std::set<Item>`, `std::list<Item>` or `std::deque<Item>`;
* a typedef of a standard library container.

`begin` and `end` are called on a `const` range. autocxx uses member functions
where the class has them, else free functions found by argument-dependent
lookup with `std::begin` and `std::end` in scope. `end` may return a sentinel
of a different type from the iterator: the two are only compared with `!=`.

A standard container is named as the signatures which hand it to Rust spell
it. `iterable!("std::set<Item>")` adds iteration to the type a
`const std::set<Item>&` return gets, and `iterable!("ItemSet")` to the one a
`const ItemSet&` return gets: a typedef of a container is a Rust type of its
own, as [Generic (templated) types](cpp_types.md#templates-bindgen-writes-without-some-of-their-parameters)
describes.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"#include <set>
class Item {
public:
    explicit Item(int id) : id_(id) {}
    int id() const { return id_; }
    bool operator<(const Item& other) const { return id_ < other.id_; }
private:
    int id_;
};
class Catalogue {
public:
    Catalogue() {
        featured_.insert(Item(7));
        featured_.insert(Item(3));
    }
    const std::set<Item>& featured() const { return featured_; }
private:
    std::set<Item> featured_;
};",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("Catalogue")
    generate!("Item")
    iterable!("std::set<Item>")
}

fn main() {
    let catalogue = ffi::Catalogue::new().within_unique_ptr();
    let ids: Vec<i32> = catalogue.featured().iter().map(|item| item.id().0).collect();
    assert_eq!(ids, [3, 7]);
}
}
)
```

Naming a range twice, or through two typedefs which name the same type,
generates its iteration once.

A type whose binding already iterates keeps its own iteration. Naming one in
`iterable!` generates nothing. These are:

* `std::vector`, which arrives as `cxx::CxxVector`;
* `std::array`, which arrives as a Rust array;
* a bound `std::map` or `std::unordered_map`: see
  [Iteration](maps.md#iteration) in the maps chapter. A map whose `iter` is
  withheld is refused, with the reason.

## Items

Items are always shared references, `&T`, to the objects the range holds.
Nothing is copied. A range whose `const` iterator yields `T&` rather than
`const T&` still yields `&T`.

`T` is what dereferencing the iterator yields, without its reference and its
`const`. It may be:

* a class, or a typedef of one, which autocxx binds;
* `std::string`, which arrives as `cxx::CxxString`;
* `bool`, an integer type, `float` or `double`. An integer type arrives as the
  type autocxx gives it in a function signature: `int` is `autocxx::c_int`.

C++ reports an integer element without its typedef. A range of `uint32_t`
therefore yields `&autocxx::c_uint`, not `&u32`. `.copied()` gives the
`c_uint` values and `.map(|n| n.0)` the `u32`s:

```rust,ignore
let codes: Vec<u32> = ffi::codes().iter().map(|n| n.0).collect();
let raw: Vec<autocxx::c_uint> = ffi::codes().iter().copied().collect();
```

The element class is generated along with the range, but not its methods: name
it in `generate!` too to call them on an item, as the first example does.

These are refused, with an error naming the directive:

* enums, whose Rust binding could not hold every value C++ may store;
* pointers, characters and anything else not listed above;
* an iterator which yields a value or a proxy object rather than a reference,
  as `std::vector<bool>`'s does;
* `volatile` elements;
* an element type which is a protected or private member of a class.

## The iterator

`iter` returns an iterator borrowing the range. It is a `FusedIterator` and is
neither `Send` nor `Sync`. It has no `len` and is not an `ExactSizeIterator`.
Each call to `iter` makes one C++ allocation for the cursor. Each item is one
call into C++.

The iterator borrows the range until the iterator is dropped, so the range
cannot be dropped or moved before it. Items borrow the range rather than the
iterator, so an item may outlive the iterator it came from, but not the range. Through a `UniquePtr`, write
`&*range` or `range.as_ref().unwrap()` for the `for` loop, or call `iter`
directly.

## What you promise

autocxx cannot see what a range's iterators point at, so `iterable!` is an
unchecked promise. Naming a range is your word that, for every object of it
and every iterator over it, while Rust borrows the range:

1. each object the iterator yields stays valid at the same address, also after
   the iterator moves past it and after the iterator is gone, whatever other
   iterators, callbacks or C++ code do meanwhile;
2. its storage outlives the borrow, also where the range does not own it, as a
   view over another container does not;
3. nothing mutates it;
4. it is a valid value of the element type.

A standard container keeps all four as long as no C++ code changes the
container while Rust borrows it, as does a class handing out its own
container's iterators. A range which builds each element on the fly into a buffer inside the
iterator, or which a callback may clear, does not. Breaking the promise is
undefined behaviour reachable from safe Rust.

The C++ build fails with a message naming the directive where the iterator
declares an `iterator_category` weaker than `std::forward_iterator_tag`, such
as a stream iterator's, whose element need not outlive the step past it. These
checks catch mistakes. They do not prove the promise.

## Limits

* Iteration is read-only.
* An exception thrown by `begin`, `end` or an iterator operation terminates the
  process.
* A range is iterable in the `include_cpp!` block which generates it. One taken
  from another block through `extern_cpp_type!` is refused: name it in the
  block which generates it.
* The range may not already have a method called `iter` in Rust.
* `iterable!` is refused under `safety!(unsafe_references_wrapped)`, which
  passes references as `CppRef` where iteration hands out plain Rust
  references.
