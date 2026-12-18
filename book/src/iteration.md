<!-- description: Walk C++ ranges from Rust with autocxx: the iterable! directive, for loops over standard containers, key lookup, changing a container and what you promise. -->

# Iterating C++ ranges

A C++ class with `begin` and `end` can be walked from Rust. Name it in an
`iterable!` directive and it gets an `iter` method and an `IntoIterator`
implementation for a shared reference, so a `for` loop and the iterator
adaptors work on it. Each item is a shared reference to an element the range
holds. The standard containers in [Standard containers](#standard-containers)
get the same with no directive; `iterable!` is for ranges of your own.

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

## Standard containers

These standard containers iterate with no directive wherever a signature
spells one directly, by reference or in the `cxx::UniquePtr` a by-value return
arrives in:

* `std::set` and `std::multiset`;
* `std::unordered_set` and `std::unordered_multiset`;
* `std::list`, `std::deque` and `std::forward_list`;
* `std::multimap` and `std::unordered_multimap`.

The element is the first template argument, except for the two multimaps:
their element is the pair `std::pair<const K, V>` of their first two
arguments. The comparator, hash, key equality and allocator may be anything:
they stay part of the container's type and iteration never looks at them.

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
}

fn main() {
    let catalogue = ffi::Catalogue::new().within_unique_ptr();
    let ids: Vec<i32> = catalogue.featured().iter().map(|item| item.id().0).collect();
    assert_eq!(ids, [3, 7]);
    for item in catalogue.featured() {
        assert!(item.id().0 > 0);
    }
}
}
)
```

Items are shared references to the elements the container holds, of the types
[Items](#items) lists. An element which is itself one of these containers
arrives as that container's own type and iterates in turn:
`std::list<std::set<Item>>` yields `&` the type a `std::set<Item>` gets. An
element which is a `std::pair` arrives as the pair's type, with `first()` and
`second()`.

No promise is asked of you. An item borrows the container: Rust can change or
destroy the container only through `Pin<&mut>` or by dropping its owner. The
borrow rules out both while it lives. C++ changing the container behind a
live borrow is ruled out by the same rule as every other reference autocxx
hands out. Nothing else moves an element of these containers: an element of a
`std::deque` stays put because nothing which invalidates element storage can
run during the borrow. A rehash of an unordered container cannot run either.
It would invalidate only the cursor.

### Multimaps

A multimap's items are its entries, every entry of a key that has several,
each a `&` to the `std::pair<const K, V>` it holds. That is the Rust type a
signature spelling `std::pair<const K, V>` gets, through any typedef and
`std::string` included, so an item can be passed to a C++ function taking the
entry. A pointer key is `K* const` in the entry: its `first()` is withheld as
any pointer member's is, and `second()` stands. `first()` and
`second()` read its key and value, as [`std::pair`](cpp_types.md#stdpair)
describes:

```rust,ignore
for entry in inventory.by_shelf() {
    let shelf: &autocxx::c_int = entry.first();
    let item: &ffi::Item = entry.second();
    ffi::audit(entry);
}
```

A multimap is not a map here: it has `contains`, `count` and `get_all` but no
`get`. It has `insert`, `erase` and `clear`, as
[Changing a container](#changing-a-container) describes, but no `try_insert`. Its
items are pairs rather than `(&K, &V)`. Iteration does not depend on the value class being bound in the
block. Where it is not, the items have
`first()` alone and the pair's documentation says how to get `second()`.

### Withheld iteration

Iteration is left out, never refused, where it cannot be generated. The
container stays as usable as it was and its documentation says what is
missing and why:

* an element which is an enum that
  [keeps the checks](cpp_types.md#enums-which-keep-the-checks) - a native Rust
  enum, one over `bool` or `wchar_t`, or one imported from another block - a
  pointer, an array or a character type;
* an element only declared by the headers, or another template argument which
  is;
* an element a standard container cannot hold: an abstract class, or one with
  a destructor nothing outside it may call;
* an element class nothing else in the block binds, or a class an element
  needs in turn, such as the mapped class of a `std::map` element. Name it in
  `generate!`, or take it from another block with `extern_cpp_type!`. A
  container never binds a class by itself, so that two blocks binding one
  container do not both define cxx's support for the class;
* `safety!(unsafe_references_wrapped)`;
* a container whose binding already has a method called `iter`.

Iterating a container, or reading a pair's member, needs the C++ definition of
the element or the pair. A header which names a container or pair only by
pointer, over a type whose instantiation does not compile, builds without
that definition. With these operations generated the build fails instead,
with the compiler's error for that instantiation. Such a type is not one a
program can use: fix the instantiation or `block!` what names it.

### Size

These containers also get `len` and `is_empty`, from `size()` and `empty()`.
`std::forward_list` has no `size()`, so it gets `is_empty` alone. Where a
container has `len`, its iterator is an `ExactSizeIterator`: `len` on the
iterator counts down as items are taken, so `collect` allocates once.

| Container | `iter` | `len` | `is_empty` | `ExactSizeIterator` |
|---|---|---|---|---|
| `std::set`, `std::multiset` | yes | yes | yes | yes |
| `std::unordered_set`, `std::unordered_multiset` | yes | yes | yes | yes |
| `std::list`, `std::deque` | yes | yes | yes | yes |
| `std::forward_list` | yes | no | yes | no |
| `std::multimap`, `std::unordered_multimap` | yes | yes | yes | yes |

Size does not depend on what the element is: a `std::set` of native Rust enums
has `len` and `is_empty` but no `iter`. Size is withheld, with a note in the container's
documentation as for `iter`, where the container cannot hold its element, a
template argument is only declared or the container's binding already has a
method of that name. `std::forward_list`'s documentation says why it has no
`len`. A `size_type` wider than `std::size_t`, which an allocator of your own
may declare, is clamped to `usize::MAX`: no address space holds more
elements than that.

### Looking up a key

The sets and the multimaps take a key whose type is `bool`, an integer type
other than `char` or `std::string`:

| Container | `contains` | `count` | `get_all` |
|---|---|---|---|
| `std::set`, `std::unordered_set` | yes | no | no |
| `std::multiset`, `std::unordered_multiset` | yes | yes | yes |
| `std::multimap`, `std::unordered_multimap` | yes | yes | yes |

`contains(&key)` says whether an element has that key, through one `find`.
`count(&key)` says how many do, through one `count`, which walks each of
them; it is clamped as `len` is. `get_all(&key)` walks the elements with that
key, found through one `equal_range`: shared references to what the container
holds, as `iter` yields, so a multimap's are its entries. Its iterator is not
an `ExactSizeIterator`. It borrows the container and not the key, which may go
as soon as `get_all` returns. A container holding each key at most once has
`contains` alone, which says as much. A `std::string` key is any
`autocxx::StringParam`: a `&CxxString` is looked up as it is, while a `&str` or
`&String` has a `std::string` built from its bytes on each call, NUL bytes
included. If allocating that string fails the process aborts. The key type is
the one iteration hands a key out as, so a key read from `iter()`, or from a
multimap entry's `first()`, can be passed straight back.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"#include <map>
#include <set>
#include <string>
class Item {
public:
    explicit Item(int id) : id_(id) {}
    int id() const { return id_; }
private:
    int id_;
};
class Inventory {
public:
    Inventory() : tags_{\"red\", \"round\"} {
        by_shelf_.emplace(3, Item(1));
        by_shelf_.emplace(3, Item(2));
    }
    const std::set<std::string>& tags() const { return tags_; }
    const std::multimap<int, Item>& by_shelf() const { return by_shelf_; }
private:
    std::set<std::string> tags_;
    std::multimap<int, Item> by_shelf_;
};",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("Inventory")
    generate!("Item")
}

fn main() {
    let inventory = ffi::Inventory::new().within_unique_ptr();
    assert!(inventory.tags().contains("red"));
    assert!(!inventory.tags().contains("blue"));
    assert!(inventory.by_shelf().contains(&c_int(3)));
    assert_eq!(inventory.by_shelf().count(&c_int(3)), 2);
    assert_eq!(inventory.by_shelf().count(&c_int(4)), 0);
    let ids: Vec<i32> = inventory
        .by_shelf()
        .get_all(&c_int(3))
        .map(|entry| entry.second().id().0)
        .collect();
    assert_eq!(ids, [1, 2]);
}
}
)
```

