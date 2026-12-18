<!-- description: Use std::map and std::unordered_map from Rust with autocxx: which key and mapped types bind, the methods to read, walk and change a map and their limits. -->

# Maps

A `std::map` or `std::unordered_map` in a header you bind becomes an opaque
Rust type owned by C++. The type comes with methods to read the map, walk it
and change it.

```rust,ignore,autocxx
autocxx_integration_tests::doctest(
"",
"#include <cstdint>
#include <map>
#include <string>
namespace shop {
using Stock = std::map<std::string, uint32_t>;
inline Stock opening_stock() {
    Stock stock;
    stock[\"apples\"] = 3;
    stock[\"pears\"] = 5;
    return stock;
}
inline uint32_t total(const Stock& stock) {
    uint32_t n = 0;
    for (const auto& entry : stock) {
        n += entry.second;
    }
    return n;
}
}",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("shop::opening_stock")
    generate!("shop::total")
}

fn main() {
    let mut stock: UniquePtr<ffi::shop::Stock> = ffi::shop::opening_stock();
    assert_eq!(stock.len(), 2);
    assert_eq!(stock.get("apples"), Some(&c_uint(3)));

    // A C++ string key, built once and used twice.
    cxx::let_cxx_string!(pears = "pears");
    assert_eq!(stock.get(&pears), Some(&c_uint(5)));
    *stock.pin_mut().index_mut(&pears).unwrap() = c_uint(7);

    assert!(stock.pin_mut().try_insert("plums", c_uint(2)));
    // The key is present, so nothing changes.
    assert!(!stock.pin_mut().try_insert("plums", c_uint(9)));
    assert!(stock.pin_mut().erase("plums"));
    assert_eq!(ffi::shop::total(&stock), 10);

    let mut names = Vec::new();
    for (name, _) in &*stock {
        names.push(name.to_string_lossy().into_owned());
    }
    assert_eq!(names, ["apples", "pears"]);

    let empty = ffi::shop::Stock::new();
    assert!(empty.is_empty());
}
}
)
```

## Which maps bind

A map binds when every one of its template arguments is one of these:

* a built-in type: `bool`, the integer types, `char`, `signed char`,
  `unsigned char`, `float` or `double`;
* a class or enum declared in a namespace, or as a public member of a class
  which is not a template;
