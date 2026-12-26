// Copyright 2020 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use crate::conversion::refusal::{directive_matched_nothing, unreported_declarations};
use crate::conversion::{generated_names, name_index::Because};
use indexmap::set::IndexSet as HashSet;

use crate::minisyn::Ident;
use itertools::Itertools;
use miette::{Diagnostic, SourceSpan};
use proc_macro2::Span;
use thiserror::Error;

use crate::{
    known_types, proc_macro_span_to_miette_span,
    types::{
        make_ident, validate_str_ok_for_rust, InvalidIdentError, Namespace, QualifiedName,
        FUNCTION_POINTER_ADVICE, STD_FUNCTION_ADVICE, VA_LIST_ADVICE,
    },
};

/// Errors which can occur during conversion
#[derive(Debug, Clone, Error, Diagnostic)]
pub enum ConvertError {
    #[error("The initial run of 'bindgen' did not generate any content. This might be because none of the requested items for generation could be converted.")]
    NoContent,
    #[error(transparent)]
    Cpp(ConvertErrorFromCpp),
    #[error(transparent)]
    #[diagnostic(transparent)]
    Rust(LocatedConvertErrorFromRust),
}

/// What a type of the same name took a name away from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HiddenDeclaration {
    Function,
    /// A constant, or an enumerator of an anonymous enum.
    Constant,
}

impl HiddenDeclaration {
    /// What Rust would have done with it.
    const fn used_by(self) -> &'static str {
        match self {
            Self::Function => "call",
            Self::Constant => "read",
        }
    }
}

impl std::fmt::Display for HiddenDeclaration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Function => "function",
            Self::Constant => "constant",
        })
    }
}

/// Errors that can occur during conversion which are detected from some C++
/// source code. Currently, we do not gain span information from bindgen
/// so these errors are presented without useful source code snippets.
/// We hope to change this in future.
#[derive(Debug, Clone, Error)]
pub enum ConvertErrorFromCpp {
    #[error("An item was requested using 'generate_pod' which was not safe to hold by value in Rust. {0}")]
    UnsafePodType(String),
    #[error("bindgen wrote an item of a kind autocxx does not expect among a namespace's functions and variables. This is a bug in autocxx: please report it with the declaration.")]
    UnexpectedForeignItem,
    #[error("bindgen wrote an item of a kind autocxx does not expect in a namespace. This is a bug in autocxx: please report it with the declaration.")]
    UnexpectedItemInMod,
    #[error("{0} is a union with a bitfield member. bindgen writes such a union as a Rust 'union', which autocxx does not bind. Group the bitfields into a struct which is a member of the union, or reach the union through C++ functions which read and write its members.")]
    UnionWithBitfield(String),
    #[error("Unexpected type for 'this' in the function {}.", .0.to_cpp_name())]
    UnexpectedThisType(QualifiedName),
    #[error("autocxx does not yet know how to support the built-in C++ type {} - please raise an issue on github", .0.to_cpp_name())]
    UnsupportedBuiltInType(QualifiedName),

