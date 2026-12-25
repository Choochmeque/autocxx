<!-- description: More C++ that autocxx binds: #define constants, global variables, static data members, volatile data, string constants, std::function and doc comments. -->

# Other C++ features

You can make Rust subclasses of C++ classes - as these are mostly used to
implement the Observer pattern, they're documented under [calls from C++ to Rust](rust_calls.md).

## Preprocessor symbols

A `#define` whose value is a number, a character or a string appears as a Rust
constant. Name it in a `generate!` directive like anything else:

```cpp
#define MAX_USERS 64
#define TIMEOUT -1
#define MASK (1 << 3)
#define NEXT (MAX_USERS + 1)
#define RATIO 1.5
#define VERSION "2.1"
```

```rust,ignore
assert_eq!(ffi::MAX_USERS, 64);      // u32
assert_eq!(ffi::TIMEOUT, -1);        // i32
assert_eq!(ffi::MASK, 8);            // the expression's value
assert_eq!(ffi::NEXT, 65);
assert_eq!(ffi::RATIO, 1.5);         // f64
assert_eq!(ffi::VERSION, b"2.1\0");  // &[u8; 4], with its terminating NUL
```

* An integer expression has the value C++ gives it. Its literals have the types
  their suffix, base and value give them, and an unsigned one wraps at its
  width: `(~0U)` is 4294967295, `(1 << 31)` is negative and `(1ULL << 63)` is
  2<sup>63</sup>. Below C++20, `cl.exe` agrees on every literal only with
  `/permissive-`: without it `4294967295` is an `unsigned long`, so
  `(4294967295 + 1)` is 0 in your C++ and 4294967296 in Rust.
* The constant's type comes from that value: `u32` where it fits and is not
  negative, `i32` where it is negative and fits, `u64` or `i64` where it needs
  the width. So a suffix such as `u` or `LL` widens no constant on its own.
* An integer divided by zero has no value and no constant, nor has `%` on a
  floating-point number, as in `(5.5 % 2)`. A character is a `u8`.
