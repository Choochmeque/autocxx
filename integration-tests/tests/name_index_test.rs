// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Which of two items asking for one Rust name gets it, and what the other is
//! called instead.

use crate::builder_modifiers::make_cpp17_adder;
use crate::code_checkers::{make_checks, make_string_finder};
use autocxx_integration_tests::{
    run_test_ex, run_test_expect_fail_with_error, run_test_expect_fail_with_errors_ex,
};
use indoc::indoc;
use quote::quote;

/// Virtual methods `type` and `type_`: the one C++ spells `type_` keeps that
/// name and the escape is numbered, while a free function `type` beside them
/// keeps the escape, no free function being spelled `type_`.
#[test]
fn test_virtual_keyword_method_beside_its_escape() {
    let hdr = indoc! {"
        #include <cstdint>
        struct V {
            virtual uint32_t type() const { return 1; }
            virtual uint32_t type_() const { return 2; }
            virtual ~V() {}
        };
        inline uint32_t type() { return 3; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let v = ffi::V::new().within_unique_ptr();
            assert_eq!(v.type_(), 2);
            assert_eq!(v.type_1(), 1);
            assert_eq!(ffi::type_(), 3);
        },
        quote! {
            generate!("V")
            generate!("type")
        },
        None,
        None,
        None,
    );
}

/// Overloads of a member ending in an underscore, one virtual: the virtual
/// one is numbered and the other keeps the name, as before keyword escapes
/// were weighed against virtual methods.
#[test]
fn test_virtual_overload_of_a_name_ending_in_an_underscore() {
    let hdr = indoc! {"
        #include <cstdint>
        struct A {
            uint32_t bar_(uint32_t) const { return 1; }
            virtual uint32_t bar_(uint64_t) const { return 2; }
            virtual ~A() {}
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let a = ffi::A::new().within_unique_ptr();
            assert_eq!(a.bar_(0u32), 1);
            assert_eq!(a.bar_1(0u64), 2);
        },
        quote! {
            generate!("A")
        },
        None,
        None,
        None,
    );
}

/// A form leaving out a default argument may take the key a method was filed
/// under before it was given its own name.
#[test]
fn test_omitted_form_takes_a_key_a_method_gave_up() {
    let hdr = indoc! {"
        #include <cstdint>
        struct A {
            uint32_t f_omit1() const { return 1; }
        };
        inline uint32_t A_f(uint32_t x = 2) { return x; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let a = ffi::A::new().within_unique_ptr();
            assert_eq!(a.f_omit1(), 1);
            assert_eq!(ffi::A_f_omit1(), 2);
        },
        quote! {
            generate!("A")
            generate!("A_f")
        },
        None,
        None,
        None,
    );
}

/// A free function C++ spells `type_` keeps that name beside `type`, whose
/// escape asks for it, though `type` is declared first: the escape is
/// numbered.
#[test]
fn test_spelled_function_beats_an_earlier_keyword_escape() {
    let hdr = indoc! {"
        #include <cstdint>
        inline uint32_t type(uint32_t x) { return x + 10; }
        inline uint32_t type_() { return 1; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::type_(), 1);
            assert_eq!(ffi::type_1(2), 12);
        },
        quote! {
            generate!("type")
            generate!("type_")
        },
        None,
        None,
        None,
    );
}

/// Members of an instantiation, `type` and `type_`, in either order: the one
/// C++ spells `type_` keeps the name, as on an ordinary class.
#[test]
fn test_instantiation_member_named_as_a_keyword_beside_its_escape() {
    let hdr = indoc! {"
        #include <cstdint>
        template <typename T> struct KwFirst {
            T v{};
            uint32_t type() const { return 1; }
            uint32_t type_() const { return 2; }
        };
        template <typename T> struct EscFirst {
            T v{};
            uint32_t type_() const { return 2; }
            uint32_t type() const { return 1; }
        };
        inline KwFirst<int32_t> make_kw() { return {}; }
        inline EscFirst<int32_t> make_esc() { return {}; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let kw = ffi::make_kw();
            assert_eq!(kw.type_(), 2);
            assert_eq!(kw.type_1(), 1);
            let esc = ffi::make_esc();
            assert_eq!(esc.type_(), 2);
            assert_eq!(esc.type_1(), 1);
        },
        quote! {
            concrete!("KwFirst<int32_t>", KwInt)
            instantiable!("KwInt")
            concrete!("EscFirst<int32_t>", EscInt)
            instantiable!("EscInt")
            generate!("make_kw")
            generate!("make_esc")
        },
        None,
        None,
        None,
    );
}

