// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! What a header declares in an anonymous namespace.

use crate::code_checkers::{
    make_checks, make_error_finder, make_string_absence_finder, make_string_finder,
};
use autocxx_integration_tests::{run_test, run_test_ex, run_test_expect_fail_with_errors_ex};
use indoc::indoc;
use quote::quote;

/// A namespace a header names like the module bindgen makes up for an
/// anonymous namespace is an ordinary namespace.
#[test]
fn test_namespace_named_like_an_anonymous_namespace_module_binds() {
    let hdr = indoc! {"
        namespace _bindgen_mod_id_5 {
            struct A { int x; };
            inline int get(const A& a) { return a.x; }
        }
    "};
    run_test(
        "",
        hdr,
        quote! {
            let a = ffi::_bindgen_mod_id_5::A { x: 3 };
            assert_eq!(ffi::_bindgen_mod_id_5::get(&a), c_int(3));
        },
        &["_bindgen_mod_id_5::get"],
        &["_bindgen_mod_id_5::A"],
    );
}

/// Constants declared in anonymous namespaces are named by the enclosing
/// scope, each with the value C++ gives it: two blocks of one scope, one
/// between them and one inside a named namespace. Where the enclosing scope
/// declares the name too, C++ finds that one, and so does Rust. A keyword
/// escape keeps apart from a constant C++ spells that way.
#[test]
fn test_anonymous_namespace_constants_have_their_values() {
    let hdr = indoc! {"
        namespace { constexpr int K1 = 1; }
        constexpr int K0 = 10;
        namespace { constexpr int K2 = 2; }
        inline namespace v { namespace { constexpr int LIMIT = 1; } }
        constexpr int LIMIT = 2;
        namespace { constexpr int type = 5; }
        constexpr int type_ = 6;
        namespace outer { namespace { constexpr int K3 = 3; } }
        inline int k0() { return K0; }
        inline int k1() { return K1; }
        inline int k2() { return K2; }
        inline int limit() { return ::LIMIT; }
        inline int keyword() { return type; }
        inline int escape() { return type_; }
        inline int k3() { return outer::K3; }
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(c_int(ffi::K0), ffi::k0());
            assert_eq!(c_int(ffi::K1), ffi::k1());
            assert_eq!(c_int(ffi::K2), ffi::k2());
            assert_eq!(c_int(ffi::LIMIT), ffi::limit());
            assert_eq!(c_int(ffi::type_1), ffi::keyword());
            assert_eq!(c_int(ffi::type_), ffi::escape());
            assert_eq!(c_int(ffi::outer::K3), ffi::k3());
            assert_eq!(ffi::LIMIT, 2);
            assert_eq!(ffi::type_1, 5);
        },
        &[
            "K0",
            "K1",
            "K2",
            "LIMIT",
            "type",
            "type_",
            "outer::K3",
            "k0",
            "k1",
            "k2",
            "limit",
            "keyword",
            "escape",
            "k3",
        ],
        &[],
    );
}

/// A typedef of a type from an anonymous namespace, and a class template
/// declared in one, bind like any other.
#[test]
fn test_anonymous_namespace_typedefs_and_templates_bind() {
    let hdr = indoc! {"
        namespace {
            struct A { int x = 8; };
            template <class T> struct Tpl { T v; };
        }
        typedef A AliasA;
        inline AliasA make_a() { return AliasA{}; }
        inline int read(const AliasA& a) { return a.x; }
        inline int unwrap(const Tpl<int>& t) { return t.v; }
        inline Tpl<int> wrap(int v) { return Tpl<int>{v}; }
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::read(&ffi::make_a().within_unique_ptr()), c_int(8));
            assert_eq!(ffi::unwrap(&ffi::wrap(c_int(9))), c_int(9));
        },
        &["make_a", "read", "unwrap", "wrap"],
        &[],
    );
}