* `std::string`, `std::vector` or `std::pair` over any of these;
* a pointer to any of these, with `const` at either level;
* as the mapped type, a `std::map` or `std::unordered_map` which binds by
  these same rules, at any depth (see [Maps of maps](#maps-of-maps));
* the standard library's comparator, hasher, key equality and allocator, or a
  comparator, hasher, key equality or allocator class of your own;
* as the comparator, hasher, key equality or allocator, a specialization of a
  class template of your own declared in a namespace, such as `MyHash<int>` or
  `PoolAlloc<std::pair<const int, Item>>`, whose arguments are types by these
  same rules or further such specializations. It binds as a class of your own
  in that place does;
* as a `std::map`'s comparator, `std::greater`, `std::less_equal` or
  `std::greater_equal`, of the key type or transparent. C++ requires a map's
  comparator to be a strict weak ordering, which `std::less_equal` and
  `std::greater_equal` are not: a map ordered by one binds, but filling it is
  undefined behaviour.

Anything else - `wchar_t`, `char16_t`, `char32_t`, `long double`, `__int128`,
`std::nullptr_t`, `void*`, a function pointer, a pointer to a member, a smart
pointer, a specialization of a class template of your own as the key or
mapped type, one of a member template or of a template with a non-type or
template template parameter, `std::hash<void>` or a map anywhere but the mapped
type - leaves the map unbound. A function which uses such a map is refused with
the message `std::map could not be generated because: bindgen did not write all
of the template parameters`. The message names `std::unordered_map` for one of
those.

A map which binds may still lack some of the methods below, depending on its
key, mapped type and comparator or hasher.

### The Rust type and its name

autocxx names each specialization after all of its template arguments,
defaults included. `std::map<int, int>` is
`ffi::std_map_int_int_std_less_int_std_allocator_std_pair_const_int_int_AutocxxConcrete`.
A pointer among the arguments is written `ptr` and the name then ends in
`AutocxxConcretePtr`, so `std::map<int*, int>` and `std::map<int, int>` never
share a name.
A `typedef` or `using` alias for the map in your header gives you a Rust type
alias of the same name in the same namespace: `shop::Stock` above is
`ffi::shop::Stock`. The alias comes with any function you generate which
spells the map through it. Naming the alias in `generate!` works too.

One specialization is one Rust type however the header spells it. A typedef,
the plain `std::map<...>` spelling, the default arguments written out and an
alias template all reach the same type. A different comparator, hasher,
key equality or allocator makes a different specialization with a Rust type of
its own: `std::map<int, int>` and `std::map<int, int, std::less<>>` are two
types. `std::map<int, int>` and `std::unordered_map<int, int>` are two types as
well.

A class or enum declared inside another class keeps its usual flattened Rust
name, such as `ffi::Outer_Point` for `Outer::Point`.

A name spelled out this way can grow past what some C++ compilers accept.
Where the full name, `_AutocxxConcrete` included, would be longer than 1920
characters, the type is named `AutocxxConcrete_` followed by a hash of its C++
spelling. Its documentation gives the C++ type in full. Three levels of
`std::string` maps reach that length. A `typedef` in your header gives such a
map a name you can write.

### Holding a map

The map lives in C++ memory and Rust never holds one by value. These are the
signatures that bind:

| C++ | Rust |
| --- | ---- |
| `const Map&` parameter | `&Map` |
| `Map&` parameter | `Pin<&mut Map>` |
| `Map&&` parameter | `UniquePtr<Map>`, which the call consumes |
| `std::unique_ptr<Map>` | `UniquePtr<Map>` |
| `Map` returned by value | `UniquePtr<Map>`, or `Result<UniquePtr<Map>, autocxx::Exception>` under `throws!` |
| `Map*`, `const Map*` | a raw pointer |
| `Map` parameter by value | refused |
| `const Map` returned by value | refused |

`Map::new()` makes an empty map on the C++ heap and hands it over as a
`UniquePtr<Map>`. It exists where the comparator, hasher, key equality and
allocator are the standard library's and C++ can destroy the key and mapped
types ([Withheld methods](#withheld-methods) has the details). Otherwise the
only maps you can have are the ones C++ hands you. An `instantiable!`
directive naming a map asks for `new()`, and is refused where it is left
out.

A map is neither `Send` nor `Sync`.

## Methods

`K` and `V` below are the key and mapped types as Rust sees them. A method
taking a key takes `&K`, except for a `std::string` key, described under
[String keys and values](#string-keys-and-values).

| Method | Signature | Generated |
| ------ | --------- | --------- |
| `new` | `fn new() -> UniquePtr<Self>` | see [Withheld methods](#withheld-methods) |
| `len` | `fn len(&self) -> usize` | always |
| `is_empty` | `fn is_empty(&self) -> bool` | always |
| `get` | `fn get(&self, key: &K) -> Option<&V>` | the methods taking a key are generated and `V` is not an enum [which keeps the checks](#enum-keys-and-values) |
| `get_copied` | `fn get_copied(&self, key: &K) -> Option<V>` | the methods taking a key are generated and `V` is an enum |
| `get_str` | `fn get_str(&self, key: &str) -> Option<&V>`, the same as `get` with a `&str` | `get` is generated and the key is `std::string` |
| `index_mut` | `fn index_mut(self: Pin<&mut Self>, key: &K) -> Option<&mut V>` for a number or `bool`, `Option<Pin<&mut V>>` for a `std::string` or class | as `get` |
| `try_insert` | `fn try_insert(self: Pin<&mut Self>, key: &K, value: V) -> bool`, with `value: UniquePtr<V>` for a class and any [string form](#string-keys-and-values) for a `std::string` | the methods taking a key are generated and `V` is not a class, or is a class [`movable!`](#inserting-class-values) names |
| `insert_or_assign` | as `try_insert` | as `try_insert` |
| `erase` | `fn erase(self: Pin<&mut Self>, key: &K) -> bool` | the methods taking a key are generated and C++ can destroy `V` |
| `iter` | `fn iter(&self)`, returning an iterator over `(&K, &V)` | see [Iteration](#iteration) |

"The methods taking a key" are `get`, `get_copied`, `index_mut`, `try_insert`,
`insert_or_assign` and `erase`. They need a key whose comparison or hash cannot
throw. [Withheld methods](#withheld-methods) lists the cases where they are
left out.

What each one does:

* `get` finds the key with one `find` and hands out a reference to the value
  stored in the map, not a copy.
* `get_copied` copies an enum value out of the map. See
  [Enum keys and values](#enum-keys-and-values).
* `index_mut` hands out the stored value for changing in place. A missing key
  answers `None` and inserts nothing. It is called `index_mut` because
  `Pin::get_mut` already has the name `get_mut`.
* `try_insert` inserts the value if no entry has the key and answers whether it
  did. Unlike Rust's `HashMap::insert`, it leaves an existing value alone.
* `insert_or_assign` stores the value, assigning over an existing entry's
  value. It answers whether it inserted a new entry.
* `erase` removes the entry under the key and answers whether there was one.

A new entry gets its own copy of the key. C++ copies a number, `bool` or enum
value too. A `std::string` value is copied from a C++ string, which is left
unchanged, or built in the entry from a Rust string's bytes. A class value is
moved in, as [Inserting class values](#inserting-class-values) describes.

### String keys and values

On a map keyed by `std::string`, every method taking a key takes any
[`autocxx::StringParam`](https://docs.rs/autocxx/latest/autocxx/trait.StringParam.html):
a `&str`, a `&String`, a `&CxxString`, `&key` for a `key` from
[`cxx::let_cxx_string!`](https://docs.rs/cxx/latest/cxx/macro.let_cxx_string.html),
a `&UniquePtr<CxxString>` or a `&SharedPtr<CxxString>`. A value of your own
type which dereferences to a `CxxString` goes in as `&*value`. On a map whose
mapped type is `std::string`, `try_insert` and `insert_or_assign` take the
value in the same forms, whatever the key.

```rust,ignore,autocxx
autocxx_integration_tests::doctest(
"",
"#include <map>
#include <memory>
#include <string>
inline std::unique_ptr<std::map<std::string, std::string>> ripeness() {
    return std::make_unique<std::map<std::string, std::string>>();
}",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("ripeness")
}

fn main() {
    let mut ripeness = ffi::ripeness();
    assert!(ripeness.pin_mut().try_insert("plums", "ripe"));
    cxx::let_cxx_string!(soft = "soft");
    assert!(!ripeness.pin_mut().insert_or_assign("plums", &soft));
    assert_eq!(ripeness.get("plums").unwrap().to_str(), Ok("soft"));
    assert_eq!(soft.to_str(), Ok("soft"));
}
}
)
```

A C++ string is looked up as it is. A Rust string has one C++ `std::string`
built from its bytes on every call, NUL bytes included. That allocates when the
key is longer than the small-string buffer (15 bytes on libstdc++, 22 on
libc++); if the allocation fails the process aborts. A Rust string value is
built in the new entry from its bytes the same way. A key used for several
calls, as in a loop, is best built once with `let_cxx_string!` so that no call
allocates. A key C++ stored which is not UTF-8 is reachable only with a C++
string.

## Key and mapped types

Rust sees the specialization's canonical arguments, which can differ from the
spelling in the header. A `uint32_t` key or value is `unsigned int` there, so it
appears as `autocxx::c_uint`. A `uint32_t` parameter of an ordinary function is
still a `u32`.

| C++ | Rust |
| --- | ---- |
| `int`, `unsigned int` and the other integer types | `autocxx::c_int`, `autocxx::c_uint` and so on |
| `bool` | `bool` |
| `float`, `double` | `f32`, `f64` |
| `std::string` | `cxx::CxxString` |
| an enum | the type autocxx generates for it |
| a class | the type autocxx generates for it |

A class used as a mapped type is generated for the map even when nothing else
names it. Use [`generate_pod!`](cpp_types.md#pod-and-non-pod) on it if you want
its fields as plain Rust fields.

What each kind of key gets:

| Key | `std::map` | `std::unordered_map` |
| --- | ---------- | -------------------- |
| `bool`, an integer type, `signed char`, `unsigned char` | the methods taking a key and `iter` | the methods taking a key and `iter` |
| `std::string` | the methods taking a key, in any [string form](#string-keys-and-values), `get_str` and `iter` | the same |
| an enum | the methods taking a key and `iter`; `iter` alone where the enum's `operator<` or `std::less` is replaced | the methods taking a key and `iter`; `iter` alone where the enum's `operator==`, `std::hash` or `std::equal_to` is replaced |
| `char`, `float`, `double`, a pointer, a class, `std::vector`, `std::pair` | neither | neither |

What each kind of mapped type gets, given a key with the methods taking a key:

| Mapped type | `get`, `iter` | `index_mut` | `try_insert`, `insert_or_assign` | `erase` |
| ----------- | ------------- | ----------- | -------------------------------- | ------- |
| `bool`, an integer type, `float`, `double` | `&V` | `&mut V` | by value | yes |
| `std::string` | `&CxxString` | `Pin<&mut CxxString>` | from any [string form](#string-keys-and-values) | yes |
| an enum | `&V`, and `get_copied`; `iter` copies it | `&mut V` | by value | yes |
| a native Rust enum, or another [which keeps the checks](#enum-keys-and-values) | `get_copied` and `iter`, by value | no | by value | yes |
| a class, POD or not | `&V` | `Pin<&mut V>` | from `UniquePtr<V>`, for a class [`movable!`](#inserting-class-values) names | unless the class is abstract or has no destructor autocxx may call |
| a map which binds | `&V` | `Pin<&mut V>` | no | where C++ can destroy the inner map |
| `char`, a pointer, `std::vector`, `std::pair`, a `const` type | no | no | no | no |
| a class autocxx cannot bind, or one you [`block!`](https://docs.rs/autocxx/latest/autocxx/macro.block.html) | no | no | no | no |

Every map has `len` and `is_empty`. Whether it has `new` is listed under
[Withheld methods](#withheld-methods). A class with a deleted or private
destructor still binds by reference, as a key or a mapped type.

### Class values

```rust,ignore,autocxx
autocxx_integration_tests::doctest(
"",
"#include <map>
#include <memory>
#include <string>
struct Point { int x; int y; };
inline std::unique_ptr<std::map<std::string, Point>> landmarks() {
    auto m = std::make_unique<std::map<std::string, Point>>();
    (*m)[\"well\"] = Point{1, 2};
    return m;
}
inline int east_of_well(const std::map<std::string, Point>& m) {
    return m.at(\"well\").x;
}",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("landmarks")
    generate!("east_of_well")
    generate_pod!("Point")
}

fn main() {
    let mut m = ffi::landmarks();
    let well: &ffi::Point = m.get("well").unwrap();
    assert_eq!((well.x, well.y), (1, 2));

    m.pin_mut().index_mut("well").unwrap().x = 10;
    assert_eq!(ffi::east_of_well(&m), c_int(10));
}
}
)
```

#### Inserting class values

autocxx cannot tell from a header whether a class can be moved into a map
without throwing. So a class mapped type has no `try_insert` or
`insert_or_assign` unless the
[`movable!`](https://docs.rs/autocxx/latest/autocxx/macro.movable.html)
directive names it:

```rust,ignore,autocxx
autocxx_integration_tests::doctest(
"",
"#include <cstdint>
#include <map>
#include <memory>
#include <string>
namespace pad {
struct Note { std::string text; };
inline std::unique_ptr<std::map<uint32_t, Note>> notes() {
    return std::unique_ptr<std::map<uint32_t, Note>>(new std::map<uint32_t, Note>());
}
inline std::unique_ptr<Note> make_note(std::string text) {
    return std::unique_ptr<Note>(new Note{text});
}
inline std::string text_at(const std::map<uint32_t, Note>& m, uint32_t key) {
    const auto found = m.find(key);
    return found == m.end() ? std::string() : found->second.text;
}
}",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("pad::notes")
    generate!("pad::make_note")
    generate!("pad::text_at")
    movable!("pad::Note")
}

fn main() {
    let mut notes = ffi::pad::notes();
    assert!(notes.pin_mut().try_insert(&c_uint(1), ffi::pad::make_note("milk")));
    // The key is present, so the map keeps "milk".
    assert!(!notes.pin_mut().try_insert(&c_uint(1), ffi::pad::make_note("eggs")));
    assert_eq!(ffi::pad::text_at(&notes, 1).to_str(), Ok("milk"));

    assert!(!notes.pin_mut().insert_or_assign(&c_uint(1), ffi::pad::make_note("bread")));
    assert_eq!(ffi::pad::text_at(&notes, 1).to_str(), Ok("bread"));

    assert!(notes.pin_mut().erase(&c_uint(1)));
    assert!(notes.is_empty());
}
}
)
```

With the directive, `try_insert` and `insert_or_assign` take the value as a
`UniquePtr<V>`. C++ moves the object out of it into a new entry. For
`insert_or_assign` on a key already present, C++ move-assigns it over the
stored value. The moved-from object is destroyed before the call returns.
`try_insert` on a key already present moves nothing: the value is destroyed as
it was handed in. A null `UniquePtr` panics before anything reaches C++, with a
message such as `try_insert was handed a null UniquePtr<pad::Note>, so there is
no value to move into the map`.

`movable!` states that the class is nothrow move-constructible and nothrow
move-assignable. The generated C++ `static_assert`s both, so a false statement
fails the C++ build with a message naming the class, for example
`autocxx: movable! names pad::Note, which try_insert and insert_or_assign move
into the map, but its move constructor may throw or cannot be called`. A class
whose moves the compiler declares, such as one holding a `std::string`, a
`std::vector` or plain data, passes. A class which declares its own move
constructor or move assignment without `noexcept` fails.

Name the class in full as C++ spells it, enclosing classes included:
`movable!("ns::Outer::Value")`, not the flattened `ns::Outer_Value`. A
`movable!` is a build error unless some bound map has the class as its mapped
type, or a `std::list`, `std::deque`, `std::forward_list`, `std::multimap` or
`std::unordered_multimap` holds it as its element or mapped type. Where that
map's methods taking a key are withheld, for its key or its comparator or
hasher, the directive is accepted and the insertion stubs give that reason. An
abstract class, or one with no destructor autocxx may call, keeps the stubs,
which say why.

The same directive lets those standard containers take the class from a
`UniquePtr`, as [Class elements](iteration.md#class-elements) describes.
They only move-construct it, so there `movable!` needs nothrow move
construction alone.

### Maps of maps

A map whose mapped type is another map hands out the inner map: `get` and
`iter` give `&Inner` and `index_mut` gives `Pin<&mut Inner>`. The inner map
is the same Rust type as that specialization anywhere else, with all of its own
methods. A typedef of the inner map is a Rust alias of that type, as `Titles` is
here:

```rust,ignore,autocxx
autocxx_integration_tests::doctest(
"",
"#include <map>
#include <memory>
#include <string>
using Titles = std::map<std::string, int>;
using Shelves = std::map<std::string, Titles>;
inline std::unique_ptr<Shelves> library() {
    auto shelves = std::make_unique<Shelves>();
    (*shelves)[\"fiction\"][\"dune\"] = 2;
    (*shelves)[\"fiction\"][\"emma\"] = 1;
    (*shelves)[\"poetry\"][\"odes\"] = 4;
    return shelves;
}
inline int copies(const Titles& titles) {
    int n = 0;
    for (const auto& entry : titles) {
        n += entry.second;
    }
    return n;
}",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("library")
    generate!("copies")
    generate!("Titles")
    generate!("Shelves")
}

fn main() {
    let mut shelves = ffi::library();
    let fiction: &ffi::Titles = shelves.get("fiction").unwrap();
    assert_eq!(fiction.get("dune"), Some(&c_int(2)));
    assert_eq!(ffi::copies(fiction), c_int(3));

    let mut poems = shelves.pin_mut().index_mut("poetry").unwrap();
    assert!(poems.as_mut().try_insert("sonnets", c_int(3)));
    assert_eq!(poems.len(), 2);

    let mut total = 0;
    for (_, titles) in &*shelves {
        for (_, n) in titles {
            total += n.0;
        }
    }
    assert_eq!(total, 10);

    assert!(shelves.pin_mut().erase("poetry"));
    assert_eq!(shelves.len(), 1);
}
}
)
```

The outer map has no `try_insert` or `insert_or_assign`: a whole map cannot be
inserted. Fill an inner map in place through `index_mut` instead. A `movable!`
naming the class an inner map holds gives that inner map its insertion
methods.

The outer map has `erase` and `new` wherever C++ can destroy the inner map,
whatever comparator or hasher the inner map has. Destroying the inner map
destroys its keys, values, comparator or hasher, key equality and allocator, at
every depth. So the outer `erase` and `new` are withheld only where autocxx
cannot show C++ may destroy one of those, or where an inner map hashes a key
`std::hash` may not be enabled for.

A map as a key, a map inside a comparator, hasher or key equality and a map
inside a class template of your own all leave the map holding them unbound. So
does an inner map which does not bind itself.

### Enum keys and values

An enum key is taken as `&Enum` by every method taking a key, in a `std::map`
or a `std::unordered_map`. An enum mapped type is handed out by reference like
any other value: `get` answers `&V` and `index_mut` `&mut V`. `get_copied`
copies the value out instead, and `iter` copies an enum key or value out.
Insertion takes the enum by value.

```rust,ignore,autocxx
autocxx_integration_tests::doctest(
"",
"#include <map>
#include <memory>
#include <unordered_map>
enum class Colour { Red, Green, Blue };
inline std::unique_ptr<std::map<Colour, int>> paint_tins() {
    auto m = std::make_unique<std::map<Colour, int>>();
    (*m)[Colour::Red] = 4;
    (*m)[Colour::Blue] = 1;
    return m;
}
inline std::unique_ptr<std::map<int, Colour>> lockers() {
    auto m = std::make_unique<std::map<int, Colour>>();
    (*m)[1] = Colour::Green;
    return m;
}
inline std::unique_ptr<std::unordered_map<Colour, int>> shop_tins() {
    auto m = std::make_unique<std::unordered_map<Colour, int>>();
    (*m)[Colour::Green] = 6;
    return m;
}",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("paint_tins")
    generate!("lockers")
    generate!("shop_tins")
    generate!("Colour")
}

fn main() {
    use ffi::Colour;

    let tins = ffi::paint_tins();
    assert_eq!(tins.get(&Colour::Red), Some(&c_int(4)));
    assert_eq!(tins.get(&Colour::Green), None);
    let counts: Vec<(Colour, i32)> = tins.iter().map(|(colour, n)| (colour, n.0)).collect();
    assert!(counts == vec![(Colour::Red, 4), (Colour::Blue, 1)]);

    let mut lockers = ffi::lockers();
    assert!(lockers.get(&c_int(1)) == Some(&Colour::Green));
    assert!(lockers.get_copied(&c_int(1)) == Some(Colour::Green));
    assert!(lockers.pin_mut().try_insert(&c_int(2), Colour::Blue));
    let all: Vec<(i32, Colour)> = lockers.iter().map(|(n, colour)| (n.0, colour)).collect();
    assert!(all == vec![(1, Colour::Green), (2, Colour::Blue)]);

    let mut shop = ffi::shop_tins();
    assert_eq!(shop.get(&Colour::Green), Some(&c_int(6)));
    assert!(shop.pin_mut().try_insert(&Colour::Red, c_int(3)));
    assert_eq!(shop.iter().len(), 2);
}
}
)
```

A value C++ stored which is none of the enum's enumerators is handed over as
it is.

An enum which [keeps the checks](cpp_types.md#enums-which-keep-the-checks) -
a native Rust enum, an enum over `bool`, or one imported from another block -
is never handed out by reference, since its Rust type may not hold every value
C++ may store: `get` and `index_mut` are withheld for it as a mapped type.
`get_copied` and `iter` copy it out as an integer and match it against the
enumerators, and panic if C++ stored a value which is none of them. The
message names the value and the enum, for example
``C++ stored 7 in a `Outer::Kind`, which is not one of its enumerators``. An
enumerator of a native Rust enum which repeats an earlier one's value reads
back as the earlier one's variant, since that is the variant the Rust enum has
for the value. An enum over `wchar_t` is not copied out, as no integer converts
to `autocxx::c_wchar_t` on every target, so a map holding one as its mapped
type is not bound.

## Iteration

`iter` walks every entry. A `std::map` yields them in its comparator's order.
A `std::unordered_map` yields them in the hash table's order, which is
unspecified and may change when you insert.

Items are `(&K, &V)`: references to the key and value stored in the map, with
nothing copied. An enum key or enum value is the exception. It is copied out
as `get_copied` does, so the item is `(Enum, &V)`, `(&K, Enum)` or
`(Enum, Enum)`.

The iterator is an `ExactSizeIterator` and a `FusedIterator`. Each call to
`iter` makes one C++ allocation for the cursor. Items borrow the map rather
than the iterator, so an item may outlive the iterator it came from. The
iterator may not outlive the map, nor may an item holding a reference. Where
both the key and the value are enums, items are plain copies which may outlive
the map too. The iterator is not `Send`.

`for (key, value) in &map` yields the same items. `&Map` implements
`IntoIterator` exactly where `iter` exists. Through a `UniquePtr`, write
`&*map` or `map.as_ref().unwrap()`.

Other C++ types with `begin` and `end`, such as a class holding a `std::list`,
can be walked the same way once named in
[`iterable!`](iteration.md). Naming a map there changes nothing. A `std::set`,
`std::list`, `std::deque` and the other containers
[Standard containers](iteration.md#standard-containers) lists iterate with no
directive.

`std::multimap` and `std::unordered_multimap` are among those containers, not
maps in the sense of this chapter. They have `contains`, `count` and `get_all`, as
[Looking up a key](iteration.md#looking-up-a-key) describes, but no `get`.
They have `insert`, `erase` and `clear`, as
[Changing a container](iteration.md#changing-a-container) describes, but no
`try_insert` or `insert_or_assign`. Their items are the pairs they hold rather than `(&K, &V)`: see
[Multimaps](iteration.md#multimaps).

`iter` is withheld for the same key and mapped types as the methods taking a
key. It stays where only the comparator, hasher or key equality withholds those
methods, since walking a map compares no keys. An enum key whose ordering,
hashing or equality the program replaces keeps `iter` for the same reason.

## Withheld methods

When autocxx cannot generate a method it puts a stub with the same name in its
place. The documentation of the map type itself lists the methods it does
have. The stub is a private associated function taking an
`autocxx::BindingGenerationFailure` argument. Its documentation says why the
method is missing. Calling `m.get(&k)` on such a map fails to compile with
error `E0599` (no method named `get`). Calling a withheld `Map::new()` fails
with `E0061`. The map itself still binds, along with the functions which take
it.

To read the reason, look at the generated bindings in your IDE or run
`cargo doc --document-private-items` (see [Workflow](workflow.md#how-can-i-see-what-bindings-autocxx-has-generated)).
A stub reads like this:

```rust,ignore
/// autocxx bindings couldn't be generated: the comparator `ByDesc` is not
/// std::less<Key>; autocxx cannot establish that it does not throw or how it
/// orders keys, so the methods taking a key are generated only for the default
/// comparator
fn get(_uhoh: autocxx::BindingGenerationFailure) {}
```

`get_str` and `get_copied` are different. Where they do not apply there is no
stub at all: `get_str` exists only for a `std::string` key and `get_copied`
only for an enum mapped type.

These are the reasons you will meet for the methods other than `new`:

| Reason | What it withholds |
| ------ | ----------------- |
| A comparator other than `std::less<Key>`, such as `std::greater<Key>`, or the transparent `std::less<>` | the methods taking a key |
| A hasher other than `std::hash<Key>`, including `std::hash` of another type | the methods taking a key |
| A key equality other than `std::equal_to<Key>`, or the transparent `std::equal_to<>` | the methods taking a key |
| An enum key of a `std::map` with an `operator<` or `operator<=>` of its own, or a `std::less` specialization the program declares for it | the methods taking a key |
| An enum key of a `std::unordered_map` with an `operator==` of its own, or a `std::hash` or `std::equal_to` specialization the program declares for it | the methods taking a key |
| A partial specialization of `std::less`, `std::hash` or `std::equal_to`, or one over a type autocxx cannot read | the methods taking a key, for every enum key it might apply to |
| A `float`, `double`, `char`, pointer, class, `std::vector` or `std::pair` key | the methods taking a key and `iter` |
| A mapped enum which [keeps the checks](#enum-keys-and-values) | `get` and `index_mut`; use `get_copied` |
| A class mapped type no `movable!` names | `try_insert` and `insert_or_assign` |
| An abstract mapped class, or one with no destructor autocxx may call | `try_insert`, `insert_or_assign` and `erase` |
| A mapped class taken from another block with `extern_cpp_type!` | `try_insert`, `insert_or_assign` and `erase` |
| A map as the mapped type | `try_insert` and `insert_or_assign` |
| An inner map C++ cannot destroy | `erase` |
| An allocator other than `std::allocator<std::pair<const Key, T>>`, such as a class of your own | `try_insert`, `insert_or_assign` and `erase` |
| A `char`, pointer, `std::vector`, `std::pair` or `const` mapped type | the methods taking a key and `iter` |
| A mapped class autocxx does not bind, or one you `block!` | the methods taking a key and `iter` |
| The `unsafe_references_wrapped` safety policy | the methods taking a key; `iter` too, unless the key and mapped type are both enums |

`new` has reasons of its own. It is withheld for:

* the map's own comparator, hasher or key equality other than the standard
  library's default (`std::less<>` and `std::equal_to<>` count as defaults
  here);
* a class key of a `std::unordered_map`, since `std::hash` may not be enabled
  for the class;
* an enum key for which the program declares a specialization of `std::less`,
  `std::hash` or `std::equal_to`, or might through a partial specialization,
  since autocxx cannot tell whether it can be default-constructed;
* a key or mapped type autocxx cannot show C++ can destroy: a class with no
  usable destructor, a class autocxx does not bind or one taken from another
  block with `extern_cpp_type!`, alone or inside a
  `std::pair`, a `const` type, a `std::vector` or an inner map;
* an inner map holding a functor or allocator class autocxx cannot show C++
  can destroy, or hashing a key `std::hash` may not be enabled for.

A `std::pair` or `const` mapped type, or a `std::pair` key of a `std::map`,
does not withhold `new` by itself: C++ destroys it as it destroys the types
inside it.

A comparator or hasher of your own may throw, which a method taking a key
cannot allow, so those methods are left out while `iter` stays. `new` is left
out because autocxx cannot tell whether your comparator or hasher can be
default-constructed.
An allocator of your own runs your code each time an entry is inserted or
erased. autocxx cannot see that code, so `try_insert`, `insert_or_assign` and
`erase` are left out. Lookups and `iter` allocate nothing through it and stay.
A map ordered by `std::greater`, `std::less_equal` or `std::greater_equal`
has the same methods and the same stubs. Over `std::greater`, `iter` walks the
entries in descending order.

A `std::map` orders an enum key with the built-in `<`. A `std::unordered_map`
hashes it with the standard library's `std::hash` and compares it with the
built-in `==`. The built-in operators never throw. The program can replace them
for an enum:

* with a user-declared `operator<` (or, from C++20, `operator<=>`), for a
  `std::map`;
* with a user-declared `operator==`, for a `std::unordered_map`;
* with a specialization of `std::less`, `std::hash` or `std::equal_to` it
  declares for the enum.

A replacement may treat keys differently or throw, so the methods taking a key
are withheld.

If such an operator is hidden from autocxx's parse, the C++ build fails at a
`static_assert` where it may throw, with the message `autocxx: the map's key
type has an operator< which may throw` (or `operator==`). On libc++ and
libstdc++ a hidden `std::hash` specialization which may throw fails the build
the same way, with `autocxx: the map's hasher may throw`. A hidden
specialization of `std::less` or `std::equal_to` is not caught.

## `std::unordered_map`

A `std::unordered_map` binds like a `std::map` with the same methods. These
are the differences:

* `iter` yields entries in an unspecified order, which inserting may change.
* An enum key loses the methods taking a key to a replaced `operator==`,
  `std::hash` or `std::equal_to` rather than `operator<` or `std::less`.
* A class key gets no `new`, since autocxx cannot tell whether `std::hash` of
  the class is enabled.
* The hasher and key equality play the part of the comparator. Anything other
  than `std::hash<Key>` and `std::equal_to<Key>` withholds the methods
  taking a key; `std::equal_to<>` still gets `new`.

```rust,ignore,autocxx
autocxx_integration_tests::doctest(
"",
"#include <memory>
#include <string>
#include <unordered_map>
inline std::unique_ptr<std::unordered_map<std::string, double>> prices() {
    auto m = std::make_unique<std::unordered_map<std::string, double>>();
    (*m)[\"tea\"] = 2.5;
    (*m)[\"milk\"] = 1.25;
    return m;
}",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("prices")
}

fn main() {
    let mut prices = ffi::prices();
    assert_eq!(prices.get("tea"), Some(&2.5));

    assert!(prices.pin_mut().insert_or_assign("bread", 3.0));
    *prices.pin_mut().index_mut("bread").unwrap() += 0.5;

    let mut all: Vec<(String, f64)> = prices
        .iter()
        .map(|(name, price)| (name.to_string_lossy().into_owned(), *price))
        .collect();
    all.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        all,
        [
            ("bread".to_string(), 3.5),
            ("milk".to_string(), 1.25),
            ("tea".to_string(), 2.5),
        ]
    );
}
}
)
```

## Behaviour to know about

### Borrows

`get`, `get_str`, `index_mut` and `iter` hand out references into the map's
own nodes. Each reference borrows the map, so Rust will not let you drop the
map, pass it to C++ as `Pin<&mut>` or call a mutating method while one is
live. What `get` and `iter` hand out is read-only. Two results of `index_mut`
cannot be live at once.

C++ is outside the borrow checker. While a reference is live, C++ must not
change or destroy the map behind it.

### Exceptions and allocation failure

The C++ behind the map methods does not throw, apart from allocating. The
methods taking a key exist only where finding a key cannot throw, as
[above](#withheld-methods). Where C++ has to allocate - `new`, `iter`'s
cursor, the `std::string` built from a Rust string key and the entries
`try_insert` and `insert_or_assign` make - a failed allocation aborts the
process.

A C++ function which returns a map by value and is marked
[`throws!`](exceptions.md) hands back `Result<UniquePtr<Map>, autocxx::Exception>`.

### Map types in signatures are checked

autocxx reads your header with clang. The compiler which builds the generated
C++ may read it differently: another compiler, other macros or another
standard library can give a parameter a different map type. Where a bound
function or method takes or returns a map, the generated C++ asserts that each
such parameter and return has the map type autocxx bound. A mismatch fails the
C++ build with a message naming the function and the position, for example
`autocxx bound parameter 0 of ::count as const std_map_int_int_..._AutocxxConcrete&`.
You need do nothing to get this.

The check needs the function's name to denote that one function. It is left
out, with no message, for:

* an overloaded function, or one sharing its name with a function template or
  a using-declaration;
* a function in an unnamed namespace, or sharing its name with one there;
* a variadic or deprecated function;
* a function with an attribute which may stop C++ taking its address;
* a method sharing its name with another member, or inherited from a base.

### MSVC and mapped classes it cannot destroy

A map whose mapped class has a private or deleted destructor still binds, with
the methods the [table above](#withheld-methods) leaves it. MSVC warns about
such a map wherever C++ uses it, in your own code as in the code autocxx
generates: warning C4624 says the destructor of the map's
`std::pair<const Key, V>` was implicitly defined as deleted. autocxx cannot
avoid it, since any call on the map makes the compiler look at that pair. If
your build treats warnings as errors, disable C4624 for the file which compiles
the generated C++.

### Two `include_cpp!` blocks

Two `include_cpp!` blocks may bind the same map specialization, each owning
it in a `UniquePtr` if it likes. Each block declares its own Rust type for it,
so `ffi::Map` and `ffi2::Map` are distinct types, each with methods of its own.
The same holds for any other instantiation and for a holder of one.

To share one map type instead, name it with `concrete!` in one block and
import it into the others with `extern_cpp_opaque_type!("std::map<int, V>",
crate::ffi::Map)`. Every block then hands out `ffi::Map`, with the methods
and the ownership support the defining block generates and no others, as
[Generic types](cpp_types.md#in-several-include_cpp-blocks) describes, along
with what two blocks still cannot share. A map the importing block binds may
hold the imported map as its mapped type, and `get` hands it out as
`ffi::Map`.

A class generated in two blocks is another matter. Its smart-pointer support is
then defined twice, which GNU ld, lld and the MSVC linker reject, so the build
stops with an error naming the class, the blocks and the import to write
instead. A map over a class generates the class in its block with no
`generate!` for it, so a map in a second block over a class the first block
generates defines that support twice as well. That case is a warning rather
than an error, naming the same import. It fails to link on Linux and
Windows.

Generate the class in one block and import it into the others with
`extern_cpp_type!`, as [Large codebases](large_codebase.md) describes:

```rust,ignore
include_cpp! {
    #include "store.h"
    safety!(unsafe_ffi)
    generate!("V")
}
include_cpp! {
    #include "store.h"
    name!(ffi2)
    safety!(unsafe_ffi)
    generate!("filled") // returns a std::map<int, V>
    extern_cpp_type!("V", crate::ffi::V)
}
```

The second block's map then hands out the first block's `ffi::V`, which every
function of the first block takes. `get`, `index_mut`, `iter` and
`for (key, value) in &map` work, as do `len` and `is_empty`. `try_insert`,
`insert_or_assign`, `erase` and `new` are stubs saying why: each needs to know
how C++ moves or destroys the class, which the importing block does not. Insert
into maps in the block which generates the class, with its `movable!`.

An enum imported this way, as the key or the mapped type, works as one the
block generates, `new` included, but keeps the checks: the map copies it out
and checks it against its enumerators, as
[Enum keys and values](#enum-keys-and-values) describes, and hands out no
reference to it. The enumerators and the underlying type autocxx checks
against come from the map's block's headers, while the Rust type is the other
block's. Both blocks must therefore
see the same definition of the enum, as `extern_cpp_type!` always requires of
the type it imports.

`exclude_impls!()` in the second block, with no import, also links. That block
then generates no `UniquePtr` or `CxxVector` support for any type. Its map
hands out `ffi2::V`, a Rust type distinct from `ffi::V`.

### `concrete!`

[`concrete!`](https://docs.rs/autocxx/latest/autocxx/macro.concrete.html) gives
a map specialization a name of your choosing, which keeps the whole surface
above. `concrete!("std::map<int, Item>", ItemsById)` names the map whether a
signature spells it `std::map<int32_t, Item>` or writes out its comparator and
allocator:

```rust,ignore
include_cpp! {
    #include "store.h"
    safety!(unsafe_ffi)
    generate!("Store")
    concrete!("std::map<int, Item>", ItemsById)
}

let by_id: &ffi::ItemsById = store.by_id();
let item = by_id.get(&c_int(2));
let empty: cxx::UniquePtr<ffi::ItemsById> = ffi::ItemsById::new();
```

The iterator `iter` returns is `ffi::ItemsById_autocxx_iterator`. See
[Naming an instantiation](cpp_types.md#naming-an-instantiation-concrete) for
what else the directive does and refuses.

### `unsafe_references_wrapped`

Under `safety!(unsafe_references_wrapped)` C++ references pass between Rust and
C++ as `CppRef`. The methods taking a key take the key as a plain Rust
reference: `&K`, or for a `std::string` key an `autocxx::StringParam`, which
only references implement. `iter` hands out plain references into the map. So every method but
`len`, `is_empty` and `new` is withheld under this policy, each stub saying
which of these applies. The exception is `iter` over a map whose key and mapped
type are both enums: it copies both out, so it exists. `get_str` is absent with
no stub. Functions which take the map still bind and take it as a `CppRef`.