/// Namespace variables `type` and `type_`: the one C++ spells `type_` keeps
/// that name, and the escape of `type` is numbered.
#[test]
fn test_variable_named_as_a_keyword_beside_its_escape() {
    let cxx = indoc! {"
        int32_t type = 1;
        int32_t type_ = 2;
    "};
    let hdr = indoc! {"
        #include <cstdint>
        extern int32_t type;
        extern int32_t type_;
    "};
    run_test_ex(
        cxx,
        hdr,
        quote! {
            unsafe {
                assert_eq!(ffi::type_, 2);
                assert_eq!(ffi::type_1, 1);
            }
        },
        quote! {
            generate!("type")
            generate!("type_")
        },
        None,
        None,
        None,
    );
}

/// A constant `type_` beside a variable `type`: the constant keeps its name
/// and the variable's escape is numbered.
#[test]
fn test_variable_named_as_a_keyword_beside_a_constant_of_its_escape() {
    let cxx = indoc! {"
        int32_t type = 1;
    "};
    let hdr = indoc! {"
        #include <cstdint>
        extern int32_t type;
        constexpr int32_t type_ = 5;
    "};
    run_test_ex(
        cxx,
        hdr,
        quote! {
            assert_eq!(ffi::type_, 5);
            assert_eq!(unsafe { ffi::type_1 }, 1);
        },
        quote! {
            generate!("type")
            generate!("type_")
        },
        None,
        None,
        None,
    );
}

/// A function `type` requested alone keeps its escape: a variable C++ spells
/// `type_`, which nothing requested, does not take it.
#[test]
fn test_unrequested_variable_of_a_functions_escape_stays_out() {
    let cxx = indoc! {"
        int32_t type_ = 2;
    "};
    let hdr = indoc! {"
        #include <cstdint>
        extern int32_t type_;
        inline uint32_t type() { return 9; }
    "};
    run_test_ex(
        cxx,
        hdr,
        quote! {
            assert_eq!(ffi::type_(), 9);
        },
        quote! {
            generate!("type")
        },
        None,
        None,
        None,
    );
}

/// Likewise a constant C++ spells `type_`.
#[test]
fn test_unrequested_constant_of_a_functions_escape_stays_out() {
    let hdr = indoc! {"
        #include <cstdint>
        constexpr int32_t type_ = 5;
        inline uint32_t type() { return 9; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::type_(), 9);
        },
        quote! {
            generate!("type")
        },
        None,
        None,
        None,
    );
}

/// A variable `type` beside a `thread_local` one C++ spells `type_`: what C++
/// says of each is its own, so `type` is bound.
#[test]
fn test_keyword_variable_beside_a_thread_local_escape() {
    let cxx = indoc! {"
        int32_t type = 1;
        thread_local int32_t type_ = 2;
    "};
    let hdr = indoc! {"
        #include <cstdint>
        extern int32_t type;
        extern thread_local int32_t type_;
    "};
    run_test_ex(
        cxx,
        hdr,
        quote! {
            assert_eq!(unsafe { ffi::type_ }, 1);
        },
        quote! {
            generate!("type")
        },
        None,
        None,
        None,
    );
}

/// A `thread_local` variable `type` beside one C++ spells `type_`: the
/// `type_` C++ spells is bound, and the `thread_local` one, whose accessor
/// would have to name it in C++, is refused.
#[test]
fn test_thread_local_keyword_variable_beside_its_escape() {
    let cxx = indoc! {"
        thread_local int32_t type = 1;
        int32_t type_ = 2;
    "};
    let hdr = indoc! {"
        #include <cstdint>
        extern thread_local int32_t type;
        extern int32_t type_;
    "};
    run_test_ex(
        cxx,
        hdr,
        quote! {
            assert_eq!(unsafe { ffi::type_ }, 2);
        },
        quote! {
            generate!("type_")
        },
        None,
        None,
        None,
    );
    run_test_expect_fail_with_error(
        cxx,
        hdr,
        quote! {},
        &["type"],
        &[],
        "autocxx does not know what C++ calls the variable",
    );
}

/// Constants `type` and `type_`: the one C++ spells `type_` keeps that name,
/// and the escape of `type` is numbered, as for variables.
#[test]
fn test_constant_named_as_a_keyword_beside_its_escape() {
    let hdr = indoc! {"
        #include <cstdint>
        constexpr int32_t type = 1;
        constexpr int32_t type_ = 2;
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::type_, 2);
            assert_eq!(ffi::type_1, 1);
        },
        quote! {
            generate!("type")
            generate!("type_")
        },
        None,
        None,
        None,
    );
}

/// A directive reaches a constant named after a Rust keyword by the name C++
/// gives it.
#[test]
fn test_directive_reaches_a_keyword_constant_by_its_cpp_name() {
    let hdr = indoc! {"
        #include <cstdint>
        constexpr int32_t match = 3;
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::match_, 3);
        },
        quote! {
            generate!("match")
        },
        None,
        None,
        None,
    );
}

/// A directive reaches an item named after a Rust keyword by the name C++
/// gives it as well as by its escape: a variable and a function.
#[test]
fn test_directives_reach_keyword_items_by_their_cpp_names() {
    let cxx = indoc! {"
        int32_t match = 3;
        int32_t loop = 4;
    "};
    let hdr = indoc! {"
        #include <cstdint>
        extern int32_t match;
        extern int32_t loop;
        inline uint32_t move(uint32_t x) { return x + 1; }
    "};
    run_test_ex(
        cxx,
        hdr,
        quote! {
            unsafe {
                assert_eq!(ffi::match_, 3);
                assert_eq!(ffi::loop_, 4);
            }
            assert_eq!(ffi::move_(1), 2);
        },
        quote! {
            generate!("match")
            generate!("loop_")
            generate!("move")
        },
        None,
        None,
        None,
    );
}

/// `_` is a C++ identifier, which bindgen escapes as `__` like a keyword. A
/// directive reaches a constant, a variable and a function of that name by
/// it in a namespace. At global scope C++ reserves the name ([lex.name]/3).
#[test]
fn test_directives_reach_items_named_underscore() {
    let cxx = indoc! {"
        namespace us_v { int32_t _ = 5; }
    "};
    let hdr = indoc! {"
        #include <cstdint>
        namespace us_n {
            constexpr int32_t type = 2;
            constexpr int32_t _ = 3;
        }
        namespace us_v { extern int32_t _; }
        namespace us_f { inline uint32_t _(uint32_t x) { return x + 6; } }
    "};
    run_test_ex(
        cxx,
        hdr,
        quote! {
            assert_eq!(ffi::us_n::type_, 2);
            assert_eq!(ffi::us_n::__, 3);
            unsafe { assert_eq!(ffi::us_v::__, 5); }
            assert_eq!(ffi::us_f::__(1), 7);
        },
        quote! {
            generate!("us_n::type")
            generate!("us_n::_")
            generate!("us_v::_")
            generate!("us_f::_")
        },
        None,
        None,
        None,
    );
}

/// A class named after a Rust keyword cannot be bound, and a directive naming
/// it as C++ does reaches it and says so, rather than finding nothing.
#[test]
fn test_directive_reaches_a_keyword_class_by_its_cpp_name() {
    let hdr = indoc! {"
        #include <cstdint>
        struct box { uint32_t v; };
        inline uint32_t unbox(box b) { return b.v; }
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &["unbox"],
        &["box"],
        "The item name 'box' is a reserved word in Rust.",
    );
}

/// A nested class `A::B`, which Rust calls `A_B`, beside a variable `A_B`:
/// types and values are apart in Rust, so both keep the name.
#[test]
fn test_nested_class_beside_a_variable_of_its_flattened_name() {
    let cxx = indoc! {"
        int32_t A_B = 7;
    "};
    let hdr = indoc! {"
        #include <cstdint>
        struct A {
            struct B { uint32_t nested; };
        };
        extern int32_t A_B;
        inline uint32_t read_nested(const A::B& b) { return b.nested; }
    "};
    run_test_ex(
        cxx,
        hdr,
        quote! {
            assert_eq!(ffi::read_nested(&ffi::A_B { nested: 2 }), 2);
            assert_eq!(unsafe { ffi::A_B }, 7);
        },
        quote! {
            generate_pod!("A::B")
            generate!("A_B")
            generate!("read_nested")
        },
        None,
        None,
        None,
    );
}

/// A class derived from two bases of one name in different namespaces casts
/// to each.
#[test]
fn test_casts_to_two_bases_of_one_name() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace n1 { struct Base { uint32_t a = 1; }; }
        namespace n2 { struct Base { uint32_t b = 2; }; }
        struct D : n1::Base, n2::Base {
            uint32_t d = 3;
        };
        inline uint32_t read_a(const n1::Base& base) { return base.a; }
        inline uint32_t read_b(const n2::Base& base) { return base.b; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let d = ffi::D::new().within_unique_ptr();
            let d: &ffi::D = d.as_ref().expect("a D");
            let first: &ffi::n1::Base = d.as_ref();
            let second: &ffi::n2::Base = d.as_ref();
            assert_eq!(ffi::read_a(first), 1);
            assert_eq!(ffi::read_b(second), 2);
        },
        quote! {
            generate!("D")
            generate!("n1::Base")
            generate!("n2::Base")
            generate!("read_a")
            generate!("read_b")
        },
        None,
        None,
        None,
    );
}

/// A class of the user's called `Vec` beside the string views autocxx
/// generates, which name the standard `Vec`.
#[test]
fn test_user_type_named_vec() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <string_view>
        struct Vec { uint32_t len; };
        inline uint32_t length(std::string_view s) { return static_cast<uint32_t>(s.size()); }
        inline uint32_t len_of(const Vec& v) { return v.len; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::length("four"), 4);
            assert_eq!(ffi::len_of(&ffi::Vec { len: 3 }), 3);
        },
        quote! {
            generate_pod!("Vec")
            generate!("length")
            generate!("len_of")
        },
        make_cpp17_adder(),
        None,
        None,
    );
}

/// A class of the user's called `Result` beside a function which throws,
/// whose binding returns the standard `Result`.
#[test]
fn test_user_type_named_result_beside_a_fallible_function() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <stdexcept>
        struct Result { uint32_t value; };
        inline uint32_t checked(uint32_t x) {
            if (x == 0) { throw std::runtime_error(\"zero\"); }
            return x;
        }
        inline uint32_t value_of(const Result& r) { return r.value; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::checked(2).ok(), Some(2));
            assert!(ffi::checked(0).is_err());
            assert_eq!(ffi::value_of(&ffi::Result { value: 5 }), 5);
        },
        quote! {
            generate_pod!("Result")
            generate!("checked")
            generate!("value_of")
            throws!("checked")
        },
        None,
        None,
        None,
    );
}

/// A nested class `A::B`, which Rust calls `A_B`, beside a class C++ spells
/// `A_B`: the spelled one keeps the name and the nested one is numbered.
#[test]
fn test_nested_class_beside_a_class_of_its_flattened_name() {
    let hdr = indoc! {"
        #include <cstdint>
        struct A {
            struct B { uint32_t nested; };
        };
        struct A_B { uint32_t spelled; };
        inline uint32_t read_nested(const A::B& b) { return b.nested; }
        inline uint32_t read_spelled(const A_B& b) { return b.spelled; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::read_spelled(&ffi::A_B { spelled: 1 }), 1);
            assert_eq!(ffi::read_nested(&ffi::A_B1 { nested: 2 }), 2);
        },
        quote! {
            generate_pod!("A_B")
            generate_pod!("A::B")
            generate!("read_nested")
            generate!("read_spelled")
        },
        None,
        None,
        None,
    );
}

/// A nested typedef `A::B`, which Rust calls `A_B`, beside a class C++
/// spells `A_B`: the class keeps the name and the typedef is numbered.
#[test]
fn test_nested_typedef_beside_a_class_of_its_flattened_name() {
    let hdr = indoc! {"
        #include <cstdint>
        struct A {
            using B = uint16_t;
        };
        struct A_B { uint32_t spelled; };
        inline A::B narrow(uint32_t x) { return static_cast<A::B>(x); }
        inline uint32_t read_spelled(const A_B& b) { return b.spelled; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let narrowed: ffi::A_B1 = ffi::narrow(3);
            assert_eq!(narrowed, 3u16);
            assert_eq!(ffi::read_spelled(&ffi::A_B { spelled: 1 }), 1);
        },
        quote! {
            generate_pod!("A_B")
            generate!("narrow")
            generate!("read_spelled")
        },
        None,
        None,
        None,
    );
}

/// Nested types numbered in two groups take different names: `A::B` passes
/// the classes spelled `A_B1` to `A_B10`, and `A::B1` passes what it took.
#[test]
fn test_nested_types_numbered_in_two_groups_stay_apart() {
    let hdr = indoc! {"
        #include <cstdint>
        struct A {
            struct B { uint32_t b; };
            struct B1 { uint32_t b1; };
        };
        #define SPELLED(n) struct A_B##n { uint32_t s; };
        struct A_B { uint32_t s; };
        SPELLED(1) SPELLED(2) SPELLED(3) SPELLED(4) SPELLED(5)
        SPELLED(6) SPELLED(7) SPELLED(8) SPELLED(9) SPELLED(10)
        inline uint32_t read_b(const A::B& v) { return v.b; }
        inline uint32_t read_b1(const A::B1& v) { return v.b1; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::read_b(&ffi::A_B11 { b: 1 }), 1);
            assert_eq!(ffi::read_b1(&ffi::A_B12 { b1: 2 }), 2);
        },
        quote! {
            generate_pod!("A::B")
            generate_pod!("A::B1")
            generate_pod!("A_B")
            generate_pod!("A_B1")
            generate_pod!("A_B2")
            generate_pod!("A_B3")
            generate_pod!("A_B4")
            generate_pod!("A_B5")
            generate_pod!("A_B6")
            generate_pod!("A_B7")
            generate_pod!("A_B8")
            generate_pod!("A_B9")
            generate_pod!("A_B10")
            generate!("read_b")
            generate!("read_b1")
        },
        None,
        None,
        None,
    );
}

/// A nested type is numbered past a namespace of the numbered name.
#[test]
fn test_nested_type_numbered_past_a_namespace() {
    let hdr = indoc! {"
        #include <cstdint>
        struct A {
            struct B { uint32_t b; };
        };
        struct A_B { uint32_t s; };
        namespace A_B1 { struct C { uint32_t c; }; }
        inline uint32_t read_b(const A::B& v) { return v.b; }
        inline uint32_t read_c(const A_B1::C& v) { return v.c; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::read_b(&ffi::A_B2 { b: 1 }), 1);
            assert_eq!(ffi::read_c(&ffi::A_B1::C { c: 2 }), 2);
        },
        quote! {
            generate_pod!("A::B")
            generate_pod!("A_B")
            generate_pod!("A_B1::C")
            generate!("read_b")
            generate!("read_c")
        },
        None,
        None,
        None,
    );
}

/// The `#[subclass]` attribute and the code using a subclass spell its peer,
/// holder and traits by fixed names, so a C++ item holding one of them is
/// refused with the directive rather than numbered.
#[test]
fn test_subclass_beside_a_class_of_its_peer_name_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        class Observer {
        public:
            Observer() {}
            virtual void foo() = 0;
            virtual ~Observer() {}
        };
        struct MyObserverCpp { uint32_t x; };
        inline uint32_t read(const MyObserverCpp& c) { return c.x; }
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! {
            generate_pod!("MyObserverCpp")
            generate!("read")
            subclass!("Observer",MyObserver)
        },
        Some(subclass_of_observer()),
        &["autocxx names its C++ peer class MyObserverCpp, which C++ gives an item of its own"],
    );
}