/// An enum typedef, which bindgen writes as a re-export of the enum, names
/// the enum from inside the anonymous namespace and from outside it.
#[test]
fn test_anonymous_namespace_enum_typedefs_bind() {
    let hdr = indoc! {"
        namespace {
            enum E { X = 4 };
            using Inside = E;
        }
        using Outside = E;
        inline int take_in(Inside e) { return static_cast<int>(e); }
        inline int take_out(Outside e) { return static_cast<int>(e); }
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::take_in(ffi::Inside::X), c_int(4));
            assert_eq!(ffi::take_out(ffi::Outside::X), c_int(4));
        },
        &["take_in", "take_out", "Inside", "Outside"],
        &[],
    );
}

/// An enum and a class an anonymous namespace declares, thrown, are caught
/// as the types `exception!` registers.
#[test]
fn test_anonymous_namespace_exceptions_are_caught() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace {
            enum class Code : int32_t { Bad = 7 };
            struct Failure { int32_t why; };
        }
        inline int32_t fail_code(int32_t x) {
            if (x != 0) { throw Code::Bad; }
            return 0;
        }
        inline int32_t fail_class(int32_t x) {
            if (x != 0) { throw Failure{x}; }
            return 0;
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let mut thrown = ffi::fail_code(1).err().expect("fail_code throws");
            assert!(thrown.take_as::<ffi::Code>() == Some(ffi::Code::Bad));
            assert_eq!(ffi::fail_code(0).ok(), Some(0));
            let mut thrown = ffi::fail_class(3).err().expect("fail_class throws");
            let failure = thrown.take_as::<ffi::Failure>().expect("a Failure was thrown");
            assert_eq!(failure.why, 3);
        },
        quote! {
            generate!("fail_code")
            generate!("fail_class")
            generate_pod!("Failure")
            throws!("fail_code")
            throws!("fail_class")
            exception!("Code")
            exception!("Failure")
        },
        None,
        None,
        None,
    );
}

/// A namespace inside an anonymous namespace has internal linkage too, so a
/// Rust closure is not passed for a `std::function` naming a type it
/// declares.
#[test]
fn test_closure_naming_a_type_of_a_namespace_inside_an_anonymous_namespace_is_refused() {
    let hdr = indoc! {"
        #include <functional>
        namespace {
            namespace detail { struct A { int v = 3; }; }
        }
        struct Runner {
            int invoke(std::function<int(const detail::A&)> f) const { return f(detail::A{}); }
            int other() const { return 1; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::Runner::new().within_unique_ptr().other(), c_int(1));
        },
        quote! {
            generate!("Runner")
        },
        None,
        Some(make_string_finder(vec![
            "fn invoke (_uhoh".to_string(),
            "its signature names detail::A, which is declared in an anonymous namespace"
                .to_string(),
        ])),
        None,
    );
}

/// `generate_ns!` reaches what an anonymous namespace in the namespace
/// declares, and `block!` names it as the enclosing scope does.
#[test]
fn test_anonymous_namespace_items_answer_namespace_and_block_directives() {
    let hdr = indoc! {"
        namespace an {
            namespace { struct H { int x = 4; }; }
            inline int read(const H& h) { return h.x; }
        }
        namespace { struct Blocked { int x; }; }
        inline int take(const Blocked& b) { return b.x; }
        inline int plain() { return 1; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::an::read(&ffi::an::H::new().within_unique_ptr()), c_int(4));
        },
        quote! {
            generate_ns!("an")
        },
        None,
        None,
        None,
    );
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::plain(), c_int(1));
        },
        quote! {
            generate_all!()
            block!("Blocked")
        },
        None,
        Some(make_error_finder("take")),
        None,
    );
}