    #[error("Function {0} has a reference return value, but no reference parameters, so the lifetime of the output reference cannot be deduced.")]
    NoInputReference(String),
    #[error("Function {0} has a reference return value, but >1 input reference parameters, so the lifetime of the output reference cannot be deduced. If it borrows from one of them, say which with `returns_borrow_from!(\"{0}\", \"self\")`, naming the parameter as C++ declares it, \"self\" for the object a member function is called on, or \"#0\" for the first parameter by position.")]
    MultipleInputReferences(String),
    #[error("Function {0} has a mutable reference return value, but no mutable reference parameters, so the lifetime of the output reference cannot be deduced.")]
    NoMutableInputReference(String),
    #[error("Function {0} has a mutable reference return value, but >1 input mutable reference parameters, so the lifetime of the output reference cannot be deduced. If it borrows from one of them, say which with `returns_borrow_from!(\"{0}\", \"self\")`, naming the parameter as C++ declares it, \"self\" for the object a member function is called on, or \"#0\" for the first parameter by position.")]
    MultipleMutableInputReferences(String),
    #[error("The 'returns_borrow_from' directive for {function} names the parameter '{parameter}', and this declaration of the function has none by that name, so autocxx still cannot tell which input the returned reference borrows from. A directive claims the whole overload set of a name, and this overload is one it does not cover. Name the parameter as C++ declares it, 'self' for the object a member function is called on, or '#0' for the first declared parameter by position.")]
    BorrowSourceNotAParameter { function: String, parameter: String },
    #[error("The 'returns_borrow_from' directive for {function} says the returned reference borrows from '{parameter}', and this declaration has no object to be called on: it is a free function or a static member function. Name one of its parameters instead.")]
    BorrowSourceHasNoReceiver { function: String, parameter: String },
    #[error("The 'returns_borrow_from' directive for {function} names the parameter '{parameter}', which autocxx passes as {rust_type} rather than as a Rust reference. A reference can only borrow from a reference, so this parameter has no lifetime for the returned one to take. A parameter passed by value, as a pointer, or as an rvalue reference is none of them.")]
    BorrowSourceNotAReference {
        function: String,
        parameter: String,
        rust_type: String,
    },
    #[error("The 'returns_borrow_from' directive for {function} says the mutable reference it returns borrows from '{parameter}', which is a const reference. Rust will not hand out a '&mut' derived from a '&', and C++ reaching a mutable reference out of a const one needs a const_cast, so this promise cannot be kept as written. If the C++ really does return a mutable reference into that parameter, declare the parameter as a mutable reference too.")]
    BorrowSourceIsConst { function: String, parameter: String },
    #[error("The 'returns_borrow_from' directive for {function} names the parameter '{parameter}', and what C++ receives there is a temporary the generated wrapper builds from the caller's argument, not the caller's own reference - a 'const std::string_view&' parameter, say, arrives as anything viewable as bytes and C++ is lent a view built over them for the call. That temporary is gone when the call returns, so the returned reference cannot take a lifetime from it.")]
    BorrowSourceIsConverted { function: String, parameter: String },
    #[error("The 'returns_borrow_from' directive for {function} names the parameter '{parameter}', which refers to something `volatile`. The bridge receives that parameter as an address, which carries no lifetime, so the returned reference cannot take one from it. Return the reference from a function whose source parameter is not `volatile`.")]
    BorrowSourceIsVolatile { function: String, parameter: String },
    #[error("Two 'returns_borrow_from' directives reach {function} and disagree about which parameter it borrows from: one says '{first}' and the other '{second}'. A name a directive is written with claims every function answering to it, so one of these reaches further than it was meant to.")]
    ConflictingBorrowSources {
        function: String,
        first: String,
        second: String,
    },
    #[error("The 'returns_borrow_from' directive for {function} is not yet supported on a virtual method of a class named in 'subclass': the method a Rust subclass would implement to override it has nowhere to say which parameter its result borrows from. {class} is named in a 'subclass' directive, so this method gets neither a binding nor an override, and a Rust subclass keeps {class}'s own implementation of it. If Rust only needs to call it, declare a non-virtual C++ function which forwards to it and name that one in the directive instead.")]
    BorrowSourceOnSubclassVirtual { function: String, class: String },
    #[error("The 'returns_borrow_from' directive for {function} is not yet supported on a virtual method of a class named in 'subclass', and this one is pure virtual: a Rust subclass of {class} has to override it to exist at all, and the method it would implement has nowhere to say which parameter its result borrows from. Override it in a C++ class deriving from {class}, and name that class in 'subclass' instead.")]
    BorrowSourceOnSubclassPureVirtual { function: String, class: String },
    #[error("throws!(\"{request}\") designates {function}, which cannot be designated by 'throws!' because {class} is subclassed from Rust with 'subclass!': a Rust subclass overrides each virtual method of {class} through a trait whose methods return plain values, so {function} cannot hand back a Result. An exception thrown from it still terminates the process. Remove the directive, or name a non-virtual C++ function which calls the method instead.")]
    ThrowsOnSubclassVirtual {
        request: String,
        function: String,
        class: String,
    },
    #[error("It is declared by {0}, a base of the superclass. A Rust subclass overrides an inherited pure virtual method only where C++ name lookup in the superclass finds it, in a base the superclass reaches through exactly one path, a public one.")]
    InheritedPureVirtual(String),
    #[error("It is declared by {0}, a base of the superclass. C++ name lookup in the superclass does not find that one declaration: another base declares the name too. A Rust subclass overrides an inherited pure virtual method only where the lookup finds it.")]
    InheritedVirtualAmbiguous(String),
    #[error("It is declared by {class}, a base of the superclass. C++ name lookup in the superclass, or the paths by which it reaches {class}, pass through {unseen}, so autocxx cannot tell whether the lookup finds that one declaration through one public path. A Rust subclass overrides an inherited pure virtual method only where it can.")]
    InheritedVirtualUnseen { class: String, unseen: String },
    #[error("It is declared by {class}, a base of the superclass, and C++ name lookup in the superclass does not find it: the member of that name {hidden_by} declares hides it. A Rust subclass overrides an inherited pure virtual method only where the lookup finds it.")]
    InheritedPureVirtualHidden { class: String, hidden_by: String },
    #[error("It is declared by {class}, a base of the superclass. Its Rust name {rust_name} is already the name of another virtual method in the trait a Rust subclass of {superclass} implements, or of another member C++ name lookup finds in {superclass}.")]
    InheritedVirtualNameClash {
        class: String,
        rust_name: String,
        superclass: String,
    },
    #[error("This method takes a std::unique_ptr or std::shared_ptr by rvalue reference. Under safety!(unsafe_references_wrapped) a Rust subclass cannot override such a method: its override would be handed a plain Rust reference to the caller's pointer, which that mode never creates. Calling the method from Rust is unaffected, and a Rust subclass leaves it to the superclass's own implementation, where there is one.")]
    OverrideOfRValueSmartPointerWhenReferencesWrapped,
    #[error("This method takes or returns a {0}, and a Rust subclass cannot override a method which does: a closure, a function value or a function pointer crosses only into and out of calls Rust makes to C++. Calling the method from Rust is unaffected, and a Rust subclass leaves it to the superclass's own implementation, where there is one.")]
    OverrideWithFunctionType(&'static str),
    #[error("This method names {}, which is declared in an anonymous namespace, and a Rust subclass cannot override a method which does: C++ calls the override through a function naming that type, which has internal linkage and so has to be defined in each C++ file which calls it, and the override's is defined in the one cxx generates. Calling the method from Rust is unaffected, and a Rust subclass leaves it to the superclass's own implementation, where there is one.", .0.to_cpp_name())]
    OverrideNamesInternalType(QualifiedName),
    #[error("The 'callback' directive for {function} names neither the callback nor its context, which it may leave out only where the declaration has exactly one function pointer parameter taking exactly one void* and exactly one void* parameter of its own; {reason}. Name both, as callback = \"...\" and context = \"...\".")]
    CallbackShortForm { function: String, reason: String },
    #[error("The 'callback' directive for {function} names '{parameter}', which is none of its parameters. Name a parameter as C++ declares it, or by position as \"#0\", counting from zero and not counting the object a method is called on.")]
    CallbackParameterNotFound { function: String, parameter: String },
    #[error("The 'callback' directive for {function} names '{parameter}' as the callback, which autocxx passes as {rust_type}: the callback has to be a pointer to a function taking the context among its parameters, which autocxx can pass a closure for.")]
    CallbackNotAFunctionPointer {
        function: String,
        parameter: String,
        rust_type: String,
    },
    #[error("The 'callback' directive for {function} names '{parameter}' as the context, which autocxx passes as {rust_type}. Only a void* or const void* context is supported, not a typed one or one held in a struct. A C++ adapter which takes a void* and forwards to the typed function makes a declaration the directive can name.")]
    CallbackTypedContext {
        function: String,
        parameter: String,
        rust_type: String,
    },
    #[error("The 'callback' directive for {function} cannot tell where the callback receives its context: {reason}.")]
    CallbackContextSlot { function: String, reason: String },
    #[error("The 'callback' directive for {function} names '{parameter}' as the destroy function, and {reason}.")]
    CallbackDestroyShape {
        function: String,
        parameter: String,
        reason: String,
    },
    #[error("The 'callback' directive for {function} pairs one callback with the context, and the function pointer parameter '{other}' takes a void* too, which may be the same context: several callbacks sharing one context are not supported. The function's _fn entry point takes every function pointer and pointer raw.")]
    CallbackSharedContext { function: String, other: String },
    #[error("Two 'callback' directives reach {function} and say different things: callback!(\"{first}\", ...) and callback!(\"{second}\", ...). A name a directive is written with claims every function answering to it, so one of these reaches further than it was meant to.")]
    ConflictingCallbacks {
        function: String,
        first: String,
        second: String,
    },
    #[error("A 'callback' directive with scope = manual hands back the closure's CallbackHandle beside what the function returns, and this function builds its result in place: it is a constructor, or returns a class by value, which Rust receives as a recipe for making it. Use another scope, or a C++ function which takes the callback and returns the object through a smart pointer.")]
    CallbackManualInPlace,
    #[error("The 'callback' directive for '{request}' names more than one function: {functions}. It has to name one function and its overloads, so that what it promises is about one declaration; write the name out in full.")]
    CallbackDirectiveAmbiguous { request: String, functions: String },
    #[error("The 'callback' directive for '{request}' reaches {function}, which autocxx did not bind: {reason}")]
    CallbackDirectiveRefused {
        request: String,
        function: String,
        reason: Box<Self>,
    },
    #[error("The 'callback' directive for '{request}' reaches {function}, which is not in the bindings: something it depends on was left out, or nothing names it in a 'generate' directive.")]
    CallbackDirectiveNotGenerated { request: String, function: String },
    #[error("Function {0} returns a reference, and a Rust subclass cannot override a method which does. The override is given the Rust object borrowed only for the duration of the call, so a reference into that object could not outlive the override which returned it.")]
    OverrideReturnsReference(String),
    #[error("Encountered type not yet supported by autocxx: {0}")]
    UnsupportedType(String),
    #[error("Encountered type not yet known by autocxx: {0}")]
    UnknownType(String),
    #[error("This signature mentions C++'s `long double`, which autocxx does not pass between the languages, for a reason which differs by target. Where it is 8 bytes wide (MSVC, Apple Arm) it is a `double` under another name, and cxx checks the C++ function's exact type against the one it was told about, so declaring a `f64` is rejected by the C++ compiler. Where it is 16 bytes wide it is an 80-bit x87 float (x86-64 System V, passed in memory and returned in st(0)) or an IEEE binary128 (AArch64 Linux), and Rust has no such type at all. A representation which works on some targets and does not exist on others is not one autocxx can offer, so the signature is turned down everywhere instead. Declaring the C++ function in terms of `double`, or adding a C++ wrapper which converts, is the way across. A `long double` *field* is unaffected: it is bytes the struct carries and Rust never reads.")]
    LongDouble,
    #[error("This signature or variable mentions a pointer to data member (`T C::*`), which is an offset into an object rather than an address, and on some targets not the size of a pointer. Rust has no type for one, and the object pointer bindgen would write in its place is not one. A C++ wrapper which takes or returns the member's address, or the object, is the way across. A field of such a type keeps its place in a struct as bytes Rust does not interpret.")]
    DataMemberPointer,
    #[error("This signature mentions C++'s `__float128`, a 128-bit floating-point type Rust has no equivalent for: `f128` is not a stable Rust type, and the 128-bit type Rust does have, `u128`, is an integer - the same bits read as a different kind of number. bindgen substitutes that `u128` because it is the right size, and autocxx will not put it in a signature, because the shim would compile and the arithmetic on either side of it would be wrong. `unsigned __int128`, which arrives as the same `u128` token and really is that integer, is supported as `autocxx::c_u128`. Declaring the C++ function in terms of `double`, or adding a C++ wrapper which converts, is the way across. A `__float128` *field* is unaffected: it is bytes the struct carries and Rust never reads.")]
    Float128,
    #[error("This signature mentions C++'s `std::nullptr_t` (`decltype(nullptr)`), which bindgen renders as `*const c_void`: the Rust type of a `const void*`. A binding declared that way names `const void*` where C++ has `std::nullptr_t`. On its own the generated C++ does not compile; beside an overload taking `const void*` the call would reach that overload instead; as a template argument it names a different specialization. A `std::nullptr_t` has one value, so a C++ wrapper of your own which takes no such parameter and passes `nullptr` is the way across. A `std::nullptr_t` struct member is unaffected: it is bytes the struct carries.")]
    NullPtr,
    #[error("The C++ variable {0} is `volatile`, and autocxx has no way to keep that promise. Rust expresses volatility in the *access* - `read_volatile`/`write_volatile` - and never in the type, so a re-exported C++ variable is read by ordinary loads which the compiler may cache, reorder or elide. `const volatile`, the way a read-only hardware register is declared, is worse still: the `const` alone would make it an immutable Rust `static`, which the compiler may constant-fold outright. Binding it is therefore refused rather than done wrongly. Add a C++ accessor function which performs the volatile read or write, and bind that.")]
    VolatileVariable(String),
    #[error("The function {0} returns a `volatile`-qualified value of a type autocxx will not copy out of C++. A cv-qualified return type is part of a function's type, and cxx declares a function by taking its address, so autocxx calls it through a wrapper of its own which returns the unqualified type - the same thing it does for a `const` return. That wrapper's body copy-initializes a `T` from a `volatile T`. For a scalar - a built-in, an enumeration or a pointer - that is a read, and the wrapper is generated. For a class it needs a constructor taking `volatile T&` or `const volatile T&`, which C++ does not implicitly declare, so the wrapper does not compile at C++14 - the standard autocxx builds its generated code at. (C++17 initializes the result directly and would accept it; autocxx does not rely on that.) Return the unqualified type, or add a C++ wrapper which copies.")]
    VolatileReturn(String),
    #[error("This function returns `const {0}` by value, which the wrapper autocxx calls it through has to construct a `{0}` from. At C++14, the standard autocxx builds its generated code at, that takes a constructor accepting a `const` object of the class: a `T(const T&)` copy constructor, or a declared `T(const T&&)`, which C++ prefers where there is one. {0} has neither for anyone to call, and its `T(T&&)` move constructor binds to no `const` object. (C++17 initializes the result directly and would accept it; autocxx does not rely on that.) Return the class without `const`, or by reference.")]
    ConstReturnOfUncopyableClass(String),
    #[error("Rust gives a class one `{method}`, which calls `{chosen}`: of the class's {kind} constructors Rust can call, that one's source binds {handed} better than this one's, as C++ overload resolution ranks them. This one is not bound.")]
    OutrankedSpecialMember {
        method: &'static str,
        kind: &'static str,
        chosen: String,
        handed: &'static str,
    },
    #[error("Rust gives a class one `{method}`. Of the class's {kind} constructors Rust can call, {declared}, none has a source which binds {handed} better than all the others', as C++ overload resolution ranks them, so none of them is bound.")]
    AmbiguousSpecialMember {
        method: &'static str,
        kind: &'static str,
        declared: String,
        handed: &'static str,
    },
    #[error("Rust gives a class one `{method}`. autocxx cannot rank the sources of the class's {kind} constructors Rust can call as C++ overload resolution would for {handed}: at least one is a `volatile` type named through an alias. None of them is bound. Spell the qualifiers out in the constructor's parameter to have the best one bound.")]
    UnrankedSpecialMember {
        method: &'static str,
        kind: &'static str,
        handed: &'static str,
    },
    #[error("The function {0} returns a pointer or reference to a `volatile` object of class type, or of enum or pointer type. A function's parameter of such a type binds, because Rust lends C++ an object of its own; a returned one is C++'s `volatile` storage, and nothing Rust can hold keeps the qualifier: a Rust reference would promise the object does not change while it lives, a plain pointer would be read with ordinary loads, and calling a member function through either names the object without `volatile`, which C++ makes undefined. `autocxx::VolatilePtr` is for built-in scalars only. Add a C++ function which performs the access itself, and bind that.")]
    VolatileIndirectReturn(String),
    #[error("A template argument here is `volatile`-qualified, and Rust has nowhere to put the qualifier. autocxx names a concrete instantiation in the generated C++ by writing its arguments out again, so the argument would be written without the `volatile` - naming a different specialization from the one C++ declared, which would compile and be the wrong type. Declare the instantiation in C++ with a non-`volatile` argument, or add an accessor which performs the volatile access itself.")]
    VolatileTemplateArgument,
    #[error("This names a specialization whose arguments bindgen wrote as another specialization's. An alias template which reorders, fixes or defaults the arguments of the template it aliases (for example `template <class A, class B> using Flip = E<B, A>`) is one: bindgen writes such a use with the alias's own arguments in the aliased template's parameters, so `Flip<X, Y>` would be named back to C++ as `E<X, Y>`, which is a different specialization from the `E<Y, X>` it is. A member type of a class template reached through a dependent name, such as `typename Box<T>::iterator` in another template, is written as `Box<T>` itself. autocxx will not name it. Spell the specialization in the signature without the alias or the dependent member type.")]
    WrittenArgumentsDiffer,
    /// A map's specialization in another map's arguments, which C++ names by
    /// the spelling bindgen gave it there, spelled otherwise from its own.
    #[error("A map's specialization in another map's arguments is spelled `{marker}` there and `{own}` from its own arguments, and autocxx names it by both. It will not name it while the two differ.")]
    NestedSpecializationSpelling { marker: String, own: String },
    #[error("This signature has an rvalue reference to something `volatile` - a `volatile T&&`. autocxx hands a `volatile` pointee over as an address - an `autocxx::VolatilePtr<T>` for a built-in scalar, a plain pointer for a class - and an address says nothing about rvalue-ness. Nothing useful could: an rvalue reference exists to be moved out of, and moving out of `volatile` storage is not a thing C++ offers - it would be a read, which is what an ordinary `volatile T&` already expresses. Binding it without the qualifier would call an overload taking `T&&` where there is one. Declare the parameter `volatile T&` or `volatile T*` instead.")]
    VolatileRValueReference,
    #[error("Encountered static data whose type autocxx can't represent - only variables of POD type, or of a type which bindgen expresses directly in Rust, are supported")]
    StaticDataOfUnsupportedType,
    #[error("The C++ variable {0} has internal linkage and is not `const`. (A namespace-scope variable declared `static` exists separately in each translation unit which includes the header.) Rust could reach only the copy in the C++ file autocxx generates, and a write to it would be seen by no other file. Declare it `extern` and define it in exactly one C++ file if you want to use it from Rust.")]
    StaticDataWithInternalLinkage(String),
    #[error("The public C++ data member {0} is {1}, so autocxx generates no accessor for it. Add a C++ member function which returns something autocxx can express, and use that instead.")]
    UnrepresentableDataMember(String, UnrepresentableMember),
    #[error("The public C++ data member {0} is of type {ty}, which is not on the allowlist, so autocxx generates no accessor for it. autocxx generates no methods for a type it was not asked for, and hands out no references to one either; name it in a generate! or generate_pod! directive if you want to read this member.", ty = .1.to_cpp_name())]
    DataMemberOfNonAllowlistedType(String, QualifiedName),
    #[error("autocxx does not know what C++ calls the variable {}, and a variable of non-POD type, a constant with internal linkage and a `thread_local` variable are each reached through a function whose C++ has to name it. The name bindgen gave this one is not the one in the mangled symbol - which is so for a static data member of a class, whose name bindgen flattens into the enclosing namespace. Such a member is bound on its class instead, as `Class::member()`, when a directive names the class.", .0.to_cpp_name())]
    StaticDataWithUnknownCppName(QualifiedName),
    #[error("The C++ variable {0} is a reference, {1}, and autocxx binds no variable of reference type. Add a function returning the reference, and bind that.")]
    ReferenceVariable(String, String),
    #[error("The C++ static data member {0} is an array, and autocxx binds no variable of array type. Add a static member function returning a pointer to its first element, and bind that.")]
    StaticDataMemberOfArrayType(String),
    #[error("The C++ static data member {0} belongs to a class template, and its type names the template's parameters or the template itself, so autocxx cannot write it out for this instantiation. Add a function outside the template which reads the member of this instantiation, or returns a pointer to it, and bind that.")]
    TemplateStaticDataMemberOfDependentType(String),
    #[error("The C++ static data member {0} belongs to a class template and its type has a function pointer in it, which autocxx binds only on a class. Add a function outside the template which reads the member of this instantiation, or returns a pointer to it, and bind that.")]
    TemplateStaticDataMemberOfFunctionPointerType(String),
    #[error("Encountered a variable of type {}, which is not one autocxx can hand back. A variable of non-POD type is reached through a getter returning an opaque holder which refers to it, and the holder's accessor has to name the type in the cxx::bridge - which only declares the types autocxx generates. bindgen records a variable's type as a bare name, so a name with template arguments arrives without them and an alias arrives as itself; neither is a type the bridge has declared. Name the type itself in a generate! directive and declare the variable with that type.", .0.to_cpp_name())]
    StaticDataOfUnholdableType(QualifiedName),
    #[error("The variable {} has non-POD type, so it is reached through a getter returning an opaque holder over a std::reference_wrapper - and this header already made autocxx generate that same specialization for something else, where it stands for a C++ type rather than for one of our holders. autocxx will not give one C++ type two meanings. Write the variable's type in a generate! directive and reach it another way.", .0.to_cpp_name())]
    StaticDataHolderAlreadyTaken(QualifiedName),
    #[error("Encountered typedef to itself - this is a known bindgen bug: {0}")]
    InfinitelyRecursiveTypedef(QualifiedName),
    #[error("Type {} was parameterized over something complex which we don't yet support", .0.to_cpp_name())]
    TemplatedTypeContainingNonPathArg(QualifiedName),
    #[error("Pointer pointed to an array, which is not yet supported")]
    InvalidArrayPointee,
    #[error("This function or method keeps a C++ array in its signature, behind a pointer ({0}). cxx writes a Rust '[T; N]' as 'std::array<T, N>', which is a different C++ type from the 'T[N]' this was, so the bridge would declare a signature C++ does not have. An array parameter which C++ decays to a pointer is unaffected: that arrives as a pointer to the element type and is bound as one. A 'std::array' is unaffected too, by value or behind a reference.")]
    CppArrayInSignature(String),
    #[error("This function or method takes or returns a reference to a C array ({0}). cxx writes a Rust '[T; N]' as 'std::array<T, N>', so the bridge would declare a 'std::array<T, N>&' where C++ wrote a 'T (&)[N]'; those are different types, and the shim would fail to compile against the function it names. Two things are unaffected: a reference to a 'std::array', which is bound, being the type cxx would write; and an array parameter declared without a reference, which C++ decays to a pointer before autocxx sees it, and which is bound as that pointer. If this is your header, either of those spellings will bind.")]
    CppArrayReferenceInSignature(String),
    #[error("Type {0} is a template instantiation with a C++ array among its arguments. autocxx names such an instantiation in C++ by writing its arguments out again, and it cannot tell a 'T[N]' argument from a 'std::array<T, N>' one - both reach it as a Rust '[T; N]' - so the name it wrote would be a specialization the header never made.")]
    CppArrayInTemplateArgument(String),
    #[error("A template argument here is {}, which has no name C++ resolves: bindgen defined that name more than once, wrote it with a template parameter it does not declare, or declared it in a class template, whose member C++ only names through one of its specializations. autocxx names a concrete instantiation in the generated C++ by writing its arguments out again, so it cannot name this one.", .0.to_cpp_name())]
    UnnameableTemplateArgument(QualifiedName),
    #[error("This function or method has a 'std::array' whose element cannot cross by value ({0}). cxx spells a Rust '[T; N]' as 'std::array<T, N>' and moves the array whole, so the element has to be a type which crosses by value itself: one of cxx's atoms; an integer whose width the platform chooses, which reaches Rust as an 'autocxx::c_*' newtype; or a class or enum autocxx passes by value, which for a class means one 'generate_pod!' accepts. A class autocxx can hold only behind a pointer is none of those - it is not known to be trivially relocatable, and moving an array of them is not moving their bytes.")]
    CppArrayElementNotSupported(String),
    #[error("This signature has an rvalue reference to a pointer (a 'T*&&'), which is not yet supported. autocxx passes an rvalue reference parameter as something safe Rust can build, and a pointer handed to C++ that way would be one nobody had promised was valid.")]
    RValueReferenceToPointer,
    #[error("This signature has a 'volatile' more than one pointer or reference deep - a 'volatile T**', say, or a 'volatile T*&'. The bridge has no way to write the qualifier, so the C++ autocxx generates declares the type without it and leaves C++ to convert between the two, and C++ will not: it refuses to turn a 'T**' into a 'volatile T**', and to turn a returned 'volatile T**' into anything less qualified. The one conversion it does make is for a parameter in which every level above the qualifier is 'const', as in 'volatile T* const*', and that is bound.")]
    BuriedVolatile,
    #[error("Pointer pointed to something unsupported (autocxx only supports pointers to named types): {0}")]
    InvalidPointee(String),
    #[error("The 'generate' or 'generate_pod' directive for '{0}' did not result in any code being generated: no declaration of that name reached autocxx. Perhaps it was mis-spelled, or written without the namespaces or classes which declare it? If it is spelled right, it is a declaration bindgen skips without telling autocxx: {skipped}. Reach such a declaration from Rust through a function with external linkage in a named namespace which uses it.", skipped = unreported_declarations())]
    DidNotGenerateAnything(String),
    #[error("The 'generate' or 'generate_pod' directive for '{0}' did not result in any code being generated. bindgen appends an underscore to the name of a namespace named after a Rust keyword. A directive has to use the name bindgen gave it: if '{0}' is spelled correctly, write '{1}' instead.")]
    DidNotGenerateAnythingUnderKeywordName(String, String),
    #[error("The 'generate' or 'generate_pod' directive for '{0}' did not result in any code being generated: a using-declaration brings that name into its namespace from {1}, and nothing was generated for that.")]
    DidNotGenerateUsingDeclared(String, String),
    #[error("The 'generate' or 'generate_pod' directive for '{0}' did not result in any code being generated: '{0}' is an enumerator a using-enum-declaration brings into its namespace from '{1}', and nothing was generated for that.")]
    DidNotGenerateUsingEnumerator(String, String),
    #[error("The 'generate' or 'generate_pod' directive for '{0}' did not result in any code being generated: lookup of that name in its namespace, which has a using-directive, finds nothing autocxx generated. Where the name is declared in a nominated namespace, that is {1}.")]
    DidNotGenerateThroughUsingDirective(String, String),
    #[error("The 'generate' or 'generate_pod' directive for '{0}' finds {1} through the using-directives in its namespace, which C++ does not let that name be used for. Name the one meant where it is declared instead.")]
    AmbiguousThroughUsing(String, String),
    #[error("The 'generate' or 'generate_pod' directive for '{0}' did not result in any usable code being generated, because autocxx couldn't generate bindings for it: {1}")]
    DidNotGenerateAnythingUsable(String, Box<Self>),
    #[error("exception!(\"{0}\") names nothing autocxx found. Name the class or enum as C++ spells it, with its namespaces and any enclosing classes, as in exception!(\"ns::Outer::Error\").")]
    ExceptionClassNotFound(String),
    #[error("exception!(\"{0}\") names a class autocxx could not generate bindings for: {1}")]
    ExceptionClassNotGenerated(String, Box<Self>),
    #[error("exception!(\"{0}\") names something other than a class or an enum, such as a typedef or a template instantiation. Name the class or enum itself; for a typedef of a built-in type such as int, register that type.")]
    ExceptionClassNotAClass(String),
    #[error("exception!(\"{0}\") names an enum take_as cannot hand over by value: {1}.")]
    ExceptionEnumNotCopyable(String, &'static str),
    #[error("exception!(\"{0}\") names a class this block takes from another through extern_cpp_type!. Register it in the include_cpp! block which generates it.")]
    ExceptionClassFromAnotherBlock(String),
    #[error("exception!(\"{0}\") names a class which is abstract, so no copy of it can be made. Register the concrete classes derived from it instead.")]
    ExceptionClassAbstract(String),
    #[error("exception!(\"{0}\") names a class which the headers this include_cpp! block includes declare but do not define. A copy can only be made of a class whose definition is visible. Include the header which defines it.")]
    ExceptionClassIncomplete(String),
    #[error("exception!(\"{0}\") names a class Rust cannot own through a cxx::UniquePtr, which is how take_as hands over a copy: {1}.")]
    ExceptionClassNotOwnable(String, &'static str),
    #[error("iterable!(\"{0}\") resolved to nothing autocxx found. Name the range type as C++ spells it at global scope, with its namespaces and any enclosing classes, as in iterable!(\"ns::Inventory\").")]
    IterableNotFound(String),
    #[error(
        "iterable!(\"{0}\") names a type autocxx cannot represent: {1} could not be bound ({2})."
    )]
    IterableRangeUnrepresentable(String, String, Box<Self>),
    #[error("iterable!(\"{0}\") names a type autocxx could not generate bindings for: {1}")]
    IterableRangeNotGenerated(String, Box<Self>),
    #[error("iterable!(\"{0}\") names a type which {1}. iterable! adds iteration to a class, a class template instantiation or a typedef of a standard library container which this include_cpp! block generates.")]
    IterableRangeUnsupported(String, String),
    #[error("iterable!(\"{0}\") names a type this block takes from another through extern_cpp_type! or extern_cpp_opaque_type!. Name it in the include_cpp! block which generates it.")]
    IterableRangeFromAnotherBlock(String),
    #[error("iterable!(\"{0}\") names a type whose own iterator autocxx does not generate: {1}")]
    IterableNativeIteratorRefused(String, String),
    #[error("iterable!(\"{0}\") names a range whose {1} type is a protected or private member of a class, which autocxx cannot name.")]
    IterableNonPublic(String, &'static str),
    #[error("iterable!(\"{0}\") names a range whose iterator does not yield an lvalue reference when dereferenced. iterable! hands out references to the objects the range holds, so an iterator which yields a value or a proxy, such as std::vector<bool>'s, is not supported.")]
    IterableElementNotLvalue(String),
    #[error("iterable!(\"{0}\") names a range whose elements are volatile, which a Rust reference cannot refer to.")]
    IterableElementVolatile(String),
    #[error("iterable!(\"{0}\") names a range of the enum {1}. A Rust reference to a C++ enum would let Rust read a value which is none of its enumerators, so ranges of enums are not supported.")]
    IterableElementEnum(String, String),
    #[error("iterable!(\"{0}\") names a range of {1}, which iterable! does not hand out. Elements may be a class or typedef autocxx binds, std::string, bool, an integer type, float or double.")]
    IterableElementUnsupported(String, String),
    #[error("iterable!(\"{0}\") names a range whose element type autocxx could not generate bindings for: {1}")]
    IterableElementNotGenerated(String, Box<Self>),
    #[error("iterable!(\"{0}\") would give its range a method called iter, and the range already has one in Rust.")]
    IterableMethodClash(String),
    #[error("iterable!(\"{0}\") would generate an iterator type called {1}, and the header already has an item of that name beside the range.")]
    IterableIteratorNameClash(String, String),
    #[error("iterable!(\"{0}\") is not supported under the unsafe_references_wrapped safety policy, which passes C++ references between Rust and C++ as CppRef, where iteration hands out plain Rust references.")]
    IterableWrappedReferences(String),
    #[error("instantiable! names {0}, a standard container which Rust creates with the new autocxx gives it, and autocxx has not generated new for it, because {1}.")]
    InstantiableContainerWithoutNew(String, String),
    #[error("The 'subclass' directive for '{subclass}' cannot be obeyed. Its superclass {} declares the pure virtual method {method}, which C++ requires a subclass to override before an object of it can be created, and autocxx cannot generate that override: {err}", .superclass.to_cpp_name())]
    SubclassCannotOverridePureVirtual {
        subclass: String,
        superclass: QualifiedName,
        method: String,
        err: Box<Self>,
    },
    #[error("The 'subclass' directive for '{subclass}' cannot be obeyed. C++ takes its superclass {} to be abstract through {bases}, whose members autocxx does not read, so autocxx cannot tell which pure virtual method a subclass has to override, nor generate the override.", .superclass.to_cpp_name())]
    SubclassOfClassAbstractThroughUnreadBases {
        subclass: String,
        superclass: QualifiedName,
        bases: String,
    },
    #[error("The 'subclass' directive for '{subclass}' cannot be obeyed. Its superclass {} declares the virtual method {method}, and the subclass's default implementation of it calls the superclass's own by name, which C++ cannot resolve: {err}", .superclass.to_cpp_name())]
    SubclassSuperCallAmbiguous {
        subclass: String,
        superclass: QualifiedName,
        method: String,
        err: Box<Self>,
    },
    #[error("The 'subclass' directive for '{subclass}' cannot be obeyed. Its superclass {} is declared in an anonymous namespace, so each C++ file has a superclass of its own, and the subclass autocxx generates is one class shared by the C++ files of the bindings. Declare it in a named namespace if Rust is to subclass it.", .superclass.to_cpp_name())]
    SubclassOfInternalClass {
        subclass: String,
        superclass: QualifiedName,
    },
    #[error("The 'subclass' directive for '{subclass}' cannot be obeyed. Its superclass {} is declared final, and C++ lets no class derive from it.", .superclass.to_cpp_name())]
    SubclassOfFinalClass {
        subclass: String,
        superclass: QualifiedName,
    },
    #[error("This method is declared final, and C++ lets no subclass override it. A Rust subclass leaves it to the class declaring it.")]
    OverrideOfFinal,
    #[error("This function is declared with the calling convention {0}, which passes scalable vectors, a type Rust has none of. autocxx binds no function declared with it.")]
    ScalableVectorCallingConvention(String),
    #[error("This function is declared with a calling convention libclang reports only as unexposed ({0}), which autocxx cannot write in the C++ it generates, so it binds no function declared with it.")]
    UnspellableCallingConvention(String),
    #[error("This method has a parameter pointing or referring to something `volatile`. A Rust subclass would be handed that object through a type without the qualifier, so it leaves the method to the class declaring it.")]
    OverrideTakesVolatile,
    #[error("The 'subclass' directive for '{subclass}' cannot be obeyed. Its superclass {} has its destructor declared final, and C++ lets no class derive from it.", .superclass.to_cpp_name())]
    SubclassOfClassWithFinalDestructor {
        subclass: String,
        superclass: QualifiedName,
    },
    #[error("The 'subclass' directive for '{subclass}' cannot be obeyed. Its superclass {} has a destructor which is deleted, by its declaration or because a base's or member's is, or private, or declared inline or with hidden visibility and not defined in the headers, so no generated code can call its destructor, and the C++ part of a Rust subclass is destroyed through it.", .superclass.to_cpp_name())]
    SubclassOfClassWithUncallableDestructor {
        subclass: String,
        superclass: QualifiedName,
    },
    #[error("C++ declares an item named '{0}' in the global namespace, where the C++ autocxx generates defines a helper of that name. Rename the C++ item, or move it into a namespace.")]
    NameReservedForPrelude(String),
    #[error("The 'subclass' directive for '{subclass}' cannot be obeyed. autocxx names its {role} {name}, which C++ gives an item of its own. Name the subclass otherwise.")]
    SubclassNameTaken {
        subclass: String,
        role: &'static str,
        name: String,
    },
    #[error("override_inherited!(\"{superclass}\", \"{method}\") names {superclass}, which no subclass! directive in this include_cpp! block names. Name the class a subclass! directive names, spelled the same way, with its namespaces.")]
    OverrideInheritedNoSubclass { superclass: String, method: String },
    #[error("override_inherited!(\"{superclass}\", \"{method}\") cannot be obeyed. {reason}")]
    OverrideInheritedRefused {
        superclass: String,
        method: String,
        reason: Box<Self>,
    },
    #[error("C++ name lookup finds no member of that name in {0}.")]
    OverrideInheritedNotFound(String),
    #[error("{0} declares a member of that name itself. A Rust subclass of {0} overrides the virtual methods {0} declares without this directive, so remove it.")]
    OverrideInheritedOwnMethod(String),
    #[error("It is declared by {0}, a base of the superclass, and not as a virtual method, so no subclass can override it.")]
    OverrideInheritedNotVirtual(String),
    #[error("Each declaration of it in {0}, a base of the superclass, is pure virtual, and a Rust subclass overrides an inherited pure virtual method without this directive. Remove the directive.")]
    OverrideInheritedOnlyPure(String),
    #[error("It is declared by {0}, a base of the superclass, as final, and C++ lets no subclass override it.")]
    OverrideInheritedFinal(String),
    #[error("C++ name lookup in the superclass does not find one declaration of it: two of its bases declare the name. An override could not say which it overrides.")]
    OverrideInheritedAmbiguous,
    #[error("C++ name lookup in the superclass, or the paths by which it reaches the class declaring it, pass through {0}, so autocxx cannot tell which declaration an override would override, nor that the superclass reaches it through one public path.")]
    OverrideInheritedUnseen(String),
    #[error("It is declared by {0}, a class template instantiation the superclass inherits from, and autocxx does not let a Rust subclass override what a class inherits from one: bindgen reports the class template's members, not the instantiation's, so autocxx cannot write the signature such an override would have.")]
    OverrideOfInstantiationVirtual(String),
    #[error("C++ name lookup finds it through a private using-declaration in {0}, which a subclass cannot call it through.")]
    OverrideInheritedPrivateUsing(String),
    #[error("No override of it could be generated.")]
    OverrideInheritedDiscarded,
    #[error("C++ name lookup finds it through a using-declaration in {0} which autocxx cannot follow to the one base declaring it.")]
    OverrideInheritedUnfollowedUsing(String),
    #[error("It is declared by {0}, a base which the superclass reaches through more than one path, or through one which is not public. A Rust subclass overrides an inherited virtual method only where the superclass reaches the base declaring it through exactly one path, a public one.")]
    OverrideInheritedPath(String),
    #[error("The 'enum_style' directive for '{request}' would also apply to {other}: bindgen knows a nested enum by a name joining it to its enclosing classes with '_', so each way of reading '{request}' as one is matched, and {other} is one. Give {other} an 'enum_style' directive of its own in the same style, or in one bindgen prefers: BitfieldEnum, then NewtypeEnum, then RustifiedEnum, then RustifiedNonExhaustiveEnum.")]
    EnumStyleDirectiveMatchedAnotherEnum { request: String, other: String },
    #[error("The 'instantiable' directive for '{request}' names {cpp_definition}, which first appears in a function signature, after the point at which autocxx gives the instantiations an 'instantiable' directive names their constructors and members. Declare a typedef for it in the header, such as `typedef {cpp_definition} MyInstantiation;`, and name the typedef in the directive instead.")]
    InstantiableDirectiveOnSignatureInstantiation {
        /// The spelling the directive named the instantiation by.
        request: String,
        /// The instantiation as C++ spells it.
        cpp_definition: String,
    },
    #[error("The 'instantiable' directive for '{request}' names {cpp_definition}, which autocxx reaches only by reference or through a smart pointer, so it can give it neither a constructor nor the class template's members. bindgen did not write this instantiation out: it drops a type parameter nothing in the class template's data members uses, and autocxx knows a few standard templates by their arguments alone. Remove the directive and make one in C++, handing it to Rust in a std::unique_ptr, or give the parameter a use in a data member - a pointer to it is enough.")]
    InstantiableDirectiveOnCompletedSpecialization {
        /// The spelling the directive named the instantiation by.
        request: String,
        /// The instantiation as C++ spells it.
        cpp_definition: String,
    },
    #[error("{}", directive_matched_nothing(directive, request))]
    DirectiveMatchedNothing {
        /// The directive as written in `include_cpp!`, without its `!`.
        directive: &'static str,
        /// The name it asked about.
        request: String,
    },
    #[error("The 'smart_pointer' directive names {}, and this instantiation of it has no type as its first template argument, so there is nothing for 'get' to point at.", .0.to_cpp_name())]
    SmartPointerWithoutTypeArgument(QualifiedName),
    #[error("The 'smart_pointer' directive names {}, and the first template argument of this instantiation ({}) is not a named type. autocxx writes the accessor's return type as a pointer to that argument, and it has no C++ name to write.", .0.to_cpp_name(), .1)]
    SmartPointerPayloadNotANamedType(QualifiedName, String),
    #[error("The 'derive' directive for '{0}' names a type autocxx does not hold by value, so there is no Rust definition of it for the traits to go on. autocxx emits an opaque type with no fields for such a type; use 'generate_pod' if it is safe to hold by value.")]
    DeriveOnTypeWithNoRustDefinition(String),
    #[error("The 'derive' directive asks '{0}' to derive Default, and it is an enum. Nothing makes one enumerator of a C++ enum the default, so Rust would refuse to derive it.")]
    DeriveDefaultOnEnum(String),
    #[error("Found an attempt at using a forward declaration ({}) inside a templated cxx type such as UniquePtr or CxxVector. If the forward declaration is a typedef, perhaps autocxx wasn't sure whether or not it involved a forward declaration. If you're sure it didn't, then you may be able to solve this by using instantiable!.", .0.to_cpp_name())]
    TypeContainingForwardDeclaration(QualifiedName),
    /// Reported in place of [`Self::TypeContainingForwardDeclaration`] where we
    /// know why the stand-in type is standing in. That message suggests
    /// `instantiable!`, which is the answer when autocxx merely couldn't tell
    /// whether a typedef reached a forward declaration - and is no help at all
    /// when the target was, say, a nested type which isn't public. Where
    /// there's a real reason on file, give that.
    #[error("Found an attempt at using {}, which autocxx replaced with an opaque type{}: {}", .name.to_cpp_name(), culprit_clause(.name, .culprit), .reason)]
    TypeContainingUngeneratableTypedef {
        name: QualifiedName,
        culprit: QualifiedName,
        reason: Box<Self>,
    },
    /// A template instantiation on a type the header only declares. The
    /// instantiation itself is a complete type, so C++ is happy to name one
    /// and to pass references and pointers to it around; but instantiating its
    /// destructor may need the argument to be complete - `au<bb>` holding a
    /// `std::unique_ptr<bb>` is the shape google/autocxx#1065 reported - and
    /// nothing autocxx sees says whether it does. Every position which would
    /// make a C++ compiler instantiate that destructor is turned down here.
    #[error("Found an attempt at using {}, a template instantiation whose argument {} is a type this header only declares. Naming one of these is fine, and so is holding a reference or a pointer to one - but a cxx container of it, or a by-value use, makes C++ destroy one, and destroying a template instantiation can need its argument to be complete. Define {} where autocxx can see it if you need this position.", .instantiation.to_cpp_name(), .argument.to_cpp_name(), .argument.to_cpp_name())]
    InstantiationOnIncompleteType {
        instantiation: QualifiedName,
        argument: QualifiedName,
    },
    /// A class C++ writes the destructor for in this translation unit, holding
    /// something that destructor cannot destroy. A class which provides its
    /// own destructor is not this: the compiler either wrote it where the
    /// header did, and accepted it, or writes it in another translation unit
    /// and destroying one here is a call. `= default` is, because C++ defers
    /// writing that to the first use, which is here.
    #[error("Found an attempt at using {}. C++ writes {}'s destructor in this translation unit, because {} provides none of its own - writing no destructor and defaulting one come to the same thing here - and writing it destroys {}, which needs {} to be complete. {} is a type this header only declares. Naming this class is fine, and so is holding a reference or a pointer to one. Define {} where autocxx can see it, or give {} a destructor of its own with a body, if you need this position.", .class.to_cpp_name(), .class.to_cpp_name(), .class.to_cpp_name(), .held, .argument.to_cpp_name(), .argument.to_cpp_name(), .argument.to_cpp_name(), .class.to_cpp_name())]
    MemberOfInstantiationOnIncompleteType {
        class: QualifiedName,
        /// What it holds that cannot be destroyed, as a phrase:
        /// ``its member `value` `` or ``its base class `Owner` ``.
        held: String,
        argument: QualifiedName,
    },
    #[error("Found an attempt at using {}, which names `typename {}` through its template parameter. autocxx does not hand bindgen the real {} - bindgen cannot describe it - but a stand-in of its own, and that stand-in does not declare {}, so the member has no type. Only some of a substituted type's inner types can be declared on its stand-in, and this is not one of them. Instantiating {} over a type this header declares, which bindgen describes in full, is the position which is supported.", .instantiation.to_cpp_name(), .argument.as_cpp_name().member(.inner_type).written(), .argument.to_cpp_name(), .inner_type, .instantiation.to_cpp_name())]
    DependentQualifiedTypeOnSubstitute {
        instantiation: QualifiedName,
        argument: QualifiedName,
        inner_type: String,
    },
    #[error("Found an attempt at using a type marked as blocked! ({})", .0.to_cpp_name())]
    Blocked(QualifiedName),
    #[error("A 'block_functions!' directive names this function, so autocxx generated no binding for it. Every overload of the name the directive gives is withheld, and so is every import of the function into a class which derives from this one.")]
    FunctionBlocked,
    /// Attached to the type, not to its uses, so the message is about the type:
    /// it reaches a user through whatever mentioned it, including
    /// [`Self::ConcreteVersionOfIgnoredTemplate`] for a specialization.
    ///
    /// Two kinds of type arrive here: one bindgen wrote without all of its own
    /// parameters, and - from `tdef::ignore_typedefs_to_alias_templates` - a
    /// typedef whose target is one of those, which has no parameters of its own
    /// to lose. The message covers both, which is why it does not say that this
    /// type is the one missing them.
    ///
    /// Nor does it say which of the two things bindgen does to a parameter: it
    /// writes only the ones it found used, and there are kinds of parameter -
    /// non-type, template-template - it cannot write at all (see
    /// `third_party/patches/14-alias-template.patch`). That path arrives here
    /// too, through the same typedef propagation.
    #[error("bindgen did not write all of the template parameters C++ declared for this type, or for one it is an alias of: it writes only the ones it found used in a definition, and cannot represent some kinds of parameter at all. autocxx cannot tell which specialization the arguments that are left belong to, so it will not name one by them. Where a signature uses a specialization, autocxx names it by all of its arguments instead if clang can spell each as a builtin type, a pointer to a complete type or a complete class or enum declared public in a namespace or in a class which is not a template. It cannot where an argument is a protected or private member of a class, a non-type argument or a function type, nor where the template is a member template of a class.")]
    UnusedTemplateParam,
    #[error("This is a C++ alias template: C++ declared {declared} template parameter(s) for it, of which {type_params} are type parameters. bindgen represents no other kind, so it emitted the alias as a plain typedef - but naming the alias in C++ requires the template arguments that typedef has lost, so autocxx cannot generate C++ which uses it. Naming the type the alias points at in a 'generate!' directive is usually what was wanted.")]
    AliasTemplate { declared: usize, type_params: usize },
    #[error("bindgen wrote this type as the class template {0} with no template arguments, which names no type. It writes one so where C++ named it through an alias template with a non-type parameter, such as `IW<7>` for `template<int N> using IW = W<int>`. Spell the instantiation in the signature directly or through a typedef instead.")]
    ClassTemplateWithoutArguments(QualifiedName),
    #[error("This class is declared in a class template instantiation, such as `Node` in `W<int>::Node`, and bindgen names it by its member name alone, which names no type in C++. Declare the class outside the template, or reach it through a function which takes or returns the enclosing instantiation instead.")]
    ClassInInstantiation,
    #[error("This enum is declared in a class template instantiation, such as `E` in `W<int>::E`, and bindgen names it by its member name alone, which names no type in C++. Declare the enum outside the template, or reach it through a function which takes or returns the enclosing instantiation instead.")]
    EnumInInstantiation,
    #[error("This enum is declared in a class template, such as `E` in `template <class T> struct W {{ enum E {{ A }}; }};`. Each specialization of the template has an enum of its own, so this one names no type in C++ until a specialization is named, and autocxx does not bind an enum of a specialization. Declare the enum outside the template instead.")]
    EnumInClassTemplate,
    #[error("This is a function template. bindgen generates nothing for a function template, and C++ makes no function of one until it is called with its template arguments, so autocxx has nothing to bind. Declare a function which calls it with the arguments you want, and generate that instead.")]
    FunctionTemplate,
    #[error("This is a variable template. bindgen generates nothing for a variable template, and C++ makes no variable of one until it is named with its template arguments, so autocxx has nothing to bind. Declare a function which returns it with the arguments you want, and generate that instead.")]
    VariableTemplate,
    #[error("{}", VA_LIST_ADVICE)]
    UnsupportedVaList,
    #[error("{}", STD_FUNCTION_ADVICE)]
    UnsupportedStdFunction,
    #[error("This std::function parameter has a signature no Rust closure can be passed as: {0}. {advice}", advice = STD_FUNCTION_ADVICE)]
    UnsupportedClosureSignature(String),
    #[error("This std::function parameter is passed a Rust closure, which C++ calls through a function autocxx declares for it, and its signature names {0}, which is declared in an anonymous namespace. A function naming such a type has internal linkage, so it has to be defined in each C++ file which calls it, and the Rust closure's is defined in the one cxx generates. {advice}", advice = STD_FUNCTION_ADVICE)]
    ClosureNamesInternalType(QualifiedName),
    #[error("This is declared at global scope, and an anonymous namespace declares the same name: {0}. The C++ autocxx generates writes a global name without qualification, which finds both, so neither is bound. Rename one of them, or move one into a named namespace.")]
    AlsoDeclaredInAnonymousNamespace(String),
    #[error("Anonymous namespaces hoisted into this scope declare this name more than once: {0}. C++ finds none of them by the name of the scope, so none is bound.")]
    DeclaredInSeveralAnonymousNamespaces(String),
    #[error("This names {0}, which is not bound because another declaration of its scope has its name. See the note on that name.")]
    NamesUnboundItem(String),
    #[error("This names a specialization of a template with the argument {0}: a function, variable or enumerator of its scope has the name of that class or enum, so C++ names it only with an elaborated type specifier, as here. autocxx does not write template arguments that way, so it does not bind the specialization.")]
    ClassNameHiddenInTemplateArgument(String),
    #[error("extern_cpp_type! names {0}, which a header of this include_cpp! block declares in an anonymous namespace. A type declared there is a different type in each C++ file, so the type another bridge binds by that name is not this one. Bind it in this block instead, or declare it in a named namespace.")]
    ExternCppTypeInAnonymousNamespace(QualifiedName),
    #[error("This is declared in an anonymous namespace, and the enclosing scope declares the same name itself: {0}. C++ finds that declaration by the name of the scope, so this one is not bound.")]
    HiddenByEnclosingScope(String),
    #[error("This is declared in the namespace {0}, which C++ does not find by the name of its enclosing scope because another declaration there has the same name, so it is not bound.")]
    DeclaredInHiddenNamespace(String),
    #[error("A std::function parameter is passed a Rust closure only outside safety!(unsafe_references_wrapped): under that policy a reference handed to the closure would reach it as a CppRef, which carries no lifetime and so could be kept after the call. {advice}", advice = STD_FUNCTION_ADVICE)]
    ClosureUnderWrappedReferences,
    #[error("This std::function has a signature autocxx cannot call from Rust: {0}. {advice}", advice = STD_FUNCTION_ADVICE)]
    UnsupportedFunctionValueSignature(String),
    #[error("bindgen could not name this C++ type, and replaced it with an opaque blob of bytes ({0}) of the same size and alignment. autocxx will not put that blob into the bindings in place of the type, because the result would compile and be the wrong signature. The usual causes are an instantiation of a class template with a non-type parameter, a type reached only through a `using` declaration bindgen could not follow, a pointer to a function or member function declared with a calling convention Rust has no ABI for and std::function; what to do about each is at https://autocxx.dev/cpp_types.html#types-bindgen-cannot-name. {advice}", advice = STD_FUNCTION_ADVICE)]
    BindgenOpaqueBlob(String),
    #[error("This constant is typed by an alias which is opaque, because an opaque! directive matches it or because it is a standard library implementation detail. An opaque type holds no value Rust can write, so the constant is left out rather than given a type the header did not give it. A constexpr function returning the value can be called instead.")]
    ConstantOfOpaqueType,
    #[error("This item relies on a type not known to autocxx ({})", .0.to_cpp_name())]
    UnknownDependentType(QualifiedName),
    #[error("This form of {full}, leaving out arguments C++ has defaults for, depends on {}, which autocxx could not generate: see {full}.", .culprit.to_cpp_name())]
    OmittedArgumentFormDependent {
        full: String,
        culprit: QualifiedName,
    },
    #[error("This item depends on some other type(s) which autocxx could not generate, some of them are: {}. {} could not be generated because: {}", .deps.iter().map(QualifiedName::to_cpp_name).join(", "), .culprit.to_cpp_name(), .reason)]
    IgnoredDependent {
        deps: HashSet<QualifiedName>,
        /// The one of `deps` whose own failure `reason` explains. Naming it
        /// matters when there are several: the reason belongs to this one.
        culprit: QualifiedName,
        /// Why `culprit` could not be generated. This is the original problem,
        /// not another `IgnoredDependent`: an item discarded for depending on
        /// something already discarded inherits that item's reason, so the
        /// message a user reads always names the thing that actually went
        /// wrong rather than a chain of items which merely depended on it.
        reason: Box<Self>,
    },
    #[error(transparent)]
    InvalidIdent(InvalidIdentError),
    #[error("This item name is used in multiple namespaces. At present, autocxx and cxx allow only one type of a given name. This limitation will be fixed in future. (Items found with this name: {})", .0.iter().join(", "))]
    DuplicateCxxBridgeName(Vec<String>),
    #[error("This is a method on a type which can't be used as the receiver in Rust (i.e. self/this). This is probably because some type involves template specialization.")]
    UnsupportedReceiver,
    #[error("A rust::Box<T> was encountered where T was not known to be a Rust type. Use rust_type!(T): {}", .0.to_cpp_name())]
    BoxContainingNonRustType(QualifiedName),
    #[error("A qualified Rust type was found (i.e. one containing ::): {}. Rust types must always be a simple identifier.", .0.to_cpp_name())]
    RustTypeWithAPath(QualifiedName),
    #[error("This typedef was nested within another struct/class. autocxx is unable to represent inner types if they might be abstract. Unfortunately, autocxx couldn't prove that this type isn't abstract, so it can't represent it.")]
    NestedOpaqueTypedef,
    #[error("This type is declared protected or private in a class, is nested in a class which is, or names such a type. Code autocxx generates is outside every class, so C++ does not let it name the type.")]
    NonPublicNestedType,
    #[error("A mutable C++ reference to rust::Str appears here. cxx spells Rust's `&str` as a `rust::Str` value, so `rust::Str&` would become `Pin<&mut &str>` in Rust: C++ owns that slot and may write a (pointer, length) pair of its own into it, leaving Rust holding a `&str` whose lifetime nothing has checked. As a parameter, take the `rust::Str` by value - that is how cxx hands a `&str` across - or write `const rust::Str&` if C++ only reads it; the `safety!(unsafe_references_wrapped)` policy accepts the mutable reference as well, wrapping it in a C++ reference type out of which a `&str` can only be got by an unsafe call the caller vouches for. As a return, a borrowed string needs some input reference for autocxx to give it a lifetime, and without one a `rust::Str` or `const rust::Str&` return is turned down too, so return an owned `rust::String`.")]
    MutableReferenceToRustStr,
    #[error("A std::string_view would have to be handed to Rust here - returned, read out of a variable, or reached through a holder. autocxx goes only the other way: Rust never holds a std::string_view, and has no type which is one, because a view is a borrowed (pointer, length) pair over characters something else owns and autocxx has no way to tie that borrow to anything whose lifetime it can check. (A view built from an input reference might outlive it; one built from a C++ global might not outlive a call that reassigns it.) Hand over an owned std::string instead, which arrives as a cxx::UniquePtr<cxx::CxxString>. Parameters are the supported direction: a std::string_view parameter takes anything implementing AsCppStringView - a &str, a &[u8], or a C++ string - and the view is built in C++ over those bytes for the duration of the one call.")]
    StringViewOutOfCpp,
    #[error("A mutable C++ reference to std::string_view appears in a parameter here. autocxx builds a std::string_view in C++ out of bytes Rust lends for the call, and it can only hand that view to the function by value or by const reference: a mutable reference says the function may assign to the view, and there is nowhere for Rust to see the result - it never holds a std::string_view. Write const std::string_view& if the function only reads it, or take it by value. If the mutable reference is how the function hands characters back, return an owned std::string instead.")]
    MutableStringViewRef,
    #[error("A pointer to, or an rvalue reference to, a std::string_view appears in a parameter here. Either way it is a handle to a view which already exists, and Rust never holds a std::string_view for one to point at - autocxx builds the view in C++, out of bytes the caller lends for the one call. Take the std::string_view by value, or as a const std::string_view&, and autocxx will build it; if the pointer is there so that C++ can hand characters back, return an owned std::string instead.")]
    IndirectStringView,
    #[error("A std::string_view parameter appears here, but this include_cpp! says exclude_utilities!. The AsCppStringView trait which such a parameter takes is generated alongside the string utilities, so it is not available. Drop exclude_utilities!, or change the C++ to take a const std::string&.")]
    StringViewWithoutUtilities,
    #[error("This function returns an rvalue reference (&&) which is not yet supported.")]
    RValueReturn,
    #[error("This method is rvalue-reference-qualified (`&&`), so it can only be called on an object which is about to be discarded. autocxx always holds C++ objects behind a reference or a smart pointer, so it has no way to express that; the method is therefore not generated. See https://github.com/google/autocxx/issues/837.")]
    RValueRefQualifiedMethod,
    #[error("autocxx cannot reproduce this virtual method's exception specification on a subclass override. libclang reports `noexcept(expr)` without saying which way its operand resolved, reports `throw(A, B)` without the types it names, and reports a specification it has not computed or instantiated as nothing at all. C++ requires an override to allow no more exceptions than the method it overrides, so no specification autocxx could write on the override would be known to be correct; the subclass gets no override for this method, and the superclass's own implementation stands where it has one. See https://github.com/google/autocxx/issues/1435.")]
    UnreproducibleExceptionSpecification,
    #[error("This method is private")]
    PrivateMethod,
    #[error("This method is protected, so C++ lets only its class and classes derived from it call it, and code autocxx generates is neither.")]
    ProtectedMethod,
    #[error("This type's C++ destructor is inaccessible (private, protected or deleted), so Rust could never destroy one of these. autocxx therefore does not generate constructors, copy/move support or smart pointer support for it; you can still call its methods on a reference or pointer obtained from C++. See https://github.com/google/autocxx/issues/829.")]
    DestructorInaccessible,
    #[error("This function {} {} by value. The destructor of {} is private, protected or deleted, and C++ destroys a value passed or returned in the code making the call, so it will not let the generated code make it. {} can still be reached through a reference or pointer obtained from C++.", if *.returned { "returns" } else { "takes" }, .ty, .ty, .ty)]
    ValueOfUndestroyable { ty: String, returned: bool },
    #[error("This function {} {} by value. It holds {}, which C++ gives no destructor anyone may call, and C++ destroys a value passed or returned in the code making the call, so it will not let the generated code make it. {} can still be reached through a reference or pointer obtained from C++.", if *.returned { "returns" } else { "takes" }, .ty, .part, .ty)]
    ValueHoldingUndestroyable {
        ty: String,
        part: String,
        returned: bool,
    },
    #[error("This function {} a std::vector<{element}> which Rust would hold in a cxx::UniquePtr. cxx supports that only for an element its C++ can move and destroy, and {element} {reason}.", if *.returned { "returns" } else { "takes" })]
    VectorOfUnsupportedElement {
        element: String,
        reason: &'static str,
        returned: bool,
    },
    #[error("autocxx does not know how to generate bindings to operator=")]
    AssignmentOperator,
    #[error("autocxx does not bind an operator= declared =default, because C++ defines it as deleted where a member or base cannot be assigned and autocxx cannot tell whether it is. Give it a body in C++ to have it bound as operator_assign.")]
    DefaultedAssignmentOperator,
    #[error("autocxx calls an operator= through a pointer to member typed with its exact C++ signature, which cannot be written for this one: {0}.")]
    AssignmentInexact(String),
    #[error("This function was marked =delete")]
    Deleted,
    #[error("This special member function was declared =default, but the C++ rules define it as deleted - a member or base has no accessible version of it, or the class has a const or reference member with no initializer. See https://github.com/google/autocxx/issues/815.")]
    DefaultedButDeleted,
    #[error("This special member function was declared =default, but autocxx cannot tell whether it compiles: it uses the {member} of its {dependency}, which comes from a template, and C++ compiles the definition only when something uses it. Write it out in the C++ source instead, or make one through a C++ factory function.")]
    DefaultedMayNotCompile {
        dependency: String,
        member: &'static str,
    },
    #[error("This special member function was declared =default, but autocxx cannot tell whether C++ defines it or deletes it, because it does not understand {0}. Write it out in the C++ source instead, or make one through a C++ factory function.")]
    DefaultedBesideInstantiationBase(String),
    #[error("This special member function was declared =default, and the class holds {0} both as a virtual base and as a base subobject of its own. The MSVC compiler rejects the definition it writes for it: it converts the source to {0}, which is ambiguous (error C2594). Clang and GCC accept it, so this applies only where the target is MSVC. Write it out in the C++ source instead.")]
    DefaultedRejectedByMsvc(String),
    #[error("This structure has an rvalue reference field (&&) which is not yet supported.")]
    RValueReferenceField,
    #[error("A function pointer appears in this signature where autocxx does not bind one: it binds a pointer to a function taken or returned by value, and holds one as struct field data, but not a pointer or reference to a function pointer or an array of them. {advice}", advice = FUNCTION_POINTER_ADVICE)]
    FunctionPointerInSignature,
    #[error("A Rust closure cannot be passed as this function pointer, because {0}. Its `_fn` entry point takes the function as an Option<unsafe extern \"C\" fn(..)>, with the reference as a raw pointer, instead. {advice}", advice = FUNCTION_POINTER_ADVICE)]
    FunctionPointerRawOnly(String),
    #[error("This function pointer parameter has a signature autocxx cannot carry: {0}. {advice}", advice = FUNCTION_POINTER_ADVICE)]
    UnsupportedFunctionPointerSignature(String),
    #[error("This function returns a function pointer whose signature autocxx cannot carry: {0}. {advice}", advice = FUNCTION_POINTER_ADVICE)]
    UnsupportedFunctionPointerReturnSignature(String),
    #[error("The C++ variable {variable} holds a pointer to a function of type `{written}`, whose signature autocxx cannot carry: {reason}. A variable of function pointer type is read and written as an `Option<unsafe extern \"C\" fn(..)>`, and its signature follows the rules a callback's does: see https://autocxx.dev/rust_calls.html#callbacks.")]
    UnsupportedFunctionPointerVariable {
        variable: String,
        written: String,
        reason: String,
    },
    #[error("This parameter is a reference to a function ({0}). autocxx passes a function pointer as an Option, whose None a reference cannot take; declare the parameter as a pointer, or wrap the function in C++ which takes one. {advice}", advice = FUNCTION_POINTER_ADVICE)]
    FunctionReferenceParameter(String),
    #[error("This function returns a reference to a function ({0}). autocxx hands back a function pointer as an Option, which says nothing of a reference never being null; return a pointer, or wrap the function in C++ which does. {advice}", advice = FUNCTION_POINTER_ADVICE)]
    FunctionReferenceReturn(String),
    #[error("This parameter or return is a pointer to member function ({0}). Calling one needs an object, and its size and representation depend on the class and the compiler, so it is not a plain function pointer and autocxx does not bind it. {advice}", advice = FUNCTION_POINTER_ADVICE)]
    MemberFunctionPointer(String),
    #[error("This function pointer parameter is spelled with a type C++ cannot name from outside its scope ({0}), so autocxx cannot write the cast which hands it on.")]
    UnspellableFunctionPointer(String),
    #[error("This function pointer's type ({0}) has {1}, which autocxx does not read, so it cannot write the cast which hands it on.")]
    UnreadFunctionPointerType(String, String),
    #[error("This type was not on the allowlist, so we are not generating methods for it.")]
    MethodOfNonAllowlistedType,
    #[error("This type is templated, so we can't generate bindings. We will instead generate bindings for each instantiation.")]
    MethodOfGenericType,
    #[error("Another constructor of this class takes the same parameters, except that one of the two takes {parameter} by value and the other by reference. The argument autocxx passes fits both equally well, so C++ overload resolution cannot choose between them and the generated call would not compile. A constructor has no name or address to select it by, so no call can reach this one. Bind a C++ function of your own which constructs the object the way you want.")]
    AmbiguousConstructorOverload { parameter: String },
    #[error("Another overload of this name takes the same parameters, except that one of the two takes {parameter} by value and the other by reference. The argument autocxx passes fits both equally well, so C++ overload resolution cannot choose between them, and the C++ wrapper autocxx generates for this overload calls it by name, which would not compile. Bind a C++ function of your own which calls the overload you want through a cast to its exact function pointer type.")]
    AmbiguousOverloadCall { parameter: String },
    #[error("Another constructor of this class, bound as {other}, takes the same parameters followed by {defaulted} with default arguments, so a construction passing these arguments matches both and C++ overload resolution cannot choose between them. A constructor has no name or address to select it by, so no call can reach this one; {other} can be called with every argument written out.")]
    AmbiguousConstructorDefaultArguments { other: String, defaulted: usize },
    #[error("Another overload of this name, bound as {other}, takes the same parameters followed by {defaulted} with default arguments, so a call passing these arguments matches both and C++ overload resolution cannot choose between them. The C++ wrapper autocxx generates for this overload calls it by name, which would not compile. Bind a C++ function of your own which calls the overload you want through a cast to its exact function pointer type.")]
    AmbiguousCallDefaultArguments { other: String, defaulted: usize },
    #[error("C++ declares another function of this name{other}, of types autocxx cannot tell apart from those of {full}{signature} or which it could bind better, so a call by name leaving out the {left_out} of {full} may not select {full}. autocxx generates no such form; pass every argument to {full}.")]
    OmittedArgumentsReachAnotherOverload {
        full: String,
        /// `` (`f(int32_t, bool)`)``, or empty where a parameter has no spelling.
        signature: String,
        /// `, `f(const Name&, bool)`, which accepts 1 argument`, `, bound as
        /// f1, which accepts 1 argument`, or without the other declaration
        /// where the declarations' types are not all known.
        other: String,
        /// `last argument`, `last 2 arguments`.
        left_out: String,
    },
    #[error("A call to this name may also reach a declaration autocxx knows too little about to rule out - a template, a using-declaration or one bindgen did not report - so a call leaving out the {left_out} of {full} may not select {full}. autocxx generates no such form; pass every argument to {full}.")]
    OmittedArgumentsReachHiddenDeclarations { full: String, left_out: String },
    #[error("{full} is a member of a class template which declares others of its name, and an instantiation may declare others still - an explicit specialization, say - so a call leaving out the {left_out} of {full} may not select {full}. autocxx generates no such form; pass every argument to {full}.")]
    OmittedArgumentsOfOverloadedInstantiationMember { full: String, left_out: String },
    #[error("The callback! directive for {full} pairs the parameter {parameter}, which a call leaving out the {left_out} does not pass, with one that call passes. autocxx generates no such form; pass every argument to {full}.")]
    OmittedArgumentIsPairedByCallback {
        full: String,
        parameter: String,
        left_out: String,
    },
    #[error("The returns_borrow_from! directive for {full} names the parameter {parameter}, which a call leaving out the {left_out} does not pass. autocxx generates no such form; pass every argument to {full}.")]
    OmittedArgumentIsBorrowSource {
        full: String,
        parameter: String,
        left_out: String,
    },
    #[error("The base class {base} declares several members of this name. On this class autocxx binds each public instance member function of them which it can call through a pointer to member typed with that function's exact C++ signature, so neither overload resolution nor default arguments decide what is called; each such binding's doc comment gives the signature it binds. These members are not bound here: {left_out}. Call them on a reference to {base} instead - where that base is generated too, its AsRef impl hands you a shared one, which reaches the members callable on a const receiver - or bind a C++ function of your own which takes the deriving class and calls the member there.")]
    InheritedOverloadsLeftOut {
        /// The base's C++ spelling: bindgen's flattened identifier for a
        /// nested base (`Outer_Base`) names nothing in C++.
        base: String,
        /// Each member left out, with why, joined.
        left_out: String,
    },
    #[error("C++ inherits this member function from {base}, a class template instantiation which an `instantiable!` directive names. autocxx does not bind it on this class: {reason}")]
    InheritedFromInstantiationWithheld {
        /// The instantiation's C++ spelling.
        base: String,
        reason: InstantiationMemberWithheld,
    },
    #[error("This member of an overload set a base class declares is not inherited onto this class: {0}. autocxx calls an inherited member of an overload set only through a pointer to member typed with its exact C++ signature.")]
    InheritedOverloadInexact(String),
    #[error("autocxx calls a member function of a class template instantiation only through a pointer typed with the member as the class template declares it, so that a specialization declaring it otherwise fails to compile rather than converting a value. It cannot write that type exactly: {0}.")]
    InstantiationMemberInexact(String),
    #[error("This call operator shares its class with others, so autocxx calls it through a pointer typed with its own declaration, which a call by name could confuse with another through a default argument; and it cannot write that type exactly: {0}.")]
    OverloadedCallOperatorInexact(String),
    #[error("This function shares its name with others, so autocxx calls it through a pointer typed with its own declaration, which a call by name could confuse with another through a default argument; and it cannot write that type exactly: {0}.")]
    OverloadInexact(String),
    #[error("The base class {base} declares this name both for itself and through a using-declaration, so its members of that name are a set merged with a base of its own. autocxx inherits a member of a set onto a deriving class only where it knows every declaration the set holds, and bindgen reports the using-declaration without saying which members it brings in. Call the member you want on a reference to {base} instead - where that base is generated too, its AsRef impl hands you a shared one, which reaches the members callable on a const receiver - or bind a C++ function of your own which takes the deriving class and picks the member there; the mutable ones need that route.")]
    InheritedMergedName {
        /// The base's C++ spelling: bindgen's flattened identifier for a
        /// nested base (`Outer_Base`) names nothing in C++.
        base: String,
    },
    #[error("{base}'s member of this name is not bound on this class: this class's using-declaration brings it in beside a member function of its own of the name. C++ hides it behind an own member with the same parameter types, constness and ref-qualifier. autocxx tells two members apart by the number of parameters, a trailing `...`, `const` and `volatile`, differing ref-qualifiers and parameter types which cannot be one C++ type, such as a class and a number or `char` and `int`, but not two integer types of one signedness, which may be; none of those tells an own member of this class apart from the base's here. Call it on a reference to {base} instead or bind a C++ function of your own which takes this class and calls it.")]
    UsingDeclaredMemberMayBeHidden {
        /// The base's C++ spelling.
        base: String,
    },
    #[error("This class's using-declaration brings in a static member function {base} declares of this name, which autocxx does not bind on this class: {why}. Call it through {base} where it is public there, or bind a C++ function of your own which calls it.")]
    UsingDeclaredStaticLeftOut {
        /// The base's C++ spelling.
        base: String,
        /// Why it is left out.
        why: String,
    },
    #[error("{base}'s member of this name is not bound on this class: this class's using-declaration brings it in beside a member function of its own of the name. Beside an own member autocxx calls the base's member on the receiver cast to {base}, so that the class's own members cannot change which one is called. Code outside the class cannot write that cast here: {base} is not a public base reached exactly once, or its member is not public. Bind a C++ function of your own which takes this class and calls the member there.")]
    UsingDeclaredMemberUnreachable {
        /// The base's C++ spelling.
        base: String,
    },
    #[error("This class inherits {base}'s constructors through a using-declaration, and autocxx binds none of them: {why}. Declare the constructors you need in this class, or bind a C++ function of your own which constructs it.")]
    InheritingConstructors {
        /// The base's C++ spelling.
        base: String,
        /// Why none is bound.
        why: String,
    },
    #[error("This class's using-declaration brings in the several member functions {base} declares of this name. autocxx binds each one it can call on this class without leaving the choice to overload resolution, and each binding's doc comment gives the signature it binds. These are not bound here: {left_out}. Bind a C++ function of your own which takes this class and calls the member you want.")]
    UsingDeclaredOverloadsLeftOut {
        /// The base's C++ spelling.
        base: String,
        /// Each member left out, with why, joined.
        left_out: String,
    },
    #[error("This class's using-declaration or using-enum-declaration brings in enumerators autocxx does not bind on this class as associated constants: {why}. Use them through their enumeration instead.")]
    UsingDeclaredEnumeratorsLeftOut {
        /// Why they are not bound.
        why: String,
    },
    #[error("This class's {declaration} names a member of {base}, a class template instantiation, and autocxx binds nothing for it on this class: {why}. Use it through a C++ function of your own instead.")]
    UsingDeclaredInstantiationMember {
        /// The declaration as the header writes it.
        declaration: String,
        /// The instantiation as the header writes it.
        base: String,
        /// Why nothing is bound.
        why: String,
    },
    #[error("This instantiation's class template writes {declaration}, which brings nothing autocxx binds into the instantiation: autocxx binds on an instantiation only the member functions its class template declares itself, and bindgen reports nothing of what a using-declaration in a class template names once it is instantiated. Use the member through a C++ function of your own instead.")]
    UsingInClassTemplate {
        /// The declaration as the header writes it.
        declaration: String,
    },
    #[error("This class's using-declaration names a member of {base} which is no member function autocxx binds on this class: a data member, a member type or a member function template, or a member of a base autocxx did not generate. Use it through {base} instead.")]
    UsingDeclaredNonFunction {
        /// The base's C++ spelling.
        base: String,
    },
    #[error("This class's using-declaration makes a data member of {base} public here which is not public there, and autocxx writes no accessor for it: it is a bitfield, a member of an anonymous union or struct, or a member of a class whose layout bindgen did not generate. Bind a C++ function of your own which takes this class and reads or writes the member.")]
    UsingDeclaredMemberWithoutField {
        /// The C++ name of the class declaring the member.
        base: String,
    },
    #[error("This class's using-declaration makes a data member of {base} public here which is not public there, and autocxx writes no accessor for it: this class holds more than one {base} base subobject, which makes reading the member on it ambiguous in C++. Bind a C++ function of your own which takes this class and reads or writes the member in the subobject you mean.")]
    UsingDeclaredMemberOfRepeatedBase {
        /// The C++ name of the class declaring the member.
        base: String,
    },
    #[error("This class's using-declaration makes a data member of {base} public here which is not public there, and autocxx writes no accessor for it: {unseen}, so autocxx cannot count its {base} base subobjects, and reading the member on it is ambiguous in C++ where there are more than one. Bind a C++ function of your own which takes this class and reads or writes the member in the subobject you mean.")]
    UsingDeclaredMemberThroughUnseenBase {
        /// The C++ name of the class declaring the member.
        base: String,
        unseen: String,
    },
    #[error("This class's using-declaration names a member type of {base} which is protected or private there, or declared in a class which is, and autocxx did not generate it as this class's member. It does so where neither class is in a class template, code outside every class can name this class and the member type is written only with types code outside every class can name or autocxx generates as members of such a class. Use the type it stands for where code outside every class can name it, or bind a C++ function of your own which takes this class and uses the type.")]
    UsingDeclaredNonPublicType {
        /// The base's C++ spelling.
        base: String,
    },
    #[error("This class's using-declaration names a member of {base} which autocxx does not bind on this class. That is so for a member of a base reached more than once and for a name more than one using-declaration brings in, here or in {base}. Use it through {base} instead, or bind a C++ function of your own which takes this class and uses it.")]
    UsingDeclarationNotFollowed {
        /// The base's C++ spelling.
        base: String,
    },
    #[error("This class's using-declaration names a member of {base} which autocxx does not bind on this class: {unseen}, so autocxx cannot count its {base} base subobjects, and C++ rejects a call through this class where there are more than one. Use it through {base} instead, or bind a C++ function of your own which takes this class and uses it.")]
    UsingDeclarationThroughUnseenBase {
        /// The base's C++ spelling.
        base: String,
        unseen: String,
    },
    #[error("This member function takes a C++23 explicit object parameter (`this Self& self`), which autocxx does not bind: bindgen reports the object parameter as an ordinary one, and a binding made from that would pass the object twice. Bind a C++ function of your own which takes the class and calls the member there.")]
    ExplicitObjectMemberFunction,
    #[error("This member function is declared `volatile`, which autocxx does not bind: bindgen does not report the qualifier, so a binding would treat the member as one which is not `volatile`. Beside an overload of the same name which is not `volatile` it would call that overload instead, and on its own the C++ generated for it may not compile. Bind a C++ function of your own which takes the class and calls the member there.")]
    VolatileMemberFunction,
    #[error("This function is `consteval`: C++ lets only a constant expression call it or take its address, while a call from Rust passes values known only at run time. autocxx binds an immediate function only where it is a free function or a static member taking no parameters, which it calls by name. Bind a C++ function of your own which calls it with constant arguments, or declare it `constexpr`.")]
    ConstevalFunction,
    #[error("autocxx could not read the Rust signature bindgen reported for this member function of a class template: {0}. Nothing about the C++ decides this - bindgen renders that signature from the Rust types it would itself have generated - so there is nothing to change in the header; please report it.")]
    TemplateMemberSignatureNotRust(String),
    #[error("This is a member function template, declared with template parameters of its own ({0} of them). autocxx does not bind member function templates: a call has to reach one chosen specialization, and nothing autocxx generates can name one. Bind a non-template C++ function which calls it, choosing the template arguments there. Writing an explicit specialization or an explicit instantiation in the header is not enough on its own - libclang reports either outside the class, so autocxx does not see it as a member.")]
    MemberFunctionTemplate(usize),
    #[error("The class template this type instantiates declares a member function template of this name, with template parameters of its own ({0} of them). autocxx does not bind member function templates: a call has to reach one chosen specialization, and nothing autocxx generates can name one. Bind a non-template C++ function which calls it, choosing the template arguments there; writing an explicit specialization or an explicit instantiation in the header is not enough on its own, libclang reporting either outside the class. Only the class template was read for this: bindgen reports nothing about a specialization, so an explicit specialization for these template arguments may declare something else entirely.")]
    MemberFunctionTemplateOfClassTemplate(usize),
    #[error("C++ declares a conversion operator to {0} here, and bindgen generated no function for it, so autocxx has nothing to bind: it is deleted, or bindgen declined it. Add a named C++ accessor - `{0} value() const`, say - and bind that instead.")]
    ConversionOperator(String),
    #[error("C++ declares a conversion operator to {target} here, which autocxx cannot bind: {reason} Add a named C++ accessor - `{target} value() const`, say - and bind that instead.")]
    ConversionOperatorNotBound {
        target: String,
        #[source]
        reason: Box<Self>,
    },
    #[error("autocxx cannot write the type this conversion operator converts to, {target}, in the C++ it generates: {reason}.")]
    ConversionTargetNotSpellable { target: String, reason: String },
    #[error("The class holds more than one {base} base subobject, reached through different paths, and {base} declares this member, so C++ finds a call of it on the class ambiguous. Call it on a reference to {base} reached through one of the paths instead.")]
    InheritedFromSeveralSubobjects { base: String },
    #[error("The base class {base} declares a conversion operator to {target}, which autocxx binds on {base} and not on a class deriving from it. A const one is reachable through the AsRef impl which hands you a reference to {base}, where that base is generated too; for another, bind a C++ function of your own which takes the deriving class and converts it there.")]
    InheritedConversionOperator { base: String, target: String },
    #[error("autocxx does not let a Rust subclass override a conversion operator: the C++ peer class would have to declare it under its C++ name, `operator` and a type, which autocxx does not write. The subclass gets no override for it, and the superclass's own implementation stands where it has one.")]
    OverrideOfConversionOperator,
    #[error("C++ declares a call operator here, with parameters of its own ({0} of them), and bindgen generated no function for it, so autocxx has nothing to bind: it is deleted, or bindgen declined it. Add a named C++ method which does what the operator does, and bind that instead.")]
    CallOperator(usize),
    #[error("C++ declares a call operator here, which autocxx cannot bind: {0} Add a named C++ method which does what the operator does, and bind that instead.")]
    CallOperatorNotBound(#[source] Box<Self>),
    #[error("autocxx does not let a Rust subclass override a call operator: the C++ peer class would have to declare it as `operator()`, which autocxx does not write. The subclass gets no override for it, and the superclass's own implementation stands where it has one.")]
    OverrideOfCallOperator,
    #[error("C++ declares {0} here, and bindgen generated no function for it, so autocxx has nothing to bind: it is deleted or unavailable, or bindgen declined it. Add a named C++ method which does what the operator does, and bind that instead.")]
    ComparisonOperator(String),
    #[error("C++ declares {operator} here, which autocxx cannot bind: {reason} Add a named C++ method which does what the operator does, and bind that instead.")]
    ComparisonOperatorNotBound {
        operator: String,
        #[source]
        reason: Box<Self>,
    },
    #[error("C++ declares {operator} here, which autocxx binds as {name}, but the class has a member of that name already, which keeps it. Rename one of them in C++, or add a named C++ method which does what the operator does, and bind that instead.")]
    ComparisonOperatorNameTaken { operator: String, name: String },
    #[error("Its first parameter takes the class by rvalue reference, which the receiver of a method, a reference to an object which stays where it is, cannot stand for.")]
    ComparisonFirstOperandRValueReference,
    #[error("It is a friend defined in the class, which only argument-dependent lookup finds, so autocxx could call it only as C++ code compares, and C++ declares another function of this comparison over the class, or a member of it in a base, which that comparison may call instead.")]
    HiddenFriendComparisonContested,
    #[error("It is a friend defined in a class, which only argument-dependent lookup finds, declared in another class than the one its first operand is. That lookup searches the classes of the operands, so the comparison C++ code writes need not call it.")]
    HiddenFriendComparisonOfAnotherClass,
    #[error("It is a friend defined in the class, which only argument-dependent lookup finds, so autocxx could call it only as C++ code compares. The class declares a conversion function, so that comparison also considers the built-in comparisons of the value the class converts to.")]
    HiddenFriendComparisonOfConvertingClass,
    #[error("It is consteval: C++ calls an immediate function with constant arguments only, never taking its address outside a constant expression, so nothing called at run time may call it.")]
    ConstevalComparisonOperator,
    #[error("It is deleted or unavailable, so nothing may call it.")]
    UnavailableComparisonOperator,
    #[error("It takes {0} by value, which its binding takes by reference for C++ to copy, and {0} has no public copy constructor to copy it with.")]
    ComparisonOperandNotCopyable(String),
    #[error("It takes {0}, an instantiation of a class template, by value, which its binding would take by reference for C++ to copy, and whether {0} has a public copy constructor is not known: bindgen reports the class template's members, never those of an instantiation.")]
    ComparisonOperandCopyUnknown(String),
    #[error("It takes {0} by value, which its binding takes by reference for C++ to copy, and {0} is abstract, so no object of it can be made.")]
    ComparisonOperandAbstract(String),
    #[error("autocxx calls a comparison operator through a pointer of its exact type, and cannot here: {0}.")]
    ComparisonOperatorInexact(String),
    #[error("C++ declares a three-way comparison operator, operator<=>, here, which autocxx does not bind. The comparison operators C++ declares beside it are bound, as operator_eq, operator_lt and the like; C++20 rewrites the others from operator<=>, and autocxx does not.")]
    ThreeWayComparisonOperator,
    #[error("C++ declares {operator} here, which autocxx does not bind: {reason}")]
    OperatorRefused {
        operator: String,
        reason: crate::cpp_operators::OperatorRefusal,
    },
    #[error("C++ declares {operator} here, which autocxx cannot bind: {reason}")]
    OperatorWithheld {
        operator: String,
        reason: crate::cpp_operators::OperatorWithheld,
    },
    #[error(
        "autocxx calls an operator through a pointer of its exact type, and cannot here: {0}."
    )]
    OperatorInexact(String),
    #[error("autocxx does not let a Rust subclass override an operator: the C++ peer class would have to declare it under its C++ name, `operator+` or the like, which autocxx does not write. The subclass gets no override for it, and the superclass's own implementation stands where it has one.")]
    OverrideOfOperator,
    #[error("autocxx does not let a Rust subclass override a comparison operator: the C++ peer class would have to declare it under its C++ name, `operator==` or the like, which autocxx does not write. The subclass gets no override for it, and the superclass's own implementation stands where it has one.")]
    OverrideOfComparisonOperator,
    #[error("This member function of a class template has a signature which mentions a template parameter, and bindgen reports nothing about a specialization, so autocxx has no way to know what that parameter became in this instantiation. Only the members whose signatures mention no template parameter can be generated for an instantiation. See https://github.com/google/autocxx/issues/723.")]
    TemplateMemberWithDependentSignature,
    #[error("bindgen generated multiple different APIs (functions/types) with this name. autocxx doesn't know how to disambiguate them, so we won't generate bindings for any of them.")]
    DuplicateItemsFoundInParsing,
    #[error("C++ declares a type of this name in the same scope, which hides this {hidden}. Only one of the two can keep the name in the bindings we generate, and it has to be the type, because other bindings may depend on it. Rename the {hidden} in C++ if you need to {} it from Rust.{}", .hidden.used_by(), .numbered_from.as_deref().and_then(|stem| Because::Taken.why(stem)).map(|why| format!(" This note is numbered because {why}.")).unwrap_or_default())]
    HiddenByType {
        hidden: HiddenDeclaration,
        numbered_from: Option<String>,
    },
    #[error(
        "bindgen generated a move or copy constructor with an unexpected number of parameters."
    )]
    ConstructorWithOnlyOneParam,
    #[error("A copy or move constructor was found to take extra parameters. These are likely to be parameters with defaults, which are not yet supported by autocxx, so this constructor has been ignored.")]
    ConstructorWithMultipleParams,
    #[error("A C++ unique_ptr, shared_ptr or weak_ptr was found containing a type which cannot go in that position ({}): either cxx does not accept it there - the three differ, so a shared_ptr may take what a unique_ptr will not - or it is one of the three autocxx wrappers for which this crate ships no cxx container glue: `autocxx::c_i128` and `autocxx::c_u128`, because MSVC has no `__int128`, and `autocxx::c_char8_t`, because `char8_t` is a C++20 keyword and the glue compiles at C++14.", .0.to_cpp_name())]
    InvalidTypeForCppPtr(QualifiedName),
    #[error("A C++ std::vector was found containing a type which cannot be a vector element ({}): either cxx does not accept it there, or it is one of the three autocxx wrappers for which this crate ships no cxx container glue: `autocxx::c_i128` and `autocxx::c_u128`, because MSVC has no `__int128`, and `autocxx::c_char8_t`, because `char8_t` is a C++20 keyword and the glue compiles at C++14.", .0.to_cpp_name())]
    InvalidTypeForCppVector(QualifiedName),
    #[error("A C++ {} was found whose payload C++ qualified `const`. cxx names a container's payload as a plain type, with nowhere to put the qualifier, so the only thing autocxx could declare is a container of a mutable payload - a different C++ type. std::shared_ptr, std::unique_ptr and std::weak_ptr are lowered to an opaque C++ holder instead; this container is not.", .0.to_cpp_name())]
    ConstCxxContainerPayload(QualifiedName),
    #[error("Variadic functions are not supported by cxx or autocxx.")]
    Variadic,
    #[error("autocxx does not bind this declaration: {0}.")]
    RefusedByAttribute(crate::attributes::AttributeRefusal),
    #[error("autocxx does not bind this declaration: C++ gives it hidden visibility and declares it without defining it, so only the binary which defines it can link to it.")]
    HiddenElsewhere,
    #[error("autocxx does not bind this function: it is declared inline and the headers do not define it. C++ requires an inline function to be defined in every translation unit which calls it, and the C++ autocxx generates is one of them.")]
    InlineWithoutDefinition,
    #[error("autocxx does not bind this function: its `enable_if` condition{0} names its parameters, so C++ may call it only with constant arguments, and a call from Rust passes none.")]
    ConditionOnArguments(String),
    #[error("autocxx does not bind this function: its `enable_if` condition{1} goes through the macro `{0}`, so autocxx cannot read whether it names the function's parameters, which would let C++ call it only with constant arguments.")]
    ConditionThroughMacro(String, String),
    #[error("A type had a template inside a std::vector, which is not supported.")]
    GenericsWithinVector,
    #[error("This typedef takes generic parameters, not yet supported by autocxx.")]
    TypedefTakesGenericParameters,
    /// A specialization of a template autocxx turned down. Some, but not
    /// necessarily all, of the reasons the template was turned down apply to a
    /// specialization of it too, so this errs on the side of caution - and
    /// carries the template's own reason, because that reason is the only thing
    /// which says what the user would have to change. Without it the message
    /// named neither the template nor what was wrong with it, which is what
    /// google/autocxx#687 saw on a `base::flat_set<url::Origin>` parameter.
    #[error("Found an attempt at using a specialization of {}, a template autocxx could not generate: {}", .name.to_cpp_name(), .reason)]
    ConcreteVersionOfIgnoredTemplate {
        name: QualifiedName,
        reason: Box<Self>,
    },
    /// Two `concrete!` directives whose texts name one C++ type.
    #[error(
        "{first} and {second} name the same C++ type, which takes one name: remove one of them."
    )]
    ConcreteDirectivesForOneType { first: String, second: String },
    /// A `concrete!` directive naming an instantiation of an alias template.
    #[error("concrete!(\"{text}\", {name}) names an instantiation of an alias template, which concrete! cannot name: write the type the alias template stands for.")]
    ConcreteDirectiveForAliasTemplate { text: String, name: String },
    /// A `concrete!` directive naming a type autocxx turned down.
    #[error("concrete!(\"{text}\", {name}) names a type autocxx does not bind: {why}")]
    ConcreteDirectiveNotBound {
        text: String,
        name: String,
        why: String,
    },
    /// A type a `concrete!` directive names, met where another type already
    /// has the directive's name.
    #[error("Another type already has the name {0}, which a concrete! directive gives this one.")]
    ConcreteNameOfAnotherType(String),
    /// A `concrete!` directive choosing a name the headers use.
    #[error("{directive} gives the type the name {name}, which the headers this include_cpp! block includes give {what} already: choose another name.")]
    ConcreteNameTaken {
        directive: String,
        name: String,
        what: &'static str,
    },
    /// An `extern_cpp_type!` or `extern_cpp_opaque_type!` directive naming an
    /// instantiation which autocxx cannot tell apart from other types by its
    /// template and arguments.
    #[error("{0} names no instantiation autocxx can identify by its template and arguments, so nothing in this include_cpp! block can be found to be that type. An import takes an instantiation of a class template declared in a namespace, other than an inline namespace outside the standard library, written without an alias template, whose arguments are types each declared in such a namespace, or built-in types other than wchar_t, char8_t, char16_t, char32_t, __int128 and long double, or pointers to either, nothing volatile; and not a type autocxx binds as a cxx type, such as std::vector<int>.")]
    ImportedTypeUnidentified(String),
    /// Two directives giving one name to two types.
    #[error("{first} and {second} give the name {name} to two different C++ types: each type takes its own name.")]
    TwoTypesOneName {
        first: String,
        second: String,
        name: String,
    },
    /// An import of an instantiation by a name the headers use for something
    /// else.
    #[error("{directive} declares the type as {name}, which the headers this include_cpp! block includes give {what} already.")]
    ImportedNameTaken {
        directive: String,
        name: String,
        what: &'static str,
    },
    /// A name autocxx generates beside a `concrete!` type which something
    /// else has.
    #[error("{directive} gives the type the name {name}, beside which autocxx generates {companion}, and {by} has that name already: choose another name.")]
    ConcreteCompanionTaken {
        directive: String,
        name: String,
        companion: String,
        by: String,
    },
    /// A completed specialization passed by value, or taken or returned by
    /// value or by rvalue reference by an overridable method.
    #[error("A {0} is bound by reference, through std::unique_ptr or as a by-value return; passing one by value is not supported, nor is overriding a virtual method which takes or returns one by value or by rvalue reference, which the override would take by value. To call such a function, take the specialization by const reference instead, or reach the function through a C++ function of your own which takes it by reference and passes it on. To override a method taking one, derive a C++ class whose override passes it on by const reference to a virtual method of its own, and override that one.")]
    SpecializationByValue(String),
    /// A completed specialization returned by `const` value, which the
    /// wrapper could only copy into its `std::unique_ptr`.
    #[error("A {0} returned by const value is not supported: the const return cannot be moved from, so binding it would copy it with every element it holds, which would not compile for a type that cannot be copied. Return it non-const.")]
    SpecializationByConstValue(String),
    #[error("This type refers to a generic type parameter of an outer type, which is not yet supported.")]
    ReferringToGenericTypeParam,
    #[error("This forward declaration was nested within another struct/class. autocxx is unable to represent inner types if they are forward declarations.")]
    ForwardDeclaredNestedType,
    #[error("The enum {} is not bound: {}. Rust would read and write its values at a width C++ does not use.", .0.to_cpp_name(), .1)]
    UnsupportedEnumRepresentation(QualifiedName, String),
    #[error("Problem handling function argument {arg}: {err}")]
    Argument {
        arg: String,
        #[source]
        err: Box<Self>,
    },
    #[error("autocxx could not tell what C++ reference this function returns. A reference return reaches the code which builds the conversion either as a Rust reference or as the raw pointer the type converter makes of one, and this was neither - it was `{0}`. This is an autocxx bug rather than anything wrong with the C++; please report the header which produced it.")]
    UnexpectedReferenceReturn(String),
    #[error("autocxx has to hand this parameter to the cxx::bridge as a raw pointer, and the type converter rendered it as `{0}` instead. This is an autocxx bug rather than anything wrong with the C++; please report the header which produced it.")]
    ParameterWasNotAPointer(String),
    #[error("autocxx builds a C++ subclass peer by inverting each of the conversions the ordinary wrapper performs, and one of this function's has no opposite to invert to. A std::string_view parameter is the one case which is meant: calling such a method from Rust is supported, but overriding it from Rust is not, because the way in builds the view from bytes Rust lends for the call and the way out would have to hand Rust a borrow of C++'s characters with no lifetime anything had checked. Anything else reaching this is an autocxx bug rather than a problem with the C++; please report the header which produced it.")]
    NonInvertibleConversion,
}