/// As above, for the superclass's methods trait.
#[test]
fn test_subclass_beside_a_class_of_its_methods_trait_name_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        class Observer {
        public:
            Observer() {}
            virtual void foo() = 0;
            virtual ~Observer() {}
        };
        struct Observer_methods { uint32_t x; };
        inline uint32_t read(const Observer_methods& c) { return c.x; }
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! {
            generate_pod!("Observer_methods")
            generate!("read")
            subclass!("Observer",MyObserver)
        },
        Some(subclass_of_observer()),
        &["autocxx names its methods trait Observer_methods, which C++ gives an item of its own"],
    );
}

/// A C++ class of the name a subclass's holder needs is refused with the
/// directive, though nothing else reaches it: C++ meets both declarations.
#[test]
fn test_subclass_beside_an_unreached_class_of_its_holder_name_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        class Observer {
        public:
            Observer() {}
            virtual void foo() = 0;
            virtual ~Observer() {}
        };
        struct MyObserverHolder { uint32_t x; };
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! {
            subclass!("Observer",MyObserver)
        },
        Some(subclass_of_observer()),
        &["autocxx names its holder MyObserverHolder, which C++ gives an item of its own"],
    );
}

/// As above, for the function a subclass's peer gives up ownership through.
#[test]
fn test_subclass_beside_a_function_of_its_ownership_helper_name_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        class Observer {
        public:
            Observer() {}
            virtual void foo() = 0;
            virtual ~Observer() {}
        };
        inline void MyObserver_remove_ownership() {}
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! {
            subclass!("Observer",MyObserver)
        },
        Some(subclass_of_observer()),
        &["autocxx names its ownership helper MyObserver_remove_ownership, which C++ gives an item of its own"],
    );
}

/// A C++ class of a companion's name in another namespace leaves the
/// subclass alone.
#[test]
fn test_subclass_beside_a_namespaced_class_of_its_holder_name() {
    let hdr = indoc! {"
        #include <cstdint>
        class Observer {
        public:
            Observer() {}
            virtual void foo() = 0;
            virtual ~Observer() {}
        };
        namespace other { struct MyObserverHolder { uint32_t x; }; }
        inline uint32_t read(const other::MyObserverHolder& h) { return h.x; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            MyObserver::new_rust_owned(MyObserver { a: 3, cpp_peer: Default::default() });
            assert_eq!(ffi::read(&ffi::other::MyObserverHolder { x: 2 }), 2);
        },
        quote! {
            generate!("read")
            generate_pod!("other::MyObserverHolder")
            subclass!("Observer",MyObserver)
        },
        None,
        None,
        Some(subclass_of_observer()),
    );
}

fn subclass_of_observer() -> proc_macro2::TokenStream {
    quote! {
        use autocxx::subclass::CppSubclass;
        use ffi::Observer_methods;
        #[autocxx::subclass::subclass]
        pub struct MyObserver {
            a: u32
        }
        impl Observer_methods for MyObserver {
            fn foo(&mut self) {}
        }
    }
}

/// A closure holder's name carries the configuration hash, which no C++ name
/// may: a C++ class spelled as one is refused beside a closure.
#[test]
fn test_class_spelled_as_a_closure_holder_is_refused_beside_a_closure() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <functional>
        struct AutocxxClosure0_0x1 { uint32_t x; };
        inline uint32_t call(std::function<uint32_t(uint32_t)> f) { return f(2); }
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! {
            generate!("call")
            generate_pod!("AutocxxClosure0_0x1")
        },
        None,
        &["The name 'AutocxxClosure0_0x1' is reserved: autocxx names the glue it generates for a closure"],
    );
}

/// The closure binds beside a C++ class spelled as a holder which nothing
/// reaches.
#[test]
fn test_closure_beside_an_unreached_class_spelled_as_its_holder() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <functional>
        struct AutocxxClosure0_0x1 { uint32_t x; };
        inline uint32_t call(std::function<uint32_t(uint32_t)> f) { return f(2); }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::call(|x| x + 1), 3);
        },
        quote! {
            generate!("call")
        },
        None,
        None,
        None,
    );
}
/// A class C++ spells as autocxx would name an instantiation keeps the name,
/// and the instantiation is named otherwise.
#[test]
fn test_class_spelled_as_an_instantiation_is_named() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <memory>
        template<typename T> struct Crate { T t; };
        struct Crate_uint32_t_AutocxxConcrete { uint32_t x; };
        inline std::unique_ptr<Crate<uint32_t>> make() {
            return std::make_unique<Crate<uint32_t>>(Crate<uint32_t>{3});
        }
        inline uint32_t read(const Crate<uint32_t>& b) { return b.t; }
        inline uint32_t spelled(const Crate_uint32_t_AutocxxConcrete& s) { return s.x; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let made = ffi::make();
            assert_eq!(ffi::read(made.as_ref().expect("a crate")), 3);
            assert_eq!(ffi::spelled(&ffi::Crate_uint32_t_AutocxxConcrete { x: 4 }), 4);
        },
        quote! {
            generate!("make")
            generate!("read")
            generate_pod!("Crate_uint32_t_AutocxxConcrete")
            generate!("spelled")
        },
        None,
        None,
        None,
    );
}