* A string is a byte array with a terminating NUL added, so it converts with
  [`CStr::from_bytes_with_nul`](https://doc.rust-lang.org/std/ffi/struct.CStr.html#method.from_bytes_with_nul)
  unless it holds a NUL of its own. A wide string (`L"..."`, `u"..."`) arrives
  as UTF-8 bytes, not as C++ stores it.
* A macro may use other macros, as `NEXT` does, also ones defined after it.
  Their names are replaced by their tokens, as C++ does: with
  `#define SUM 1 + 2`, `(SUM * 3)` is `7`. One whose expansion is longer than
  16384 tokens stands as its value instead, as if it were parenthesized, so
  precedence may differ from C++ where another macro uses it.
* A macro may use the compiler's own macros and those you pass with `-D` too,
  as in `#define LARGEST __INT_MAX__`. These give no constants themselves.
* A macro whose value the parser cannot work out does not appear: one taking
  arguments (`#define SQUARE(x) ((x) * (x))`), one with a cast in it
  (`#define FLAG ((unsigned char)7)`), `true` and `false`, one naming a
  function, a variable or a type, and one with no value. Give C++ a
  `constexpr` variable or an inline function of that value and bind that.
* A macro defined more than once has its last definition, for itself and for
  the macros that use it: `#define LIMIT 1`, `#undef LIMIT`,
  `#define LIMIT 2` gives `ffi::LIMIT` as `2`. A definition inside a skipped
  `#if` block does not count.
* The parser does not see `#undef`. A macro undefined and not defined again
  keeps its last definition, for itself and for the macros that use it, though
  C++ code after your headers can no longer use it.

### `#ifdef`

Your headers are read with the macros you pass, so code inside `#ifdef FOO` is
bound when `FOO` is defined and absent when it is not. `autocxx` is told about
the build twice, once for reading the headers and once for compiling the
generated C++: give both the same definition.

There is no Rust `#[cfg]` made from a C++ macro[^ifdef]. Where Rust code must
follow one, decide it once in `build.rs` and tell all three:

```rust,ignore
let with_foo = std::env::var_os("CARGO_FEATURE_FOO").is_some();
let clang_args: &[&str] = if with_foo { &["-DFOO"] } else { &[] };
let mut build = autocxx_build::Builder::new("src/main.rs", &[&include_path])
    .extra_clang_args(clang_args)    // reading the headers
    .expect_build();
if with_foo {
    build.define("FOO", None);       // compiling the generated C++
}
build.compile("my-bindings");
```

A Cargo feature already is a `cfg`, so Rust code which uses what `FOO` enables
is written under `#[cfg(feature = "foo")]`. For a definition which is not a
feature, print `cargo:rustc-cfg=foo` from `build.rs`, with
`cargo:rustc-check-cfg=cfg(foo)` beside it.

[^ifdef]: [google/autocxx#57](https://github.com/google/autocxx/issues/57) proposes it.

## Variables and constants

A `const` C++ variable whose value the compiler knows - `const int kMax = 4;`
or `constexpr double kPi = 3.14;` - appears as a Rust `const`, so you can use
it anywhere. A variable C++ may assign is never a constant, whatever it was
initialized with: `inline int count = 3;` holds 3 only until C++ assigns it.
Static data members of a class are described [below](#static-data-members).

A variable which instead lives at some address, such as one C++ may assign or
one of [POD](cpp_types.md) struct type, appears as a Rust `static`. So does one
of a pointer to a built-in type such as `const char*`, and one whose type is
a typedef of a type which would appear this way. Reading it is `unsafe`,
because C++ may be changing it at the same time:

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"
const Point ORIGIN = Point { 0, 0 };
",
"#include <cstdint>

struct Point {
    uint32_t x;
    uint32_t y;
};

extern const Point ORIGIN;
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate_pod!("Point")
    generate!("ORIGIN")
}

fn main() {
    assert_eq!(unsafe { ffi::ORIGIN.x }, 0);
}
}
)
```

A `static` of this kind links against the variable's symbol, which is why
the header above says `extern` and the definition lives in a `.cc` file.

The C++ file `autocxx` generates includes the header, so a variable the header
itself defines with external linkage - `extern const int kMax =
compute_max();` - is defined in that file too. That is the one definition
while no other file includes the header. One more file including it defines
the variable a second time, which C++ forbids and which a linker may report as
a duplicate symbol. A header only `include_cpp!` includes may define a variable
this way; a header other files include too should declare the variable
`extern` there and define it in a `.cc` file. The same holds for a function
the header defines without `inline`.

A namespace-scope variable which is `static`, or which is `const` without
`extern`, has internal linkage instead: every file including the header has
an object of its own, and none has a symbol other files can link against. A
constant of that kind whose value the compiler does not know - `const int
kLimit = compute_limit();` - appears as a *function* of its own name,
`ffi::kLimit()`, which reads the copy in the C++ file autocxx generates. A
scalar, an enumeration, a pointer of the kind a `static` above may be or a
[POD](cpp_types.md) class comes back as a copy, which is `unsafe` for a POD
class since C++ may write a `mutable` member of it. Another class comes back
as the holder described below, on the terms a variable of non-POD type has.
Being that file's copy shows:

* Its address is not the address C++ code in any other file sees.
* Its initializer runs once for each file. An initializer which gives a
  different result each time, such as one reading a counter or a clock, may
  leave the generated file's copy holding a value no other file's has.
* Each `include_cpp!` block generates a file of its own, with a copy of its
  own.

A variable with internal linkage which C++ may assign, `static int count;`, is
not bound: Rust could reach only the generated file's copy, and an assignment
to it would be seen by no other file. A variable in an anonymous namespace has
internal linkage, so it binds by the name of the enclosing scope where it is
`const` and not where C++ may assign it; see
[anonymous namespaces](naming.md#anonymous-namespaces).

A variable of non-POD type is reached differently, because there is no
non-POD value `autocxx` can hand Rust at all. Such a variable appears as a
*function* of its own name - `ffi::BOB()` - which returns an opaque holder
standing for a `const` reference to it. The holder's `get()` gives you the
address of the variable itself; nothing is copied, so the type need not be
copy-constructible and what you read is whatever C++ has most recently written
there.

```rust,ignore
let bob = ffi::BOB();
let bob = unsafe { &*bob.as_ref().unwrap().get() };
assert_eq!(bob.get().as_ref().unwrap().to_str().unwrap(), "hello");
```

One assumption comes with the `unsafe`. Rust requires that an object does not
change while Rust holds a reference to it, and `autocxx` has no way to enforce
that on the C++ side. Reading a variable which C++ mutates concurrently is
undefined behaviour, and so is reading one whose value C++ changes through a
`mutable` member of an otherwise `const` object - legal C++, but not something
you can expose this way. Use a getter function for anything C++ writes to.

A `thread_local` variable has an object for each thread, which no symbol
Rust links against can name. It appears as a function of its own name which
returns a raw pointer to the calling thread's object: `*const T` where C++
declared it `const`, `*mut T` otherwise. The pointer is valid on the calling
thread until that thread exits, and reading or writing through it is
`unsafe`. Only the thread which asked for the pointer may use it: a raw
pointer is neither `Send` nor `Sync`, which stops it moving to another
thread as a pointer but not as an address. Another thread calls the function
for its own. A `thread_local` function pointer is read and written as any
other variable of function pointer type is, on the calling thread's object.

```rust,ignore
let mine: *mut i32 = ffi::tl_count();
unsafe { *mine = 10 };
let theirs = std::thread::spawn(|| unsafe { *ffi::tl_count() }).join();
```

A `static thread_local` constant is read the same way, through the generated
file's copy; one C++ may write is not bound, as no variable with internal
linkage C++ may write is.

### Static data members

The public static data members of a class come with the class: naming the
class in `generate!` or `generate_pod!` is enough.

* A `const` member whose value the compiler knows - `static constexpr int SIZE
  = 4;`, `static const int LIMIT = 9;` - is an associated constant,
  `ffi::Anna::SIZE`.
* Any other member is read through an associated function of its own name,
  `ffi::Anna::counter()`. A member of a scalar, enumeration, pointer or POD
  type comes back as a copy; a member of any other type comes back as the same
  holder a non-POD variable's function returns, referring to the member itself.
  Reaching the member through that holder's `get()` is `unsafe`.
* A member of a scalar, enumeration or pointer type which C++ may assign also
  has `set_counter(value)`. A POD class member has no setter, since assigning
  one calls an operator which may be deleted.
* A `thread_local` member's function returns a pointer to the calling
  thread's object, as a `thread_local` variable's does.
* Copying or assigning a member C++ may write is `unsafe`, since C++ may be
  writing it on another thread. Copying a POD class member is `unsafe` even
  where it is `const`, as C++ may write a `mutable` member of it. Copying a
  `const` scalar, enumeration or pointer member is safe.

```rust,ignore,autocxx,hidecpp
autocxx_integration_tests::doctest(
"
int Anna::counter = 1;
",
"#include <cstdint>

struct Anna {
    uint32_t a;
    static constexpr int SIZE = 4;
    static int counter;
};

inline int read_counter() { return Anna::counter; }
",
{
use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("Anna")
    generate!("read_counter")
}

fn main() {
    assert_eq!(ffi::Anna::SIZE, 4);
    unsafe {
        assert_eq!(ffi::Anna::counter(), c_int(1));
        ffi::Anna::set_counter(c_int(2));
    }
    assert_eq!(ffi::read_counter(), c_int(2));
}
}
)
```

A member C++ code outside the class may not name - `private` or `protected` -
is left out. One `autocxx` cannot bind - an array, a reference, a `volatile` member, or one
whose type has no Rust counterpart - is listed on the class with the reason.

A member named after a Rust keyword takes the name with an underscore
appended, as a method does: `static const int type` is `ffi::Anna::type_`.
Where the class has a member spelled `type_` as well, that one keeps the name
and the keyword's becomes `type_1`.

bindgen also generates each member beside its class under a joined name,
`Anna_SIZE`, and `generate!("Anna_SIZE")` still binds that name as a variable
at namespace scope, with the limits a variable there has. Where a variable at
namespace scope, or another member, already has the joined name, the member's
is numbered, `Anna_SIZE1`, and `Anna_SIZE` is the other one.

The static data members of a class template come with an instantiation named
by [`instantiable!`](cpp_types.md#generic-templated-types), on the same terms:
`ffi::BoxInt::count()`. A `const` member is read through a getter rather than
as an associated constant, and the getter is `unsafe` as a mutable member's
is, since an explicit specialization may give the member a value of its own or
declare it without `const`. As for the template's member functions, the
directive is your word that the instantiation declares each member as the
class template does. A member whose type names the template's parameters,
`static T zero;`, or the template itself, is listed on the instantiation with
the reason, and so is one whose type has a function pointer in it.

## `volatile`

Rust has no `volatile` type. It has volatile *accesses* -
[`read_volatile`](https://doc.rust-lang.org/std/ptr/fn.read_volatile.html) and
[`write_volatile`](https://doc.rust-lang.org/std/ptr/fn.write_volatile.html) -
and nothing in a type or a signature carries the promise that a read may not be
cached, reordered or elided. So a C++ declaration mapped straight onto a Rust
type loses it: `autocxx` would have to generate a volatile *access*, and where
it cannot, the binding does not keep what the qualifier says.

The dividing line is *where the read happens*. C++ performing the access keeps
the promise; an ordinary Rust load of a plainly mapped type does not. Rust can
keep it too, but only through a type which says so - which is what the handle
below is for, in the one position where Rust is the side doing the reading.

**Refused, by name.** A `volatile` variable, a field of a `generate_pod!`
struct, and a template argument. In each of these Rust would end up doing the
access itself - a re-exported `static` is read by ordinary Rust loads, a POD
struct's fields are ordinary Rust fields - or, for a template argument, the
qualifier would simply be dropped from the C++ `autocxx` writes, naming a
different specialization. Each refusal says what to do instead, and it is
usually the same thing: write a C++ function which performs the volatile access,
and bind that.

The variable case is the one worth knowing about, because binding it looks
harmless and is not. `extern const volatile int status;` is how a read-only
hardware register is declared, and the `const` alone would make it an immutable
Rust `static` - which the compiler may constant-fold reads of, the exact
opposite of what `volatile` asked for.

**Bound, and honestly - where the value is a scalar.** A `volatile` data member
of built-in, enumeration or pointer type keeps its getter. The C++ `autocxx`
generates for it is `obj.member`, and reading a `volatile` glvalue *is* a
volatile access - so the read happens in C++, once per call, and what crosses to
Rust is the copy it produced. Its setter is honest the same way: the store
happens in C++, once per call.

A member of class type is refused instead, whichever shape its getter would
take. C++ copies a class by calling a constructor, and an implicitly declared
copy constructor takes `const T&` or `T&` - neither of which a `volatile T`
binds to - so `obj.member` does not compile for one however copyable it
otherwise is. A borrowed getter is no better: it hands Rust a reference and lets
Rust do the reading.

A `volatile` **return** of scalar type is bound through a wrapper. A
cv-qualified return type is part of a function's type and `cxx` declares a
function by taking its address, so `int (*f$)() = ::f;` does not compile for a
`volatile int f()`. `autocxx` already meets this for a `const` return and
answers it the same way: its own wrapper returns the unqualified type and calls
through.

A class-type `volatile` return is refused. The wrapper would have to
copy-initialize a `T` from a `volatile T`, which needs a constructor C++ does
not implicitly declare, and so does not compile at C++14 - the standard
`autocxx` generates its C++ against. C++17 initializes the result directly and
would accept it, but the refusal is pinned to that floor rather than to whichever
standard you happen to compile with.

A **by-value parameter** binds as if the qualifier were not there, because as
far as C++ is concerned it is not: a top-level cv-qualifier on a parameter is
no part of a function's type, so `void f(volatile int)` and `void f(int)` are
one function.

A struct with a `volatile` member is still usable, whichever of these applies;
it simply cannot be `generate_pod!`.

Its *constructors* depend on what the member is, though, because C++'s do. A
`volatile` member of scalar type changes nothing: C++ copies a scalar by reading
it. A `volatile` member of **class** type deletes the enclosing class's
implicitly declared copy and move constructors unless some constructor of the
member's type accepts the qualified source, because copying the member means
direct-initializing it from a `const volatile` source and an implicitly declared
`M(const M&)` will not bind to one. `autocxx` reports that rather than offering
constructors whose generated C++ could not compile, and says which member is
responsible.

The copy can be had back: declare a constructor on the member's own type taking
`const volatile M&`, which is the one reference the source of a copy binds to.
That constructor does not bring the move back with it. A move reads a `volatile
M` *rvalue*, and an lvalue reference binds to an rvalue only where it is `const`
and not `volatile`, so `M(const volatile M&)` cannot take one.

`autocxx` withdraws the move in every case, which is more conservative than C++:
a member type declaring `M(volatile M&&)`, or a constructor template which would
accept the source, does keep the enclosing move constructor in C++, and neither
is something `autocxx` can see. The reason for withdrawing anyway is that
claiming the move is not the safe error. Writing `std::move` on a class whose
move constructor C++ has deleted is not itself an error - a *defaulted* move
constructor defined as deleted is skipped during overload resolution, and the
copy constructor runs instead where the class has a usable one - so a wrongly
claimed move compiles
quietly, performs a copy, and stops compiling as soon as another member has no
copy constructor to fall back on.

**Bound through a handle - a pointer or reference *to* something `volatile`.**
`volatile int*` and `volatile int&` are where the qualifier is most often used
in real headers, and they are the one position in which *Rust* performs the
access. There is no Rust pointer type which carries the promise, so `autocxx`
hands over one which does: `autocxx::VolatilePtr<T>`, whose `read` and `write`
are `read_volatile` and `write_volatile`.

```cpp
volatile uint32_t* uart_status();
void configure(volatile uint32_t* reg);
```

```rust,ignore
let reg = unsafe { ffi::uart_status() };
let flags = unsafe { reg.read() };
unsafe { reg.write(flags | 1) };
unsafe { ffi::configure(reg) };
```

The handle is the currency in both directions, so what one function returns
goes straight into another which takes it. `autocxx::VolatilePtr::new` makes
one from an address Rust already knows - `0x4000_0000 as *mut u32` - and
`as_raw` gets the address back out.

A `const volatile` pointee - how a status register the program may read but not
write is declared - becomes `autocxx::VolatileConstPtr<T>`, which has no
`write`.

Three things are worth knowing about the handle. It is deliberately not `&T`:
a Rust shared reference promises the referent does not change while it lives,
which is the one thing a hardware register is guaranteed to do, so a reference
here would be a false statement to the compiler rather than merely a lost
guarantee. `read` and `write` are `unsafe`, because whether the address is
valid is C++'s business and `autocxx` cannot check it. And a volatile access is
*not* an atomic one and carries no ordering relative to anything but other
volatile accesses: concurrent access from another thread is a data race exactly
as it would be otherwise, and
[`core::sync::atomic`](https://doc.rust-lang.org/core/sync/atomic/) is what to
reach for when synchronization is what you want.

The handle appears only where the pointee is of built-in type, because that is
where Rust is the side reading it. `read` is a `read_volatile`, which needs a
`Copy` type: a class is not, and a native Rust enum for a C++ enumeration is
not either, so an enumeration pointee is left out whatever its style. (A
`volatile` enumeration *member* is bound, because there C++ does the
copying.) A pointer-valued pointee is left
out for a second reason - a qualifier written on a pointer binds to the
declarator rather than reading left to right, so `T* const volatile` is not
`const volatile T*`, and the generated C++ cannot name it by putting the
qualifiers in front.

Any other pointee - a class, an enumeration or a pointer - is one C++ reads,
so a *parameter* of that kind binds as the plain pointer or reference it would
be without the qualifier. Calling it is `unsafe`, since what Rust lends is an
address. The generated C++ casts the qualifier back on before the call, so that
an overload declared without it is not called instead. That holds for a copy
constructor taking `const volatile T&` and a move constructor taking
`volatile T&&` too: a copy or move calls them rather than a constructor
template beside them. Any other rvalue reference to such a pointee is refused,
since binding it without the qualifier would call an overload taking `T&&`.
`returns_borrow_from!` cannot name such a parameter: the bridge receives it as
an address, which carries no lifetime. A Rust subclass cannot
override a virtual method with a `volatile` pointee or referent of any kind, as
the override would be handed the object without the qualifier.

A *return* of that kind is refused. What comes back is C++'s own `volatile`
storage, which nothing Rust can hold keeps volatile: a Rust reference would
promise the object does not change while it lives, a plain pointer would be
read with ordinary loads and a member function called through either names the
object without the qualifier, which C++ makes undefined. Bind a C++ function
which performs the access itself.

A public data member of such a pointer type follows the same two rules, its
getter being a return and its setter a parameter. `volatile uint32_t* reg;`
gets a getter returning `autocxx::VolatilePtr<u32>` and a setter taking one;
`volatile Regs* regs;` gets the setter only.

Inside the signature of a `std::function` or of a function pointer, a pointee
or referent qualified `volatile` is refused, because a closure has no place for
the handle: it would be handed the plain pointer. The one exception is a
function pointer's pointer to a `volatile` class, enumeration or `void`, which
binds as the plain pointer a parameter of that type gets. Reading through it
from Rust is an ordinary load rather than a volatile one.

A qualifier written on a type alias is read as if it were written at the use.
With `typedef volatile uint32_t Reg;`, a `Reg*` or a `Reg&` is handed over as
the `VolatilePtr<u32>` the written-out form gets, and so is a parameter of type
`P` where `using P = volatile uint32_t*;`. A data member declared `Reg status;`
is a `volatile` member: its struct cannot be `generate_pod!`, and under
`generate!` it gets the getter or the refusal described above. `const` is read
the same way: with `typedef const int CInt;`, a `CInt&` is a `&c_int`.

**Refused - a `volatile` further down.** The handle covers one level: the
pointer or reference whose own pointee is `volatile`. A qualifier beneath that,
as in `volatile uint32_t**` or `volatile uint32_t*&`, is refused, written out
or reached through an alias, and so is every return type which has one. `cxx`
cannot write the qualifier at that depth, so the generated C++ would declare
the type without it, and C++ does not convert a `T**` to a `volatile T**`.
Bind a C++ function which goes down the levels itself and deals in the
one-level `volatile T*`:

```cpp
volatile uint32_t** register_bank();
inline volatile uint32_t* register_at(int i) { return register_bank()[i]; }
```

A field of a POD struct is not a signature, and `volatile uint32_t** bank;`
binds there as the pointer it is.

One shape of parameter does bind: one in which every level above the qualifier
is `const`, such as `volatile uint32_t* const*` or `volatile uint32_t* const&`.
That is the conversion C++ does make, and `autocxx` generates a wrapper which
relies on it. The parameter arrives as a plain `*const *mut u32` or `&*mut u32`,
with no handle and nothing in the Rust type to say what the innermost pointee
is. C++ reading through it performs volatile accesses as it always did. Rust
reading through it has to wrap the inner pointer in `VolatilePtr::new` first.

That wrapper has a limitation. It calls the function with the unqualified type,
so where one name is overloaded on the buried `volatile` alone,

```cpp
int f(int* const& p);
int f(volatile int* const& p);
```

the bindings for both - `f` and `f1` in Rust - call the first, and nothing
reaches the second. Give the `volatile` overload a name of its own in C++, and
bind that instead of `f1`:

```cpp
inline int f_volatile(volatile int* const& p) { return f(p); }
```

**Refused - a `volatile`-qualified method.** A member function declared
`void f() volatile` or `void f() const volatile` is refused with a note:
bindgen does not report the qualifier, so a binding would call a plain overload
of the same name instead. An overload of the same name without the qualifier
still binds on its own. Bind a C++ function which takes the object and calls
the member there.

## String constants

Whether from a preprocessor symbol or from a C++ `const char* const` constant,
strings appear as `[u8]` with a null terminator. To get a Rust string,
do this:

```cpp
#define BOB "Hello"
```

```
# mod ffi { pub static BOB: [u8; 6] = [72u8, 101u8, 108u8, 108u8, 111u8, 0u8]; }
assert_eq!(std::str::from_utf8(&ffi::BOB).unwrap().trim_end_matches(char::from(0)), "Hello");
```

## `std::function`

A function, method or constructor taking a `std::function` by value or by
`const` reference is bound, and Rust passes it a closure, as long as the
signature is one of those described under
[closures as `std::function`](rust_calls.md#closures-as-stdfunction). A
`std::function` returned by value or by `const` reference with such a
signature reaches Rust as a type Rust can call and hand back to C++: see
[calling a `std::function` from Rust](rust_calls.md#calling-a-stdfunction-from-rust).

`bindgen` has no way to describe a `std::function` in Rust and `cxx` cannot
bind one; its function support stops at
[function pointers](https://cxx.rs/binding/fn.html). So nothing else which
takes or returns one is generated: not one taken by non-`const` or rvalue
reference or through a pointer, nor one returned by non-`const` reference,
nor one whose signature is beyond what a closure can take, nor one named
through a typedef a class declares private or protected. Only those members
are lost; the rest of the enclosing class is generated as usual.

A plain function pointer parameter is passed a Rust function or a closure
which captures nothing, and one returned arrives as an
`Option<unsafe extern "C" fn(..)>`: see
[function pointers](rust_calls.md#function-pointers).
A *struct field* of function pointer type is data whose layout `autocxx`
copies, so a struct holding one can be POD, and Rust can put one of its own
`extern "C"` functions there for C++ to call; see
[function pointers](rust_calls.md#function-pointers) for the few signatures
which make it an `autocxx::UnboundFunctionPointer` instead.

A pointer to data member, `int S::*`, is an offset into an object rather than
an address, and on some targets not the size of a pointer, so a signature, a
variable or a typedef naming one is refused. A struct field of such a type is
stored exactly as before, as the object pointer or the blob of bytes the
bindings generator writes for it, documented as a pointer to member Rust must
not dereference or interpret, so the struct itself, POD or not, is still
generated; an opaque class gets no accessor for it.

For anything a closure cannot cover, either subclass a C++ observer class from
Rust or hand C++ a named Rust function; both are described under
[callbacks into Rust](rust_calls.md).

The explanation reaches you through the doc comment of the stub standing in for
whatever could not be generated, whichever standard library you build against,
though the two put `std::function` beyond `bindgen` differently. With libstdc++
and libc++ it is reduced to an opaque blob of bytes, and the stub stands in for
that blob - as it does for any other type `bindgen` reduces the same way, which
in practice means templated types whose parameters it cannot model. With MSVC's
standard library the type keeps its name, and the explanation is attached to
`std::function` itself; a class-scoped `using` alias of it is reported as an
alias to something which could not be generated, and repeats that thing's own
explanation.

## Documentation comments

A C++ documentation comment, `///`, `//!`, `/** */` or `/*! */` before a
declaration, becomes the Rust documentation of its binding. So does one written
after a data member or enumerator to document it, Doxygen's `///<`, `//!<`,
`/**<` and `/*!<`, without the `<`:

```cpp
struct Point {
    int x; ///< Distance from the left edge.
    int y; ///< Distance from the top edge.
};
```