/// The kind of C++ data member for which autocxx generates no accessor, named
/// in [`ConvertErrorFromCpp::UnrepresentableDataMember`].
///
/// Each of these is refused where the accessor is synthesized rather than left
/// to the conversion machinery, because what the machinery would write is C++
/// which does not compile.
/// Why a member function a class inherits from an `instantiable!`
/// instantiation is not bound on the class; see
/// [`ConvertErrorFromCpp::InheritedFromInstantiationWithheld`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum InstantiationMemberWithheld {
    #[error("its signature mentions a parameter of the class template. autocxx does not work out what that parameter is in this instantiation. Bind a C++ function of your own which takes this class and calls the member.")]
    DependentSignature,
    #[error("this class declares a member of the same name, which hides it in C++.")]
    Hidden,
    #[error("a using-declaration in a protected or private section of this class, or of a class it derives from on the way, gives it that access, so code outside cannot call it on this class.")]
    NotPublicThroughUsing,
    #[error("another method of this class already has its name. Bind a C++ function of your own which takes this class and calls the member.")]
    NameTaken,
    #[error("it is not bound on the instantiation itself. A class deriving from the instantiation gets only the members the instantiation has.")]
    NotBoundOnInstantiation,
    #[error("this class may hold more than one subobject of that instantiation, so C++ cannot tell which one to call it on.")]
    AmbiguousSubobject,
    #[error("another base of this class which is a class template instantiation declares a member of the same name, so a call of it on this class is ambiguous in C++.")]
    AmbiguousName,
    #[error("another base of this class declares a member of the same name, so a call of it on this class is ambiguous in C++.")]
    AmbiguousNameWithClass,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnrepresentableMember {
    /// C++ cannot return an array by value, and the reference to one it can
    /// return is not something the bridge spells - cxx writes a Rust `[T; N]`
    /// as `std::array<T, N>`, which is a different C++ type.
    Array,
    /// A reference member. Reading one through the accessor's own reference to
    /// the object is an indirection nothing in the bridge spells, and whether
    /// the result should be borrowed from the object or from what the member
    /// refers to is a question C++ does not answer.
    Reference,
    /// A `volatile` member whose accessor would have to borrow.
    ///
    /// Only this shape. A by-value getter is `obj.member` in the generated
    /// C++, and reading a `volatile` glvalue is a volatile access, so the read
    /// really happens, once per call, and Rust receives the copy - those are
    /// generated as normal. A borrowed getter instead hands Rust a reference
    /// and lets Rust read it, which is an ordinary load; it also does not
    /// compile, since the `const T&` it returns will not bind to a
    /// `const volatile T`.
    Volatile,
    /// Anything else the type converter made of the member which an accessor's
    /// return type cannot be written around. It makes a field's type a path, a
    /// pointer, an array or a reference, so this is what a fourth kind would
    /// be answered with rather than something a reader has to check for.
    Unrepresentable,
}