/// A typedef C++ names as autocxx would name its own target instantiation
/// keeps its name, and the instantiation is named otherwise.
#[test]
fn test_typedef_named_as_its_instantiation_is_named() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <memory>
        template<typename T> struct Crate { T t; };
        using Crate_uint32_t_AutocxxConcrete = Crate<uint32_t>;
        inline std::unique_ptr<Crate_uint32_t_AutocxxConcrete> make() {
            return std::make_unique<Crate_uint32_t_AutocxxConcrete>(Crate<uint32_t>{3});
        }
        inline uint32_t read(const Crate_uint32_t_AutocxxConcrete& c) { return c.t; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let made = ffi::make();
            let made: &ffi::Crate_uint32_t_AutocxxConcrete = made.as_ref().expect("a crate");
            assert_eq!(ffi::read(made), 3);
        },
        quote! {
            generate!("make")
            generate!("read")
            generate!("Crate_uint32_t_AutocxxConcrete")
        },
        None,
        None,
        None,
    );
}

/// A typedef of another type, named as autocxx would name an instantiation,
/// keeps its name, and the instantiation is named otherwise.
#[test]
fn test_typedef_spelled_as_an_instantiation_is_named() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <memory>
        template<typename T> struct Crate { T t; };
        using Crate_uint32_t_AutocxxConcrete = uint16_t;
        inline std::unique_ptr<Crate<uint32_t>> make() {
            return std::make_unique<Crate<uint32_t>>(Crate<uint32_t>{3});
        }
        inline uint32_t read(const Crate<uint32_t>& c) { return c.t; }
        inline Crate_uint32_t_AutocxxConcrete narrow(uint32_t x) {
            return static_cast<Crate_uint32_t_AutocxxConcrete>(x);
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let made = ffi::make();
            assert_eq!(ffi::read(made.as_ref().expect("a crate")), 3);
            let narrowed: ffi::Crate_uint32_t_AutocxxConcrete = ffi::narrow(4);
            assert_eq!(narrowed, 4u16);
        },
        quote! {
            generate!("make")
            generate!("read")
            generate!("narrow")
            generate!("Crate_uint32_t_AutocxxConcrete")
        },
        None,
        None,
        None,
    );
}

/// A variable numbered away from the name it asked for says its C++ name and
/// why.
#[test]
fn test_numbered_variable_says_why() {
    let cxx = indoc! {"
        int32_t type = 1;
        int32_t type_ = 2;
    "};
    let hdr = indoc! {"
        #include <cstdint>
        extern int32_t type;
        extern int32_t type_;
    "};
    run_test_ex(
        cxx,
        hdr,
        quote! {
            assert_eq!(unsafe { ffi::type_1 }, 1);
        },
        quote! {
            generate!("type")
            generate!("type_")
        },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            " C++: `type`, numbered because C++ spells another item `type_`.".to_string(),
        ])])),
        None,
    );
}

/// A function numbered away from its escape by a variable C++ spells that way
/// says so.
#[test]
fn test_function_outranked_by_a_variable_says_why() {
    let cxx = indoc! {"
        int32_t type_ = 2;
    "};
    let hdr = indoc! {"
        #include <cstdint>
        extern int32_t type_;
        inline uint32_t type() { return 9; }
    "};
    run_test_ex(
        cxx,
        hdr,
        quote! {
            assert_eq!(unsafe { ffi::type_ }, 2);
            assert_eq!(ffi::type_1(), 9);
        },
        quote! {
            generate!("type")
            generate!("type_")
        },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            " C++: `type`, numbered because C++ spells another item `type_`.".to_string(),
        ])])),
        None,
    );
}

/// An accessor numbered away from a numbered overload says why.
#[test]
fn test_numbered_accessor_says_why() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <memory>
        #include <string>
        struct S {
            std::string keep;
            uint32_t foo1 = 5;
            uint32_t foo() const { return 1; }
            uint32_t foo(uint32_t a) const { return a; }
        };
        inline std::unique_ptr<S> make() { return std::make_unique<S>(); }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let s = ffi::make();
            assert_eq!(s.foo11(), 5);
            assert_eq!(s.foo1(7), 7);
        },
        quote! {
            generate!("S")
            generate!("make")
        },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            " C++: `foo1`, numbered because another item holds `foo1`.".to_string(),
        ])])),
        None,
    );
}

/// A stub numbered away from a name a C++ item holds says why.
#[test]
fn test_numbered_stub_says_why() {
    let hdr = indoc! {"
        struct foo_autocxx_hidden { int z; };
        struct foo { int y; };
        inline void foo() {}
        inline int take_foo(const struct foo& f) { return f.y; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::take_foo(&ffi::foo { y: 7 }), autocxx::c_int(7));
        },
        quote! {
            generate!("take_foo")
            generate_pod!("foo")
            generate_pod!("foo_autocxx_hidden")
        },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "This note is numbered because another item holds `foo_autocxx_hidden`.".to_string(),
        ])])),
        None,
    );
}

/// A concrete type named otherwise because a class C++ spells holds its name
/// says why.
#[test]
fn test_renamed_concrete_type_says_why() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <memory>
        template<typename T> struct Crate { T t; };
        struct Crate_uint32_t_AutocxxConcrete { uint32_t x; };
        inline std::unique_ptr<Crate<uint32_t>> make() {
            return std::make_unique<Crate<uint32_t>>(Crate<uint32_t>{3});
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert!(!ffi::make().is_null());
        },
        quote! {
            generate!("make")
            generate_pod!("Crate_uint32_t_AutocxxConcrete")
        },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            " C++: `Crate<uint32_t>`, named otherwise because another item holds `Crate_uint32_t_AutocxxConcrete`.".to_string(),
        ])])),
        None,
    );
}

/// Nested types bindgen numbered beside a class spelled as their flattened
/// name say why.
#[test]
fn test_numbered_nested_types_say_why() {
    let hdr = indoc! {"
        #include <cstdint>
        struct A {
            struct B { uint32_t nested; };
            using C = uint16_t;
        };
        struct A_B { uint32_t spelled; };
        struct A_C { uint32_t spelled; };
        inline uint32_t read_nested(const A::B& b) { return b.nested; }
        inline A::C narrow(uint32_t x) { return static_cast<A::C>(x); }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::read_nested(&ffi::A_B1 { nested: 2 }), 2);
            assert_eq!(ffi::narrow(3), 3u16);
        },
        quote! {
            generate_pod!("A_B")
            generate_pod!("A_C")
            generate_pod!("A::B")
            generate!("read_nested")
            generate!("narrow")
        },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            " C++: `A::B`, numbered because another type is `A_B`.".to_string(),
            " C++: `A::C`, numbered because another type is `A_C`.".to_string(),
        ])])),
        None,
    );
}

/// The string utilities' `make_string` is spelled in every set of bindings:
/// a C++ function of that name beside it takes the next numbered name.
#[test]
fn test_function_named_like_the_make_string_utility_is_numbered() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <string>
        inline uint32_t make_string(uint32_t x) { return x + 1; }
        inline uint32_t text_len(const std::string& s) { return static_cast<uint32_t>(s.size()); }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::make_string1(1), 2);
            assert_eq!(ffi::text_len(&ffi::make_string("abc")), 3);
        },
        quote! { generate!("make_string") generate!("text_len") },
        None,
        None,
        None,
    );
}