`contains` and `count` hand out no reference and read no element, so neither
depends on the element: a multimap whose mapped class the block does not bind
has them. `get_all` hands out what `iter` does and is withheld wherever `iter`
is, its note saying why `iter` is. All three are withheld, with a note in the
container's documentation as for `iter`, where:

* the policy is `safety!(unsafe_references_wrapped)`: each takes its key as a
  plain Rust reference, `&K` or, for a `std::string` key, an
  `autocxx::StringParam`, which only references implement. So they are
  withheld, as a map's methods taking a key are. `len` and `is_empty` stay;
* the key is a class, an enum, a floating-point type, a pointer or `char`;
* the comparator is not `std::less` of the key type, the hasher not
  `std::hash` of it or the key equality not `std::equal_to` of it. That
  includes the transparent `std::less<>` and `std::equal_to<>`. A template
  argument left out is that default, which cannot throw for these keys;
* a template argument is only declared, or the container cannot hold its
  element, as for size;
* the container's binding already has a method of that name, or for
  `get_all` another item already has the name of its iterator type.

A typedef of a container, `using ItemSet = std::set<Item>;`, is a Rust type of
its own and gets nothing by itself: name it in `iterable!` to walk it. A
container inside a template of your own, such as `Range<std::set<Item>>`,
leaves that template as it is; the container iterates wherever a signature
hands it to Rust. A container iterates in each `include_cpp!` block which binds
it.