impl std::fmt::Display for UnrepresentableMember {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Array => "an array",
            Self::Reference => "a reference",
            Self::Volatile => {
                "`volatile`, and not of a scalar type - a built-in, an enumeration or a \
                 pointer - which is the only kind C++ can copy out of a `volatile` object. \
                 Copying a class calls a constructor, and an implicitly declared copy \
                 constructor takes `const T&` or `T&`, neither of which a `volatile T` \
                 binds to. Handing the member back \
                 by reference instead is no better: that leaves Rust to do the reading, as \
                 an ordinary load with none of what the qualifier asked for, and the \
                 `const T&` returned will not bind to a `const volatile T` either. A \
                 `volatile` member of scalar type is unaffected: its getter reads it in \
                 C++, where the access really is volatile"
            }
            Self::Unrepresentable => "of a kind autocxx has no accessor shape for",
        })
    }
}

/// Which type a [`ConvertErrorFromCpp::TypeContainingUngeneratableTypedef`]
/// should blame, if it is not the typedef the reader is already looking at.
///
/// Usually the two differ and naming the culprit is the whole point. They are
/// the same where bindgen erased the type a typedef named: the alias is then
/// the only name that type has, and "could not generate `Alias`" straight
/// after "using `Alias`" would say nothing twice.
fn culprit_clause(name: &QualifiedName, culprit: &QualifiedName) -> String {
    if name == culprit {
        String::new()
    } else {
        format!(" because it could not generate {}", culprit.to_cpp_name())
    }
}