/// A class from an anonymous namespace binds with its constructors, methods,
/// static and virtual methods, destructor and comparison, as does a free
/// function beside it; each is called through the generated C++ file's copy.
#[test]
fn test_anonymous_namespace_methods_and_functions_bind() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace an {
        namespace {
        int32_t destroyed = 0;
        class Counter {
        public:
            explicit Counter(int32_t start) : n(start) {}
            virtual ~Counter() { ++destroyed; }
            int32_t get() const { return n; }
            void add(int32_t by) { n += by; }
            virtual int32_t twice() const { return 2 * n; }
            static int32_t base() { return 100; }
            bool operator==(const Counter& other) const { return n == other.n; }
        private:
            int32_t n;
        };
        inline int32_t twice_of(const Counter& c) { return c.twice(); }
        inline int32_t destroyed_count() { return destroyed; }
        }
        }
    "};
    run_test(
        "",
        hdr,
        quote! {
            let mut c = ffi::an::Counter::new(3).within_unique_ptr();
            c.pin_mut().add(4);
            assert_eq!(c.get(), 7);
            assert_eq!(c.twice(), 14);
            assert_eq!(ffi::an::twice_of(&c), 14);
            assert_eq!(ffi::an::Counter::base(), 100);
            let boxed = ffi::an::Counter::new(5).within_box();
            assert_eq!(boxed.get(), 5);
            let same = ffi::an::Counter::new(7).within_unique_ptr();
            assert!(c.operator_eq(&same));
            assert!(!c.operator_eq(&boxed));
            let before = ffi::an::destroyed_count();
            drop(same);
            assert_eq!(ffi::an::destroyed_count(), before + 1);
        },
        &["an::Counter", "an::twice_of", "an::destroyed_count"],
        &[],
    );
}

/// A Rust subclass of a class from an anonymous namespace is refused: the
/// class autocxx generates for it is shared by the C++ files of the
/// bindings, and each has a superclass of its own.
#[test]
fn test_subclass_of_anonymous_namespace_class_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace {
        class Hidden {
        public:
            virtual ~Hidden() {}
            virtual int32_t value() const { return 1; }
        };
        }
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! {
            generate!("Hidden")
            subclass!("Hidden", HiddenSub)
        },
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            #[derive(Default)]
            pub struct HiddenSub;
            impl ffi::Hidden_methods for HiddenSub {}
        }),
        &["Its superclass Hidden is declared in an anonymous namespace"],
    );
}

/// A class in a namespace inside an anonymous namespace has internal linkage
/// too, so a Rust subclass of it is refused for the same reason.
#[test]
fn test_subclass_of_class_in_a_namespace_inside_an_anonymous_namespace_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace {
        namespace detail {
        class Base {
        public:
            virtual ~Base() {}
            virtual int32_t value() const { return 1; }
        };
        }
        }
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! {
            generate!("detail::Base")
            subclass!("detail::Base", BaseSub)
        },
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            #[derive(Default)]
            pub struct BaseSub;
            impl ffi::detail::Base_methods for BaseSub {}
        }),
        &["Its superclass detail::Base is declared in an anonymous namespace"],
    );
}

/// A typedef from an anonymous namespace is the type it names: a virtual
/// method returning one which names `int` is overridden in Rust.
#[test]
fn test_subclass_override_naming_an_anonymous_namespace_typedef_of_int_binds() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <memory>
        namespace { using Number = int32_t; }
        class Counter {
        public:
            Counter() {}
            virtual ~Counter() {}
            virtual Number value() const { return 1; }
        };
        inline int32_t ask_counter(std::unique_ptr<Counter> c) { return c->value(); }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let counter = MyCounter::new_cpp_owned(MyCounter::default());
            assert_eq!(ffi::ask_counter(MyCounter::as_Counter_unique_ptr(counter)), 7);
        },
        quote! {
            generate!("ask_counter")
            subclass!("Counter", MyCounter)
        },
        None,
        None,
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            #[derive(Default)]
            pub struct MyCounter;
            impl ffi::Counter_methods for MyCounter {
                fn value(&self) -> i32 {
                    7
                }
            }
        }),
    );
}

/// A Rust subclass of a named class overrides its virtual methods except
/// one naming a type from an anonymous namespace, which C++ would call
/// through a function it cannot define in its own file. That one keeps the
/// superclass's implementation.
#[test]
fn test_subclass_override_naming_anonymous_namespace_type_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <memory>
        namespace {
        struct Token { int32_t v = 5; };
        }
        class Observer {
        public:
            Observer() {}
            virtual ~Observer() {}
            virtual int32_t value() const { return 1; }
            virtual int32_t take(const Token& t) const { return t.v; }
        };
        inline int32_t ask(std::unique_ptr<Observer> o) {
            Token t;
            return o->value() * 10 + o->take(t);
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let obs = MyObserver::new_cpp_owned(MyObserver::default());
            assert_eq!(ffi::ask(MyObserver::as_Observer_unique_ptr(obs)), 75);
        },
        quote! {
            generate!("ask")
            subclass!("Observer", MyObserver)
        },
        None,
        Some(make_string_finder(vec![
            "This method names Token, which is declared in an anonymous namespace, and a Rust subclass cannot override a method which does".to_string(),
        ])),
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            #[derive(Default)]
            pub struct MyObserver;
            impl ffi::Observer_methods for MyObserver {
                fn value(&self) -> i32 {
                    7
                }
            }
        }),
    );
}