These are not in the list, each for its reason:

* `std::vector` arrives as `cxx::CxxVector` and `std::array` as a Rust array,
  which iterate already;
* `std::map` and `std::unordered_map` have methods of their own: see
  [Maps](maps.md);
* `std::queue`, `std::stack` and `std::priority_queue` have no `begin` and
  `end`;
* `std::span` and `std::initializer_list` view storage they do not own, so
  borrowing one says nothing about that storage;
* `std::basic_string` other than `std::string`, `std::valarray` and
  `std::optional`.

Any of these, or a container of your own, can still be walked through
`iterable!` where it qualifies, as the rest of this chapter describes.

### Changing a container

These containers also change through `Pin<&mut Self>`. `K` is the key
[Looking up a key](#looking-up-a-key) takes. `T` is a sequence's element and
`V` a multimap's mapped type, each where it is `bool`, an integer type other
than `char`, `float`, `double` or `std::string`, or `UniquePtr<C>` for a class
`C` as [Class elements](#class-elements) describes:

| Container | Methods |
|---|---|
| `std::set`, `std::unordered_set` | `try_insert(K) -> bool`, `erase(&K) -> bool`, `clear()` |
| `std::multiset`, `std::unordered_multiset` | `insert(K)`, `erase(&K) -> usize`, `clear()` |
| `std::multimap`, `std::unordered_multimap` | `insert(K, V)`, `erase(&K) -> usize`, `clear()` |
| `std::list`, `std::deque` | `push_back(T)`, `push_front(T)`, `pop_back() -> bool`, `pop_front() -> bool`, `clear()` |
| `std::forward_list` | `push_front(T)`, `pop_front() -> bool`, `clear()` |

`try_insert` adds the key unless an element equal to it is there and says
whether it added it. An element already there is left as it is. `insert` adds
the key beside any equal ones, or on a multimap an entry of the key and the
value beside any with that key. `erase` removes and destroys every element with
the key. It says how many there were, clamped as `len` is, or for a set
whether there was one. `clear` removes and destroys every element.
`push_back` and `push_front` add the element at that end. `pop_back` and
`pop_front` remove and destroy the element there and say whether there was
one: on an empty sequence they do nothing and answer `false`. They do not hand
the element back. Methods taking a key, an element or a mapped value take a
`std::string` as any `autocxx::StringParam`: a `&CxxString` is copied into the container and
left as it was, while a `&str` or `&String` becomes a `std::string` built from
its bytes, NUL bytes included.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"#include <list>
#include <map>
#include <set>
#include <string>
class Inventory {
public:
    Inventory() : tags_{\"red\"}, sizes_{3}, history_{1, 2} {}
    std::set<std::string>& tags() { return tags_; }
    std::multiset<int>& sizes() { return sizes_; }
    std::list<int>& history() { return history_; }
    std::multimap<int, std::string>& notes() { return notes_; }
private:
    std::set<std::string> tags_;
    std::multiset<int> sizes_;
    std::list<int> history_;
    std::multimap<int, std::string> notes_;
};",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("Inventory")
}

fn main() {
    let mut inventory = ffi::Inventory::new().within_unique_ptr();
    assert!(inventory.pin_mut().tags().try_insert("blue"));
    assert!(!inventory.pin_mut().tags().try_insert("red"));
    assert!(inventory.pin_mut().tags().erase("red"));
    inventory.pin_mut().sizes().insert(c_int(3));
    assert_eq!(inventory.pin_mut().sizes().erase(&c_int(3)), 2);
    inventory.pin_mut().history().push_front(c_int(0));
    assert!(inventory.pin_mut().history().pop_back());
    inventory.pin_mut().history().clear();
    assert!(!inventory.pin_mut().history().pop_front());
    inventory.pin_mut().notes().insert(c_int(1), "first");
    inventory.pin_mut().notes().insert(c_int(1), "again");
    assert_eq!(inventory.pin_mut().notes().count(&c_int(1)), 2);
}
}
)
```

A container to change comes from C++: from a method answering a non-`const`
reference, called through `Pin<&mut>` of its owner as above, or by value from
a function, in the `cxx::UniquePtr` it arrives in, through `pin_mut()`. Or
Rust makes an empty one: `new()` makes it on the C++ heap and hands it over as
a `UniquePtr<Self>`, as a map's `new()` does. Name the container with
`concrete!` to call it. Pass it to a function taking `const C&` as `&c` and to
one taking `C&` as `c.pin_mut()`. The element's constructors do not matter to
an empty container, so a `std::list` of a class with no default constructor
has `new()` too. `new()` is left out, with a note saying why, where the
comparator, hasher, key equality or allocator is not the standard library's,
where the key is not one `contains` takes, where dropping the container
destroys something autocxx does not know C++ may destroy, as for `clear`
below, or where a template argument is only declared. If allocating fails the
process aborts.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"#include <set>
#include <string>
inline bool has(const std::set<std::string>& s, const std::string& word) { return s.count(word) != 0; }
inline void add_defaults(std::set<std::string>& s) { s.insert(\"default\"); }",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("has")
    generate!("add_defaults")
    concrete!("std::set<std::string>", Words)
}

fn main() {
    let mut words = ffi::Words::new();
    assert!(words.pin_mut().try_insert("red"));
    ffi::add_defaults(words.pin_mut());
    cxx::let_cxx_string!(red = "red");
    assert!(ffi::has(&words, &red));
    assert_eq!(words.len(), 2);
}
}
)
```