/// Error types derived from Rust code. This is separate from [`ConvertError`] because these
/// may have spans attached for better diagnostics.
#[derive(Debug, Clone, Error)]
pub enum ConvertErrorFromRust {
    #[error("extern_rust_function only supports limited parameter and return types. This is not such a supported type")]
    UnsupportedTypeForExternFun,
    #[error("extern_rust_function requires a fully qualified receiver, that is: fn a(self: &SomeType) as opposed to fn a(&self)")]
    ExternRustFunRequiresFullyQualifiedReceiver,
    #[error("extern_rust_function cannot support &mut T references; instead use Pin<&mut T> (see cxx documentation for more details")]
    PinnedReferencesRequiredForExternFun,
    #[error("extern_rust_function cannot currently support qualified type paths (that is, foo::bar::Baz). All type paths must be within the current module, imported using 'use'. This restriction may be lifted in future.")]
    NamespacesNotSupportedForExternFun,
    #[error("extern_rust_function signatures must never reference Self: instead, spell out the type explicitly.")]
    ExplicitSelf,
}

/// A [`ConvertErrorFromRust`] which also implements [`miette::Diagnostic`] so can be pretty-printed
/// to show the affected span of code.
#[derive(Error, Debug, Diagnostic, Clone)]
#[error("{err}")]
pub struct LocatedConvertErrorFromRust {
    err: ConvertErrorFromRust,
    #[source_code]
    file: String,
    #[label("error here")]
    span: SourceSpan,
}