/// Every module of the bindings names the string utilities' traits, so a C++
/// type of one of their names is refused.
#[test]
fn test_type_named_like_a_string_utility_trait_is_refused() {
    for name in ["ToCppString", "AsCppStringView"] {
        let hdr = format!("#include <cstdint>\nstruct {name} {{ uint32_t v; }};\n");
        run_test_expect_fail_with_errors_ex(
            "",
            &hdr,
            quote! {},
            quote! { generate_pod!(#name) },
            None,
            &[&format!("The name '{name}' is reserved: autocxx gives it to a trait of its string utilities")],
        );
    }
}

/// Without the string utilities those names are free.
#[test]
fn test_type_named_like_a_string_utility_trait_binds_without_them() {
    let hdr = indoc! {"
        #include <cstdint>
        struct ToCppString { uint32_t v; };
        struct AsCppStringView { uint32_t v; };
        inline uint32_t sum(ToCppString a, AsCppStringView b) { return a.v + b.v; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::sum(ffi::ToCppString { v: 1 }, ffi::AsCppStringView { v: 2 }), 3);
        },
        quote! {
            exclude_utilities!()
            generate_pod!("ToCppString")
            generate_pod!("AsCppStringView")
            generate!("sum")
        },
        None,
        None,
        None,
    );
}

/// The bindings are built from Rust modules named `bindgen`, `cxxbridge`,
/// `output` and `root`, so a C++ namespace which would be a module of one of
/// those names is refused.
#[test]
fn test_namespace_named_like_a_module_of_the_bindings_is_refused() {
    for ns in ["root", "output", "bindgen", "cxxbridge"] {
        let hdr = format!(
            "#include <cstdint>\nnamespace {ns} {{\nstruct Item {{ uint32_t v; }};\n}} // namespace {ns}\n"
        );
        let item = format!("{ns}::Item");
        run_test_expect_fail_with_errors_ex(
            "",
            &hdr,
            quote! {},
            quote! { generate_pod!(#item) },
            None,
            &[&format!(
                "The C++ namespace '{ns}' is a Rust module of that name"
            )],
        );
    }
}

/// Below the top level a namespace `root` meets none of them, and binds.
#[test]
fn test_nested_namespace_named_root_binds() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace a {
        namespace root {
        struct Item { uint32_t v; };
        inline uint32_t read(const Item& i) { return i.v; }
        } // namespace root
        } // namespace a
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::a::root::read(&ffi::a::root::Item { v: 4 }), 4);
        },
        quote! { generate_pod!("a::root::Item") generate!("a::root::read") },
        None,
        None,
        None,
    );
}

/// A superclass with one pure virtual method, for a subclass `MyObserver`.
const OBSERVER: &str = indoc! {"
    #include <cstdint>
    class Observer {
    public:
        Observer() {}
        virtual void foo() = 0;
        virtual ~Observer() {}
    };
"};

/// Global functions named `new_appropriately` and `delete_appropriately`,
/// the names the C++ helpers which allocate and free a class's storage once
/// had, bind.
#[test]
fn test_functions_named_like_the_allocation_helpers_bind() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <cstddef>
        inline uint32_t new_appropriately(uint32_t x) { return x + 1; }
        inline uint32_t delete_appropriately(uint32_t x) { return x + 2; }
        struct Big { Big() : v(3) {} ~Big() {} uint32_t get() const { return v; } uint32_t v; };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::new_appropriately(1), 2);
            assert_eq!(ffi::delete_appropriately(1), 3);
            let b = ffi::Big::new().within_box();
            assert_eq!(b.get(), 3);
        },
        quote! { generate!("new_appropriately") generate!("delete_appropriately") generate!("Big") },
        None,
        None,
        None,
    );
}

/// A class spelled as the methods trait of a `sync` subclass binds beside a
/// subclass which is not one.
#[test]
fn test_class_named_like_the_sync_methods_trait_binds_beside_a_subclass() {
    let hdr = format!("{OBSERVER}struct Observer_sync_methods {{ uint32_t x; }};\ninline uint32_t read(const Observer_sync_methods& c) {{ return c.x; }}\n");
    run_test_ex(
        "",
        &hdr,
        quote! {
            assert_eq!(ffi::read(&ffi::Observer_sync_methods { x: 5 }), 5);
        },
        quote! { generate_pod!("Observer_sync_methods") generate!("read") subclass!("Observer",MyObserver) },
        None,
        None,
        Some(quote! {
            use autocxx::subclass::CppSubclass;
            use ffi::Observer_methods;
            #[autocxx::subclass::subclass]
            pub struct MyObserver { a: u32 }
            impl Observer_methods for MyObserver { fn foo(&mut self) {} }
        }),
    );
}

/// A function spelled as the key autocxx files an upcast under keeps its name,
/// and the cast is filed under the next numbered key.
#[test]
fn test_function_spelled_as_a_cast_key_binds_beside_the_cast() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Base { Base() : b(5) {} int32_t base_value() const { return b; } int32_t b; };
        struct Derived : public Base { Derived() {} };
        inline int32_t cast_Derived_to_Base() { return 9; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let d = ffi::Derived::new().within_unique_ptr();
            let derived: &ffi::Derived = &d;
            let b: &ffi::Base = derived.as_ref();
            assert_eq!(b.base_value(), 5);
            assert_eq!(ffi::cast_Derived_to_Base(), 9);
        },
        quote! { generate!("Base") generate!("Derived") generate!("cast_Derived_to_Base") },
        None,
        None,
        None,
    );
}

/// A virtual method spelled as the peer's upcast to its class: the peer
/// overrides the method under its own name, and the upcasts are numbered.
#[test]
fn test_virtual_method_named_like_the_peer_upcast_binds() {
    let hdr = indoc! {"
        #include <cstdint>
        class Observer {
        public:
            Observer() {}
            virtual void foo() = 0;
            virtual uint32_t As_Observer() const { return 8; }
            virtual uint32_t As_Observer_mut() const { return 9; }
            virtual ~Observer() {}
        };
        inline uint32_t call_as(const Observer& o) { return o.As_Observer() + o.As_Observer_mut(); }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let o = MyObserver::default_rust_owned();
            assert_eq!(o.borrow().As_Observer(), 8);
            let borrowed = o.borrow();
            let sup: &ffi::Observer = borrowed.as_ref();
            assert_eq!(ffi::call_as(sup), 17);
        },
        quote! { generate!("Observer") generate!("call_as") subclass!("Observer",MyObserver) },
        None,
        None,
        Some(quote! {
            use autocxx::subclass::prelude::*;
            use ffi::Observer_methods;
            #[autocxx::subclass::subclass]
            #[derive(Default)]
            pub struct MyObserver { a: u32 }
            impl Observer_methods for MyObserver { fn foo(&mut self) {} }
        }),
    );
}

/// A function spelled as the key a superclass method's trait item is filed
/// under keeps its name beside a subclass, and the trait item is filed under
/// the next numbered key.
#[test]
fn test_function_named_like_a_trait_item_key_binds_beside_a_subclass() {
    let hdr = format!("{OBSERVER}inline uint32_t Observer_foo_trait_item() {{ return 6; }}\n");
    run_test_ex(
        "",
        &hdr,
        quote! {
            assert_eq!(ffi::Observer_foo_trait_item(), 6);
            let _o = MyObserver::new_rust_owned(MyObserver { a: 0, cpp_peer: Default::default() });
        },
        quote! { generate!("Observer_foo_trait_item") subclass!("Observer",MyObserver) },
        None,
        None,
        Some(subclass_of_observer()),
    );
}

/// Functions spelled as the keys the members of an instantiation and of a
/// class deriving from it are filed under bind beside them.
#[test]
fn test_functions_named_like_instantiation_member_keys_bind() {
    let hdr = indoc! {"
        #include <cstdint>
        template <typename T> struct Tmpl {
            T v{};
            int32_t value() const { return static_cast<int32_t>(v); }
        };
        struct DerivedT : Tmpl<int32_t> {};
        inline Tmpl<int32_t> make_tmpl() { Tmpl<int32_t> t; t.v = 4; return t; }
        inline int32_t IntTmpl_value() { return 11; }
        inline int32_t DerivedT_IntTmpl_value() { return 12; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::make_tmpl().value(), 4);
            let d = ffi::DerivedT::new().within_unique_ptr();
            assert_eq!(d.value(), 0);
            assert_eq!(ffi::IntTmpl_value(), 11);
            assert_eq!(ffi::DerivedT_IntTmpl_value(), 12);
        },
        quote! {
            concrete!("Tmpl<int32_t>", IntTmpl)
            instantiable!("IntTmpl")
            generate!("make_tmpl")
            generate!("DerivedT")
            generate!("IntTmpl_value")
            generate!("DerivedT_IntTmpl_value")
        },
        None,
        None,
        None,
    );
}

/// Functions spelled as the keys of a class's storage helpers keep their
/// names, and the helpers are filed under the next numbered keys.
#[test]
fn test_functions_named_like_storage_helper_keys_bind() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Big { Big() : v(3) {} ~Big() {} uint32_t get() const { return v; } uint32_t v; };
        inline uint32_t Big_autocxx_alloc() { return 1; }
        inline uint32_t Big_autocxx_free() { return 2; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let b = ffi::Big::new().within_box();
            assert_eq!(b.get(), 3);
            assert_eq!(ffi::Big_autocxx_alloc(), 1);
            assert_eq!(ffi::Big_autocxx_free(), 2);
        },
        quote! { generate!("Big") generate!("Big_autocxx_alloc") generate!("Big_autocxx_free") },
        None,
        None,
        None,
    );
}