An [`instantiable!`](https://docs.rs/autocxx/latest/autocxx/macro.instantiable.html)
directive naming one of these containers, or a map, asks for exactly this
`new()`. Where `new()` is generated the directive changes nothing. Where it is
left out the directive is refused with the reason.

A `std::vector` of pointers, which `cxx`'s `CxxVector` cannot hold, has
`new()` too, beside `len`, `is_empty`, `get` and `iter`, so C++ can fill one
Rust made. Rust cannot change one.

Each method is left out, never refused, with a note in the container's
documentation saying why, where:

* the policy is `safety!(unsafe_references_wrapped)`, under which a map's
  methods changing it are withheld too;
* the allocator is not `std::allocator` of the element, or autocxx cannot tell
  whether it is. Changing the container runs the allocator's code;
* for `try_insert`, `insert` and `erase`, the key or a functor withholds
  `contains`;
* for `push_back` and `push_front`, the element is not one of the types `T`
  above: an enum, a pointer or `char`, say, or a class
  [Class elements](#class-elements) does not move in. For a multimap's
  `insert`, the mapped type is not one of the types `V`;
* for `erase`, `clear`, `pop_back` and `pop_front`, removing an element
  destroys something autocxx does not know C++ may destroy. Numbers, pointers,
  enums and `std::string` are fine. So is a class the headers define with a
  destructor anyone may call, whether the block binds it or not. A class taken
  from another block through `extern_cpp_type!`, one only declared, one
  autocxx could not generate bindings for or one with no destructor anyone may
  call is not. A `std::pair` of fine types is fine. So is a container in the
  list holding them, unless its allocator is not `std::allocator` or it finds
  elements by a key which is not one `contains` takes:
  `std::list<std::set<Item>>` has no `clear` and no pops. A multimap asks this
  of its key and its mapped type;
* a template argument is only declared or the container cannot hold its
  element, as for size;
* the container's binding already has a method of that name.

No promise is asked of you. Each method takes `Pin<&mut Self>`, so no item of
`iter` or `get_all`, no member a pair's accessor handed out and no iterator
over the container can be live across it: Rust refuses the program. C++ references and
raw pointers into the container are outside the borrow checker. Using one
after the container changed is yours to rule out, as for every reference
autocxx hands out.

These methods are generated only where the key, its functors and the
allocator are the standard library's types autocxx checks. Those can still
throw where allocating fails: `std::allocator` making a node, or copying a
`std::string` or building one from a Rust string. A destructor may throw too. Any exception which escapes terminates the process,
as the C++ behind each method is `noexcept`. `try_insert` adds no node for a
key already there, but a Rust string key longer than the small-string buffer
is built into a temporary `std::string` first, which allocates.

### Class elements

A sequence of a class, or a multimap whose mapped type is a class, takes the
class from a `UniquePtr` where
[`movable!`](maps.md#inserting-class-values) names it, as a map's
`try_insert` does: `push_back(UniquePtr<C>)` and `push_front(UniquePtr<C>)`
on a sequence, `insert(K, UniquePtr<C>)` on a multimap. C++ moves the object
out of the `UniquePtr` into the new element and destroys the moved-from object
before the call returns. A null `UniquePtr` panics before anything reaches
C++, with a message such as `push_back was handed a null UniquePtr<Note>, so
there is no value to move into the container`.

Unlike a map's `insert_or_assign`, these methods never assign an element, so
`movable!` states nothrow move construction alone here, and the generated C++
`static_assert`s only that, naming the class and the methods. A class whose
move assignment is deleted or may throw is moved in all the same.

The class must be one the block binds: named in `generate!`, or reached from
a function or method the block generates. A container never binds its element
by itself. Where the pushes or `insert` are not generated, the note in the
container's documentation says which of these is missing:

* no `movable!` names the class;
* nothing else in the block binds it;
* the block takes it from another block with `extern_cpp_type!`, so knows
  nothing of how C++ moves or destroys one. Move it in from the block which
  generates it;
* it has no destructor autocxx may call.

A set of a class takes no such insertion, as its element is its key, which
methods taking a key do not take, and a `movable!` naming a class only a set
holds is a build error.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"",
"#include <list>
#include <memory>
#include <string>
struct Note { std::string text; };
inline std::unique_ptr<Note> make_note(std::string text) {
    return std::unique_ptr<Note>(new Note{text});
}
inline std::unique_ptr<std::list<Note>> notes() {
    return std::unique_ptr<std::list<Note>>(new std::list<Note>());
}",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("Note")
    generate!("make_note")
    generate!("notes")
    movable!("Note")
}

fn main() {
    let mut notes = ffi::notes();
    notes.pin_mut().push_back(ffi::make_note("milk"));
    notes.pin_mut().push_front(ffi::make_note("eggs"));
    assert_eq!(notes.len(), 2);
    assert!(notes.pin_mut().pop_front());
}
}
)
```

## Naming the range

The directive takes a C++ type, spelled as C++ would spell it at global scope
after the headers you include: `iterable!("ns::Inventory")`,
`iterable!("Outer::Inner")` or `iterable!("Grid<Cell>")`. The range may be:

* a class or struct, including one nested in another class;
* an instantiation of a class template;
* a typedef of a standard library container.

It may also be the name a
[`concrete!`](cpp_types.md#naming-an-instantiation-concrete) directive gives an
instantiation: with `concrete!("Ring<int>", IntRing)`, `iterable!("IntRing")`
is `iterable!("Ring<int>")`.

`begin` and `end` are called on a `const` range. autocxx uses member functions
where the class has them, else free functions found by argument-dependent
lookup with `std::begin` and `std::end` in scope. `end` may return a sentinel
of a different type from the iterator: the two are only compared with `!=`.

A typedef of a standard container is a Rust type of its own beside the
container spelled directly, as
[Generic (templated) types](cpp_types.md#templates-bindgen-writes-without-some-of-their-parameters)
describes. It gets no iteration by itself: `iterable!("ItemSet")` adds it to
the type a `const ItemSet&` return gets.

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
using ItemSet = std::set<Item>;
class Catalogue {
public:
    Catalogue() {
        featured_.insert(Item(7));
        featured_.insert(Item(3));
    }
    const ItemSet& featured() const { return featured_; }
private:
    ItemSet featured_;
};",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("Catalogue")
    generate!("Item")
    iterable!("ItemSet")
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
  withheld is refused, with the reason;
* a container in [Standard containers](#standard-containers). One whose
  iteration is withheld is refused, with the reason.

## Items

Items are always shared references, `&T`, to the objects the range holds.
Nothing is copied. A range whose `const` iterator yields `T&` rather than
`const T&` still yields `&T`.

`T` is what dereferencing the iterator yields, without its reference and its
`const`. It may be:

* a class, or a typedef of one, which autocxx binds;
* `std::string`, which arrives as `cxx::CxxString`;
* `bool`, an integer type, `float` or `double`. An integer type arrives as the
  type autocxx gives it in a function signature: `int` is `autocxx::c_int`;
* a `std::pair`, which arrives as the pair's type with `first()` and
  `second()`, as [`std::pair`](cpp_types.md#stdpair) describes. The item is
  still the C++ object, so it can be passed to a C++ function taking the pair:

```rust,ignore
for entry in ledger.iter() {
    let key: &autocxx::c_int = entry.first();
    ffi::record(entry);
}
```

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

* enums which [keep the checks](cpp_types.md#enums-which-keep-the-checks),
  whose Rust type may not hold every value C++ may store;
* pointers, characters and anything else not listed above;
* an iterator which yields a value or a proxy object rather than a reference,
  as `std::vector<bool>`'s does;
* `volatile` elements;
* an element type which is a protected or private member of a class.

## The iterator

`iter` returns an iterator borrowing the range. It is a `FusedIterator` and is
neither `Send` nor `Sync`. For a range named in `iterable!` it has no `len` and
is not an `ExactSizeIterator`: a `size()` the range may have says nothing
about how many items its iterators walk. A standard container's is, as
[Size](#size) describes.
Each call to `iter` makes one C++ allocation for the cursor. Each item is one
call into C++.

The iterator borrows the range until the iterator is dropped, so the range
cannot be dropped or moved before it. Items borrow the range rather than the
iterator, so an item may outlive the iterator it came from, but not the range. Through a `UniquePtr`, write
`&*range` or `range.as_ref().unwrap()` for the `for` loop, or call `iter`
directly.

## What you promise

autocxx cannot see what a range's iterators point at, so `iterable!` is an
unchecked promise. The standard containers which iterate with no directive ask
none of you, for the reason [Standard containers](#standard-containers) gives. Naming a range is your word that, for every object of it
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