impl LocatedConvertErrorFromRust {
    pub(crate) fn new(err: ConvertErrorFromRust, span: &Span, file: &str) -> Self {
        Self {
            err,
            span: proc_macro_span_to_miette_span(span),
            file: file.to_string(),
        }
    }
}

/// Ensures that error contexts are always created using the constructors in this
/// mod, therefore undergoing identifier sanitation.
#[derive(Clone, Debug)]
struct PhantomSanitized;

/// The context of an error, e.g. whether it applies to a function or a method.
/// This is used to generate suitable rustdoc in the output codegen so that
/// the errors can be revealed in rust-analyzer-based IDEs, etc.
#[derive(Clone, Debug)]
pub struct ErrorContext(Box<ErrorContextType>, PhantomSanitized);

/// The idents in this structure are sanitized against the names autocxx
/// builds in, but not against Rust itself: a name bindgen gave an item can
/// still be a word Rust reserves. Ask [`ErrorContextType::is_declarable`]
/// before generating anything under one of them.
#[derive(Clone, Debug)]
pub enum ErrorContextType {
    Item(Ident),
    /// An item whose name we had to change because generating code under
    /// its real name wouldn't be safe - it collides with a type autocxx
    /// builds in, such as a C++ function called `Pin`.
    SanitizedItem {
        /// The name the user knows this item by, which is what their
        /// `generate!` directives have to be matched against. Never
        /// appears in generated code.
        lookup: Ident,
        /// The safe name, used for the documentation stub we generate.
        display: Ident,
    },
    Method {
        self_ty: Ident,
        method: Ident,
    },
}