/// As above, for the key an assignment operator is filed under.
#[test]
fn test_function_named_like_an_assignment_key_binds() {
    let hdr = indoc! {"
        #include <cstdint>
        struct A {
            A() : v(1) {}
            A(const A& o) : v(o.v) {}
            A& operator=(const A& o) { v = o.v + 10; return *this; }
            ~A() {}
            uint32_t get() const { return v; }
            uint32_t v;
        };
        inline uint32_t A_operator_assign_autocxx_assignment() { return 4; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let mut a = ffi::A::new().within_box();
            let b = ffi::A::new().within_box();
            a.as_mut().operator_assign(&b);
            assert_eq!(a.get(), 11);
            assert_eq!(ffi::A_operator_assign_autocxx_assignment(), 4);
        },
        quote! { generate!("A") generate!("A_operator_assign_autocxx_assignment") },
        None,
        None,
        None,
    );
}

/// As above, for the keys of a static data member's getter and setter.
#[test]
fn test_functions_named_like_static_member_keys_bind() {
    let hdr = indoc! {"
        #include <cstdint>
        struct S { static uint32_t count; uint32_t x; };
        inline uint32_t S_count_autocxx_static() { return 5; }
        inline uint32_t S_count_autocxx_static_setter() { return 6; }
    "};
    let cxx = indoc! {"
        uint32_t S::count = 3;
    "};
    run_test_ex(
        cxx,
        hdr,
        quote! {
            // SAFETY: nothing else reads or writes the member.
            unsafe {
                assert_eq!(ffi::S::count(), 3);
                ffi::S::set_count(7);
                assert_eq!(ffi::S::count(), 7);
            }
            assert_eq!(ffi::S_count_autocxx_static(), 5);
            assert_eq!(ffi::S_count_autocxx_static_setter(), 6);
        },
        quote! {
            generate_pod!("S")
            generate!("S_count_autocxx_static")
            generate!("S_count_autocxx_static_setter")
        },
        None,
        None,
        None,
    );
}

/// A function spelled as the key of the form of a function which takes a
/// function value binds beside it.
#[test]
fn test_function_named_like_a_function_value_form_key_binds() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <functional>
        inline uint32_t call(std::function<uint32_t(uint32_t)> f) { return f(2); }
        inline uint32_t call_autocxx_function_value() { return 8; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::call(|x| x + 1), 3);
            assert_eq!(ffi::call_autocxx_function_value(), 8);
        },
        quote! { generate!("call") generate!("call_autocxx_function_value") },
        None,
        None,
        None,
    );
}

/// Functions spelled as the keys of a function value type's members bind
/// beside them.
#[test]
fn test_functions_named_like_function_value_member_keys_bind() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <functional>
        inline uint32_t call(std::function<uint32_t(uint32_t)> f) { return f(2); }
        inline uint32_t Cb_call() { return 12; }
        inline uint32_t Cb_is_empty() { return 13; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::call(|x| x + 1), 3);
            assert_eq!(ffi::Cb_call(), 12);
            assert_eq!(ffi::Cb_is_empty(), 13);
        },
        quote! {
            concrete!("std::function<uint32_t(uint32_t)>", Cb)
            generate!("call")
            generate!("Cb_call")
            generate!("Cb_is_empty")
        },
        None,
        None,
        None,
    );
}

/// The generated C++ defines helpers such as `autocxx_void` in the global
/// namespace. A C++ item of one of those names there is refused, whether or
/// not anything generates it.
#[test]
fn test_global_named_like_a_prelude_helper_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Big { Big() : v(3) {} ~Big() {} uint32_t get() const { return v; } uint32_t v; };
        inline uint32_t autocxx_void() { return 1; }
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! { generate!("Big") },
        None,
        &["C++ declares an item named 'autocxx_void' in the global namespace, where the C++ autocxx generates defines a helper of that name"],
    );
}

/// As above, for a class named like the helper which destroys objects.
#[test]
fn test_global_class_named_like_a_prelude_helper_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        struct autocxx_destroyer { uint32_t x; };
        struct Big { Big() : v(3) {} ~Big() {} uint32_t get() const { return v; } uint32_t v; };
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! { generate!("Big") generate_pod!("autocxx_destroyer") },
        None,
        &["C++ declares an item named 'autocxx_destroyer' in the global namespace"],
    );
}

/// Bindings which need no prelude defining the name bind beside it.
#[test]
fn test_global_named_like_a_prelude_helper_binds_where_none_is_needed() {
    let hdr = indoc! {"
        #include <cstdint>
        inline uint32_t autocxx_void() { return 1; }
        inline uint32_t add(uint32_t a, uint32_t b) { return a + b; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::add(2, 3), 5);
            assert_eq!(ffi::autocxx_void(), 1);
        },
        quote! { generate!("add") generate!("autocxx_void") },
        None,
        None,
        None,
    );
}

/// A type hidden by a function of its name is spelled through an alias. A
/// class C++ spells as that alias keeps the name, and the alias is numbered.
#[test]
fn test_class_named_like_an_unshadowing_alias_binds() {
    let hdr = indoc! {"
        #include <cstdint>
        struct T { uint32_t x; };
        inline uint32_t T(uint32_t v) { return v; }
        struct T_autocxx_unshadowed { uint32_t y; };
        inline uint32_t read_t(const struct T& t) { return t.x; }
        inline uint32_t read_u(const T_autocxx_unshadowed& u) { return u.y; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::read_t(&ffi::T { x: 2 }), 2);
            assert_eq!(ffi::read_u(&ffi::T_autocxx_unshadowed { y: 3 }), 3);
        },
        quote! {
            generate_pod!("T")
            generate_pod!("T_autocxx_unshadowed")
            generate!("read_t")
            generate!("read_u")
        },
        None,
        None,
        None,
    );
}

/// As above, for a class nothing generates.
#[test]
fn test_unreached_class_named_like_an_unshadowing_alias() {
    let hdr = indoc! {"
        #include <cstdint>
        struct T { uint32_t x; };
        inline uint32_t T(uint32_t v) { return v; }
        struct T_autocxx_unshadowed { uint32_t y; };
        inline uint32_t read_t(const struct T& t) { return t.x; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::read_t(&ffi::T { x: 2 }), 2);
        },
        quote! { generate_pod!("T") generate!("read_t") },
        None,
        None,
        None,
    );
}

/// The traits of a `sync` subclass are its superclass's `_sync_methods` and
/// `_sync_supers`; a C++ class of one of those names refuses the subclass.
#[test]
fn test_sync_subclass_beside_a_class_of_its_methods_trait_name_is_refused() {
    let hdr = format!("{OBSERVER}struct Observer_sync_methods {{ uint32_t x; }};\ninline uint32_t read(const Observer_sync_methods& c) {{ return c.x; }}\n");
    run_test_expect_fail_with_errors_ex(
        "",
        &hdr,
        quote! {},
        quote! {
            generate_pod!("Observer_sync_methods")
            generate!("read")
            subclass!("Observer",MyObserver,sync)
        },
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[autocxx::subclass::subclass(sync)]
            pub struct MyObserver {}
        }),
        &["autocxx names its methods trait Observer_sync_methods, which C++ gives an item of its own"],
    );
}

/// The peer of a superclass with a public virtual destructor is upcast in a
/// `UniquePtr` through a global function; a C++ function of its name refuses
/// the subclass.
#[test]
fn test_subclass_beside_a_function_of_its_unique_ptr_upcast_name_is_refused() {
    let hdr = format!(
        "{OBSERVER}inline uint32_t MyObserverCpp_As_Observer_UniquePtr() {{ return 3; }}\n"
    );
    run_test_expect_fail_with_errors_ex(
        "",
        &hdr,
        quote! {},
        quote! { subclass!("Observer",MyObserver) },
        Some(subclass_of_observer()),
        &["autocxx names its peer's UniquePtr upcast MyObserverCpp_As_Observer_UniquePtr, which C++ gives an item of its own"],
    );
}

