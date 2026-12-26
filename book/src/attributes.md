<!-- description: What autocxx does with the attributes C++ writes on declarations: availability, noreturn, nodiscard, visibility, layout, lifetime and those it need not act on. -->

# C++ attributes

C++ writes attributes on functions, classes, enums, variables and their
parts: `[[deprecated]]`, `__attribute__((unavailable))`, `[[nodiscard]]`
and many more. autocxx reads every one of them, in every spelling - the
standard `[[...]]` form with or without a scope, GNU's `__attribute__((...))`,
`__declspec(...)` and a macro expanding to any of these - and on every
declaration of an entity, so an attribute written only on a forward
declaration or an out-of-line definition counts too.

What it does about each attribute is one of these:

| Attribute | What autocxx does |
|---|---|
| `deprecated`, `availability(..., deprecated=...)` | The binding gets `#[deprecated]` with the message C++ wrote, whatever was deprecated: a function, method, class, enum, enumerator, constant, alias, variable, data member or static member. A deprecated namespace deprecates everything declared in it. The generated code names deprecated declarations without a warning; your own code which names one gets the warning C++ code would. |
| `unavailable`, `availability(..., unavailable)` for the target | The declaration is not bound: naming it is an error in C++. A function, method, class, enum or variable marked so is left out with a note giving the attribute's message, and a directive naming it is an error. |
| `noreturn`, `[[noreturn]]`, `__declspec(noreturn)` | A function or method declared to return `void` returns `!` to Rust, or `Result<Infallible, autocxx::Exception>` where `throws!` names it. C++ makes returning from such a function undefined; a Rust subclass's override of one which returns aborts the process instead. One declared to return a value keeps it, and a virtual function a Rust subclass overrides keeps the shape every override shares. |
| `nodiscard`, `[[nodiscard("...")]]`, `warn_unused_result` | The binding gets `#[must_use]` with the message C++ wrote: on a function or method, its result; on a class or enum, every value of it. A constructor's message comes before the reminder that `new` returns a recipe which constructs nothing until it is stored. |
| `nothrow`, `__declspec(nothrow)` | Read as `noexcept`: a Rust subclass's override of such a function is `noexcept` in C++. |
| `visibility("hidden")`, `#pragma GCC visibility push(hidden)`, `-fvisibility=hidden` | A function, variable or static member the header defines, as every inline one, binds as any other: the C++ autocxx generates compiles its definition. One hidden and only declared, `thread_local` or not, is left out with a note: nothing outside the binary which defines it can link to it, and autocxx cannot tell whether yours is that binary. A constructor, assignment operator or destructor so declared counts as one no generated code can call, as a deleted one does, for its class and for every class holding it. A constant binds whatever its visibility, as its value needs no symbol. Windows has no visibility, so there both bind. |
| `[[no_unique_address]]`, `[[msvc::no_unique_address]]` | C++ may place such a member over others, where no Rust field can be. A class with one, or holding such a class as a member or base, binds as a non-POD type whose storage has the size and alignment C++ gives the class; asking for it as POD is an error saying which member stops it. |
| `[[clang::lifetimebound]]` | Says what a returned reference borrows from where the function takes several references it could borrow from: the marked parameters, or the object a method is called on where it follows the parameter list, written out or through a macro without parameters which the header defines once. Without it, or a `returns_borrow_from!` directive, such a function is not bound. A directive wins over the attribute. |
| `[[clang::lifetime_capture_by]]` | C++ keeps a reference to the argument past the call, which no Rust signature can say. The function is `unsafe`, and its documentation says what the caller promises. |
| `always_inline`, `cold`, `const`, `dllexport`, `dllimport`, `flatten`, `format`, `hot`, `malloc`, `maybe_unused`, `noinline`, `pure`, `unused`, `used`, `visibility("default")`, `visibility("protected")` and the like | Nothing: the binding is what it would be without the attribute. |
| `nonnull`, `returns_nonnull`, `_Nonnull`, `_Nullable` | Nothing: a pointer stays a raw pointer, which Rust lets be null whatever C++ promises. |
| `enable_if`, `pass_object_size`, `overloadable` | C++ forbids taking the address of such a function, which binding one directly would, so autocxx calls it through a C++ wrapper. A function whose `enable_if` condition names its parameters is not bound, with a note: C++ may call it only with constant arguments, and a call from Rust passes none. Nor is one whose `enable_if` a function-like macro writes, as its condition then reads as the macro spells it, or whose condition names a macro whose replacement names its parameters or pastes tokens. A condition naming a constant spelled like a parameter of such a function-like macro is refused too, as its text cannot tell the two apart. |
| `diagnose_if`, `availability(..., introduced=...)` | Nothing: the binding calls the function through C++ which neither checks a condition on constant arguments nor warns about a function introduced after the deployment target. |
| `[[clang::trivial_abi]]` | Nothing: a class passed by value already goes through C++ which constructs and destroys it, so its register-passing convention is C++'s alone. Such a class in a function pointer's or a `std::function`'s signature is refused, as any class by value is there. |
| any other | autocxx calls a function carrying it through a C++ wrapper rather than taking its address, whatever the attribute says about that. |

`availability` attributes for a platform other than the target are ignored,
as C++ ignores them.