impl ErrorContextType {
    /// Whether Rust would accept the names in here as the names of the items
    /// a documentation stub is made of.
    ///
    /// bindgen names an item `_` when it exists only for its side effect -
    /// the `const _: () = ...` blocks holding its layout assertions are the
    /// case which reaches autocxx. `_` is one of the words Rust reserves, and
    /// a stub declared under a reserved word doesn't parse; the engine used
    /// to panic building one. `_` in particular can't be rescued by a raw
    /// identifier either, and nothing in autocxx writes one, so for such an
    /// item there is no stub to be had and the caller emits nothing at all.
    pub(crate) fn is_declarable(&self) -> bool {
        let declarable = |id: &Ident| validate_str_ok_for_rust(&id.to_string()).is_ok();
        match self {
            Self::Item(id) | Self::SanitizedItem { display: id, .. } => declarable(id),
            Self::Method { self_ty, method } => declarable(self_ty) && declarable(method),
        }
    }
}

impl ErrorContext {
    pub(crate) fn new_for_item(id: Ident) -> Self {
        match Self::sanitize_error_ident(&id) {
            None => Self(Box::new(ErrorContextType::Item(id)), PhantomSanitized),
            Some(display) => Self(
                Box::new(ErrorContextType::SanitizedItem {
                    lookup: id,
                    display,
                }),
                PhantomSanitized,
            ),
        }
    }