/// Where the superclass's destructor is not virtual there is no such
/// function, and a C++ function of its name binds.
#[test]
fn test_function_of_the_unique_ptr_upcast_name_binds_beside_a_plain_destructor() {
    let hdr = indoc! {"
        #include <cstdint>
        class Observer {
        public:
            Observer() {}
            virtual void foo() = 0;
        protected:
            ~Observer() {}
        };
        inline uint32_t MyObserverCpp_As_Observer_UniquePtr() { return 3; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::MyObserverCpp_As_Observer_UniquePtr(), 3);
            let _o = MyObserver::new_rust_owned(MyObserver { a: 0, cpp_peer: Default::default() });
        },
        quote! { generate!("MyObserverCpp_As_Observer_UniquePtr") subclass!("Observer",MyObserver) },
        None,
        None,
        Some(subclass_of_observer()),
    );
}

/// A method is no global: one named like a helper of the generated C++ binds.
#[test]
fn test_method_named_like_a_prelude_helper_binds() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Big { Big() : v(3) {} ~Big() {} uint32_t autocxx_void() const { return v; } uint32_t v; };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let b = ffi::Big::new().within_box();
            assert_eq!(b.autocxx_void(), 3);
        },
        quote! { generate!("Big") },
        None,
        None,
        None,
    );
}

/// As [`test_unreached_class_named_like_an_unshadowing_alias`], for a
/// function.
#[test]
fn test_unreached_function_named_like_an_unshadowing_alias() {
    let hdr = indoc! {"
        #include <cstdint>
        struct T { uint32_t x; };
        inline uint32_t T(uint32_t v) { return v; }
        inline uint32_t T_autocxx_unshadowed() { return 4; }
        inline uint32_t read_t(const struct T& t) { return t.x; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::read_t(&ffi::T { x: 2 }), 2);
        },
        quote! { generate_pod!("T") generate!("read_t") },
        None,
        None,
        None,
    );
}

/// The storage helper `autocxx_new_appropriately` is a global function
/// template, which a variable of its name clashes with.
#[test]
fn test_global_variable_named_like_a_storage_helper_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        extern uint32_t autocxx_new_appropriately;
        struct Big { Big() : v(3) {} ~Big() {} uint32_t get() const { return v; } uint32_t v; };
    "};
    run_test_expect_fail_with_errors_ex(
        "uint32_t autocxx_new_appropriately = 0;",
        hdr,
        quote! {},
        quote! { generate!("Big") },
        None,
        &["C++ declares an item named 'autocxx_new_appropriately' in the global namespace"],
    );
}

/// As [`test_global_named_like_a_prelude_helper_is_refused`], for a namespace.
#[test]
fn test_namespace_named_like_a_prelude_helper_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace autocxx_void { struct Item { uint32_t x; }; }
        struct Big { Big() : v(3) {} ~Big() {} uint32_t get() const { return v; } uint32_t v; };
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! { generate!("Big") generate_pod!("autocxx_void::Item") },
        None,
        &["C++ declares an item named 'autocxx_void' in the global namespace"],
    );
}

/// As [`test_class_named_like_an_unshadowing_alias_binds`], for a namespace.
#[test]
fn test_namespace_named_like_an_unshadowing_alias_binds() {
    let hdr = indoc! {"
        #include <cstdint>
        struct T { uint32_t x; };
        inline uint32_t T(uint32_t v) { return v; }
        namespace T_autocxx_unshadowed { struct I { uint32_t y; }; }
        inline uint32_t read_t(const struct T& t) { return t.x; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::read_t(&ffi::T { x: 2 }), 2);
            let _ = ffi::T_autocxx_unshadowed::I { y: 1 };
        },
        quote! { generate_pod!("T") generate!("read_t") generate_pod!("T_autocxx_unshadowed::I") },
        None,
        None,
        None,
    );
}

/// As [`test_namespace_named_like_a_prelude_helper_is_refused`], for an empty
/// inline namespace and for an empty namespace inside an inline one, which C++
/// both declare in the global namespace.
#[test]
fn test_inline_namespace_named_like_a_prelude_helper_is_refused() {
    for decl in [
        "inline namespace autocxx_void {}",
        "inline namespace v1 { namespace autocxx_void {} }",
    ] {
        let hdr = format!("#include <cstdint>\n{decl}\nstruct Big {{ Big() : v(3) {{}} ~Big() {{}} uint32_t get() const {{ return v; }} uint32_t v; }};\n");
        run_test_expect_fail_with_errors_ex(
            "",
            &hdr,
            quote! {},
            quote! { generate!("Big") },
            None,
            &["C++ declares an item named 'autocxx_void' in the global namespace"],
        );
    }
}

/// As [`test_namespace_named_like_a_prelude_helper_is_refused`], for an empty
/// namespace inside a linkage specification.
#[test]
fn test_namespace_in_a_linkage_block_named_like_a_prelude_helper_is_refused() {
    for linkage in ["extern \"C++\"", "extern \"C\""] {
        let hdr = format!("#include <cstdint>\n{linkage} {{ namespace autocxx_void {{}} }}\nstruct Big {{ Big() : v(3) {{}} ~Big() {{}} uint32_t get() const {{ return v; }} uint32_t v; }};\n");
        run_test_expect_fail_with_errors_ex(
            "",
            &hdr,
            quote! {},
            quote! { generate!("Big") },
            None,
            &["C++ declares an item named 'autocxx_void' in the global namespace"],
        );
    }
}

/// As [`test_namespace_named_like_an_unshadowing_alias_binds`], for an empty
/// namespace declared where its enclosing namespace is reopened.
#[test]
fn test_empty_namespace_named_like_an_alias_in_a_reopened_namespace_binds() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace a {
            struct T { uint32_t x; };
            inline uint32_t T(uint32_t v) { return v; }
        }
        namespace a {
            namespace T_autocxx_unshadowed {}
            inline uint32_t read_t(const struct T& t) { return t.x; }
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::a::read_t(&ffi::a::T { x: 2 }), 2);
        },
        quote! { generate_pod!("a::T") generate!("a::read_t") },
        None,
        None,
        None,
    );
}

/// As [`test_namespace_named_like_a_prelude_helper_is_refused`], for an empty
/// namespace inside an anonymous one, which C++ finds in the global namespace.
/// The anonymous namespace itself names nothing.
#[test]
fn test_namespace_in_an_anonymous_namespace_named_like_a_prelude_helper_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace { namespace autocxx_void {} }
        struct Big { Big() : v(3) {} ~Big() {} uint32_t get() const { return v; } uint32_t v; };
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! { generate!("Big") },
        None,
        &["C++ declares an item named 'autocxx_void' in the global namespace"],
    );
}

/// The utility `make_string` keeps its name beside a constant of that name,
/// which takes the next numbered one.
#[test]
fn test_constant_named_make_string_binds() {
    let hdr = indoc! {"
        #include <cstdint>
        constexpr uint32_t make_string = 7;
        inline uint32_t read_make_string() { return make_string; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::make_string1, 7);
            assert_eq!(ffi::make_string("a").to_str().ok(), Some("a"));
        },
        quote! { generate!("make_string") },
        None,
        None,
        None,
    );
}

/// As [`test_type_named_like_a_string_utility_trait_is_refused`], for a
/// namespace.
#[test]
fn test_namespace_named_like_a_string_utility_trait_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace ToCppString { struct Item { uint32_t x; }; }
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! { generate_pod!("ToCppString::Item") },
        None,
        &["The name 'ToCppString' is reserved: autocxx gives it to a trait of its string utilities"],
    );
}