/// Where a named namespace declares a name an anonymous namespace inside it
/// declares too, C++ finds the named namespace's, and so does Rust. That
/// declaration carries a note, and what names the hidden one is not bound.
#[test]
fn test_name_the_enclosing_namespace_declares_too_is_left_to_it() {
    let hdr = indoc! {"
        namespace outer {
            struct S { int x = 1; };
            namespace {
                struct S { int y = 2; };
                inline int take(const S& s) { return s.y; }
                constexpr int ONLY_HERE = 3;
            }
            inline int read(const outer::S& s) { return s.x; }
            inline int only_here() { return ONLY_HERE; }
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::outer::read(&ffi::outer::S::new().within_unique_ptr()), c_int(1));
            assert_eq!(c_int(ffi::outer::ONLY_HERE), ffi::outer::only_here());
            assert_eq!(ffi::outer::ONLY_HERE, 3);
        },
        quote! {
            generate_ns!("outer")
        },
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "An anonymous namespace of this scope declares the same name, `outer::(anonymous namespace)::S`".to_string(),
                "This names outer::(anonymous namespace)::S, which is not bound".to_string(),
            ]),
            make_error_finder("take"),
        ])),
        None,
    );
}

/// A global name an anonymous namespace declares too is ambiguous where the
/// generated C++ writes it, so neither declaration is bound. Constants are
/// read in Rust alone, so the global one binds with its value.
#[test]
fn test_global_name_an_anonymous_namespace_declares_too_is_refused() {
    let hdr = indoc! {"
        struct S2 { int x = 1; };
        namespace { struct S2 { int y = 2; }; }
        constexpr int C = 1;
        namespace { constexpr int C = 2; }
        inline int c() { return ::C; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(c_int(ffi::C), ffi::c());
            assert_eq!(ffi::C, 1);
        },
        quote! {
            generate_all!()
        },
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "This is declared at global scope, and an anonymous namespace declares the same name: `(anonymous namespace)::S2`".to_string(),
                "An anonymous namespace of this scope declares the same name, `(anonymous namespace)::C`".to_string(),
            ]),
            make_error_finder("S2"),
        ])),
        None,
    );
}

/// A name two anonymous namespaces hoisted into one scope both declare is
/// found by neither from that scope, so neither is bound.
#[test]
fn test_name_two_anonymous_namespaces_declare_is_refused() {
    let hdr = indoc! {"
        inline namespace v { namespace { struct T { int a; }; } }
        namespace { struct T { int b; }; }
        inline int other() { return 5; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::other(), c_int(5));
        },
        quote! {
            generate_all!()
        },
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "Anonymous namespaces hoisted into this scope declare this name more than once"
                    .to_string(),
            ]),
            make_error_finder("T"),
        ])),
        None,
    );
}

/// A namespace inside an anonymous namespace which has the name of one its
/// scope declares is hidden by that one, as C++ finds it.
#[test]
fn test_namespace_an_anonymous_namespace_redeclares_is_left_to_the_scope() {
    let hdr = indoc! {"
        namespace a {
            namespace b { inline int f() { return 1; } }
            namespace { namespace b { inline int g() { return 2; } } }
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::a::b::f(), c_int(1));
        },
        quote! {
            generate_ns!("a")
        },
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "An anonymous namespace of this scope declares the same name, `a::(anonymous namespace)::b`".to_string(),
            ]),
            make_string_absence_finder(vec!["fn g".to_string()]),
        ])),
        None,
    );
}