    /// An item which lost its own name to something else we kept - a C++
    /// function hidden by a type of the same name, say. The stub goes under
    /// `display`, which the caller has established nothing else has claimed,
    /// since the real name now belongs to whatever won it; the user still
    /// knows the item as `lookup`, which is the name they wrote.
    pub(crate) fn new_for_displaced_item(lookup: Ident, display: Ident) -> Self {
        // Both names are built by appending to an identifier we already know
        // to be legal, which keeps them legal and takes them out of reach of
        // any built-in type name, so `sanitize_error_ident` has nothing to do.
        Self(
            Box::new(ErrorContextType::SanitizedItem { lookup, display }),
            PhantomSanitized,
        )
    }

    pub(crate) fn new_for_method(self_ty: Ident, method: Ident) -> Self {
        // If this IgnoredItem relates to a method on a self_ty which we can't represent,
        // e.g. u8, then forget about trying to attach this error text to something within
        // an impl block.
        match Self::sanitize_error_ident(&self_ty) {
            None => Self(
                Box::new(ErrorContextType::Method {
                    self_ty,
                    method: Self::sanitize_error_ident(&method).unwrap_or(method),
                }),
                PhantomSanitized,
            ),
            // The stub becomes a free item rather than a method, but the
            // thing the user asked us to generate is still the type, so
            // that remains how we look this error up.
            Some(_) => Self(
                Box::new(ErrorContextType::SanitizedItem {
                    display: make_ident(generated_names::member_item(
                        &self_ty.to_string(),
                        &method.to_string(),
                    )),
                    lookup: self_ty,
                }),
                PhantomSanitized,
            ),
        }
    }

    /// Because errors may be generated for invalid types or identifiers,
    /// we may need to scrub the name: one clashing with a built-in type, or
    /// one reserved for what autocxx generates, whose stub would meet it.
    fn sanitize_error_ident(id: &Ident) -> Option<Ident> {
        let qn = QualifiedName::new(&Namespace::new(), id.clone());
        if known_types().conflicts_with_built_in_type(&qn)
            || generated_names::is_reserved_for_holder_companions(qn.get_final_item())
            || generated_names::is_reserved_for_closures(qn.get_final_item())
        {
            Some(make_ident(generated_names::companion(
                qn.get_final_item(),
                "error",
            )))
        } else {
            None
        }
    }

    pub(crate) fn get_type(&self) -> &ErrorContextType {
        &self.0
    }

    pub(crate) fn into_type(self) -> ErrorContextType {
        *self.0
    }
}

impl std::fmt::Display for ErrorContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &*self.0 {
            ErrorContextType::Item(id) | ErrorContextType::SanitizedItem { display: id, .. } => {
                write!(f, "{id}")
            }
            ErrorContextType::Method { self_ty, method } => write!(f, "{self_ty}::{method}"),
        }
    }
}

#[derive(Clone)]
pub struct ConvertErrorWithContext(
    pub(crate) ConvertErrorFromCpp,
    pub(crate) Option<ErrorContext>,
);

impl std::fmt::Debug for ConvertErrorWithContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::fmt::Display for ConvertErrorWithContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::{ConvertErrorFromCpp, ErrorContext, ErrorContextType};
    use crate::types::make_ident;

    /// The stub for a C++ item named where autocxx names a holder's
    /// companions goes under a name of its own, so it cannot meet the
    /// companion either.
    #[test]
    fn a_reserved_items_stub_is_filed_aside() {
        let reserved = "std_map_int_int_AutocxxConcrete_autocxx_iterator";
        let ctx = ErrorContext::new_for_item(make_ident(reserved));
        match ctx.get_type() {
            ErrorContextType::SanitizedItem { display, lookup } => {
                assert_eq!(display.to_string(), format!("{reserved}_autocxx_error"));
                assert_eq!(lookup.to_string(), reserved);
            }
            other => panic!("not filed aside: {other:?}"),
        }
    }
    use crate::types::QualifiedName;
    use indexmap::set::IndexSet as HashSet;

    /// The chain a user reads on MSVC when a function takes a `std::function`,
    /// as observed in CI:
    ///
    /// ```text
    /// DidNotGenerateAnythingUsable("takes_callback", IgnoredDependent {
    ///     deps: {std::function}, culprit: std::function,
    ///     reason: UnsupportedStdFunction })
    /// ```
    ///
    /// No test on a libstdc++ or libc++ host can produce that - there
    /// `std::function` is erased before autocxx sees the name - so this assembles
    /// it by hand and checks the advice survives both wrappers, which is what
    /// `test_std_function_parameter_says_what_went_wrong` asserts.
    #[test]
    fn the_std_function_advice_survives_the_msvc_error_chain() {
        let std_function = QualifiedName::new_from_cpp_name("std::function");
        let mut deps = HashSet::new();
        deps.insert(std_function.clone());
        let err = ConvertErrorFromCpp::DidNotGenerateAnythingUsable(
            "takes_callback".to_string(),
            Box::new(ConvertErrorFromCpp::IgnoredDependent {
                deps,
                culprit: std_function,
                reason: Box::new(ConvertErrorFromCpp::UnsupportedStdFunction),
            }),
        );
        let rendered = err.to_string();
        assert!(
            rendered.contains("std::function is not supported by bindgen or cxx"),
            "the advice did not reach the top of the chain: {rendered}"
        );
    }

    /// A `va_list` refused as a type in its own right is heard about through
    /// the dependent chain, the same way `std::function` is: the function the
    /// user asked for is what fails, and the type's own reason has to reach
    /// the top of it or the message names a type the user never wrote and
    /// says nothing about why.
    #[test]
    fn the_va_list_advice_survives_the_dependent_chain() {
        let va_list = QualifiedName::new_from_cpp_name("va_list");
        let mut deps = HashSet::new();
        deps.insert(va_list.clone());
        let err = ConvertErrorFromCpp::DidNotGenerateAnythingUsable(
            "log_it".to_string(),
            Box::new(ConvertErrorFromCpp::IgnoredDependent {
                deps,
                culprit: va_list,
                reason: Box::new(ConvertErrorFromCpp::UnsupportedVaList),
            }),
        );
        let rendered = err.to_string();
        assert!(
            rendered.contains("va_list is not bound by autocxx on any target"),
            "the advice did not reach the top of the chain: {rendered}"
        );
        assert!(
            rendered.contains("log_it"),
            "the function the user asked for went unnamed: {rendered}"
        );
    }

    /// The other chain MSVC produces, when the `std::function` is reached
    /// through a class-scoped `using` alias rather than named outright. Same
    /// advice, one more wrapper. Assembled by hand for the same reason as
    /// above; what exercises it end to end is
    /// `test_class_scoped_alias_reports_the_targets_own_problem`, which builds
    /// the same shape out of a private nested class so that it runs anywhere.
    #[test]
    fn the_std_function_advice_survives_the_hop_through_an_alias() {
        let err = ConvertErrorFromCpp::TypeContainingUngeneratableTypedef {
            name: QualifiedName::new_from_cpp_name("Requester::RespHandler"),
            culprit: QualifiedName::new_from_cpp_name("std::function"),
            reason: Box::new(ConvertErrorFromCpp::UnsupportedStdFunction),
        };
        let rendered = err.to_string();
        assert!(
            rendered.contains("std::function is not supported by bindgen or cxx"),
            "the advice did not survive the alias: {rendered}"
        );
        assert!(
            rendered.contains("RespHandler"),
            "the alias the user wrote went unnamed: {rendered}"
        );
    }
}