/// The setter's key alone taken moves both accessors' keys, which share a stem.
#[test]
fn test_function_named_like_a_static_setter_key_binds() {
    let hdr = indoc! {"
        #include <cstdint>
        struct S { static uint32_t count; uint32_t x; };
        inline uint32_t S_count_autocxx_static_setter() { return 6; }
    "};
    run_test_ex(
        "uint32_t S::count = 3;",
        hdr,
        quote! {
            // SAFETY: nothing else reads or writes the member.
            unsafe {
                ffi::S::set_count(7);
                assert_eq!(ffi::S::count(), 7);
            }
            assert_eq!(ffi::S_count_autocxx_static_setter(), 6);
        },
        quote! { generate_pod!("S") generate!("S_count_autocxx_static_setter") },
        None,
        None,
        None,
    );
}

/// As above, for a variable, which keeps its symbol.
#[test]
fn test_variable_named_make_string_binds() {
    let hdr = indoc! {"
        #include <cstdint>
        extern uint32_t make_string;
    "};
    run_test_ex(
        "uint32_t make_string = 7;",
        hdr,
        quote! {
            // SAFETY: nothing else reads or writes the variable.
            assert_eq!(unsafe { ffi::make_string1 }, 7);
            assert_eq!(ffi::make_string("a").to_str().ok(), Some("a"));
        },
        quote! { generate!("make_string") },
        None,
        None,
        None,
    );
}

/// A class may have the name the storage helpers once had, which MSVC
/// refuses beside a function template of the same scope.
#[test]
fn test_class_named_like_a_storage_helper_binds() {
    let hdr = indoc! {"
        #include <cstdint>
        struct new_appropriately { uint32_t x; };
        struct Big { Big() : v(3) {} ~Big() {} uint32_t get() const { return v; } uint32_t v; };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let b = ffi::Big::new().within_box();
            assert_eq!(b.get(), 3);
        },
        quote! { generate!("Big") },
        None,
        None,
        None,
    );
}

/// As above, for a class the bindings use.
#[test]
fn test_reached_class_named_like_a_storage_helper_binds() {
    for name in ["new_appropriately", "delete_appropriately"] {
        let ty = quote::format_ident!("{name}");
        let hdr = format!(
            "#include <cstdint>\nstruct {name} {{ {name}() : x(4) {{}} ~{name}() {{}} uint32_t x; }};\ninline uint32_t read(const {name}& c) {{ return c.x; }}\n"
        );
        run_test_ex(
            "",
            &hdr,
            quote! {
                let c = ffi::#ty::new().within_box();
                assert_eq!(ffi::read(&c), 4);
            },
            quote! { generate!(#name) generate!("read") },
            None,
            None,
            None,
        );
    }
}

/// A `sync` subclass's superclass has the plain traits as well, so a C++
/// class of the plain methods trait's name refuses the subclass too.
#[test]
fn test_sync_subclass_beside_a_class_of_the_plain_methods_trait_name_is_refused() {
    let hdr = format!("{OBSERVER}struct Observer_methods {{ uint32_t x; }};\ninline uint32_t read(const Observer_methods& c) {{ return c.x; }}\n");
    run_test_expect_fail_with_errors_ex(
        "",
        &hdr,
        quote! {},
        quote! {
            generate_pod!("Observer_methods")
            generate!("read")
            subclass!("Observer",MyObserver,sync)
        },
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[autocxx::subclass::subclass(sync)]
            pub struct MyObserver {}
        }),
        &["autocxx names its methods trait Observer_methods, which C++ gives an item of its own"],
    );
}

/// A superclass with no virtual method a subclass could call through has no
/// `_supers` trait, so a C++ class of that trait's name binds beside it.
#[test]
fn test_subclass_without_a_supers_trait_beside_a_class_of_its_name() {
    let hdr = format!("{OBSERVER}struct Observer_supers {{ uint32_t x; }};\ninline uint32_t read(const Observer_supers& c) {{ return c.x; }}\n");
    run_test_ex(
        "",
        &hdr,
        quote! {
            assert_eq!(ffi::read(&ffi::Observer_supers { x: 5 }), 5);
            let _ = MyObserver::new_rust_owned(MyObserver { a: 1, cpp_peer: Default::default() });
        },
        quote! {
            generate_pod!("Observer_supers")
            generate!("read")
            subclass!("Observer",MyObserver)
        },
        None,
        None,
        Some(quote! {
            use autocxx::subclass::CppSubclass;
            use ffi::Observer_methods;
            #[autocxx::subclass::subclass]
            pub struct MyObserver {
                a: u32
            }
            impl Observer_methods for MyObserver {
                fn foo(&mut self) {}
            }
        }),
    );
}

/// A superclass whose virtual method a subclass may call through has a
/// `_supers` trait, which a C++ class of its name refuses.
#[test]
fn test_subclass_with_a_supers_trait_beside_a_class_of_its_name_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        class Observer {
        public:
            Observer() {}
            virtual uint32_t foo() { return 1; }
            virtual ~Observer() {}
        };
        struct Observer_supers { uint32_t x; };
        inline uint32_t read(const Observer_supers& c) { return c.x; }
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! {
            generate_pod!("Observer_supers")
            generate!("read")
            subclass!("Observer",MyObserver)
        },
        Some(quote! {
            use autocxx::subclass::CppSubclass;
            #[autocxx::subclass::subclass]
            pub struct MyObserver {
                a: u32
            }
            impl ffi::Observer_methods for MyObserver {}
        }),
        &["autocxx names its supers trait Observer_supers, which C++ gives an item of its own"],
    );
}

/// A namespace of the name of a subclass's methods trait meets the trait in
/// the root of the bindings, and refuses the subclass.
#[test]
fn test_subclass_beside_a_namespace_of_its_methods_trait_name_is_refused() {
    let hdr =
        format!("{OBSERVER}namespace Observer_methods {{ struct Item {{ uint32_t x; }}; }}\n");
    run_test_expect_fail_with_errors_ex(
        "",
        &hdr,
        quote! {},
        quote! {
            generate_pod!("Observer_methods::Item")
            subclass!("Observer",MyObserver)
        },
        Some(subclass_of_observer()),
        &["autocxx names its methods trait Observer_methods, which C++ gives an item of its own"],
    );
}

/// As [`test_namespace_named_like_a_prelude_helper_is_refused`], for a
/// namespace holding nothing the bindings make an item of, and for an empty
/// one.
#[test]
fn test_namespace_with_no_bound_item_named_like_a_prelude_helper_is_refused() {
    for content in ["union U { unsigned a : 1; unsigned b : 2; };", ""] {
        let hdr = format!("#include <cstdint>\nnamespace autocxx_void {{ {content} }}\nstruct Big {{ Big() : v(3) {{}} ~Big() {{}} uint32_t get() const {{ return v; }} uint32_t v; }};\n");
        run_test_expect_fail_with_errors_ex(
            "",
            &hdr,
            quote! {},
            quote! { generate!("Big") },
            None,
            &["C++ declares an item named 'autocxx_void' in the global namespace"],
        );
    }
}

/// As [`test_namespace_named_like_an_unshadowing_alias_binds`], for a
/// namespace holding nothing the bindings make an item of, and for an empty
/// one.
#[test]
fn test_namespace_with_no_bound_item_named_like_an_unshadowing_alias_binds() {
    for content in ["union U { unsigned a : 1; unsigned b : 2; };", ""] {
        let hdr = format!("#include <cstdint>\nstruct T {{ uint32_t x; }};\ninline uint32_t T(uint32_t v) {{ return v; }}\nnamespace T_autocxx_unshadowed {{ {content} }}\ninline uint32_t read_t(const struct T& t) {{ return t.x; }}\n");
        run_test_ex(
            "",
            &hdr,
            quote! {
                assert_eq!(ffi::read_t(&ffi::T { x: 2 }), 2);
            },
            quote! { generate_pod!("T") generate!("read_t") },
            None,
            None,
            None,
        );
    }
}

/// As [`test_namespace_with_no_bound_item_named_like_an_unshadowing_alias_binds`],
/// in a namespace named like a Rust keyword, which C++ and the bindings
/// spell apart.
#[test]
fn test_empty_namespace_named_like_an_alias_in_a_keyword_namespace_binds() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace type {
            struct T { uint32_t x; };
            inline uint32_t T(uint32_t v) { return v; }
            namespace T_autocxx_unshadowed {}
            inline uint32_t read_t(const struct T& t) { return t.x; }
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::type_::read_t(&ffi::type_::T { x: 2 }), 2);
        },
        quote! { generate_pod!("type_::T") generate!("type_::read_t") },
        None,
        None,
        None,
    );
}

/// An instantiation member autocxx refuses keeps its note beside a C++
/// function spelled as the key the member is filed under.
#[test]
fn test_refused_instantiation_member_beside_a_function_of_its_key_keeps_its_note() {
    let hdr = indoc! {"
        #include <cstdint>
        template <typename T> struct Tmpl {
            T v{};
            T get() const { return v; }
            int32_t value() const { return static_cast<int32_t>(v); }
        };
        inline Tmpl<int32_t> make_tmpl() { Tmpl<int32_t> t; t.v = 4; return t; }
        inline int32_t IntTmpl_get() { return 11; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::make_tmpl().value(), 4);
            assert_eq!(ffi::IntTmpl_get(), 11);
        },
        quote! {
            concrete!("Tmpl<int32_t>", IntTmpl)
            instantiable!("IntTmpl")
            generate!("make_tmpl")
            generate!("IntTmpl_get")
        },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "mentions a template parameter".to_string(),
        ])])),
        None,
    );
}
