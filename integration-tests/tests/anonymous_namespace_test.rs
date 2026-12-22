// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! What a header declares in an anonymous namespace.

use crate::code_checkers::{
    make_checks, make_error_finder, make_string_absence_finder, make_string_finder, CppMatcher,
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

/// A global class the directives do not reach still hides the anonymous
/// namespace's class of its name, which an alias declared between the two
/// names: `::A` finds the global one. The alias is not bound.
#[test]
fn test_anonymous_class_hidden_by_a_global_class_not_generated_is_refused() {
    let hdr = indoc! {"
        namespace { struct A { int v; }; }
        using Wanted = A;
        struct A { int w; };
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! {
            generate!("Wanted")
        },
        None,
        &["This names (anonymous namespace)::A, which is not bound because another declaration of its scope has its name"],
    );
}

/// The same in a named namespace, where the hidden class differs in size.
#[test]
fn test_anonymous_class_hidden_by_a_class_of_the_namespace_not_generated_is_refused() {
    let hdr = indoc! {"
        namespace n {
            struct X { int a; };
            namespace {
                struct X { int b; int c; };
                inline int f(const X& x) { return x.c; }
            }
        }
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! {
            generate!("n::f")
        },
        None,
        &["This names n::(anonymous namespace)::X, which is not bound because another declaration of its scope has its name"],
    );
}

/// An unscoped enum's enumerator is declared in the enclosing namespace, so
/// `n::C` names it and not the anonymous namespace's constant.
#[test]
fn test_anonymous_constant_hidden_by_an_enumerator_of_the_namespace_is_refused() {
    let hdr = indoc! {"
        namespace n {
            enum E { C = 1 };
            namespace { constexpr int C = 2; constexpr int K = 3; }
            inline int c() { return n::C; }
            inline int k() { return n::K; }
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::n::c(), c_int(1));
            assert_eq!(c_int(ffi::n::K), ffi::n::k());
        },
        quote! {
            generate_ns!("n")
        },
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "This is declared in an anonymous namespace, and the enclosing scope declares the same name itself: `n::C`".to_string(),
            ]),
            make_error_finder("C"),
        ])),
        None,
    );
}

/// A class deriving from a hidden class is not bound, though bindgen writes
/// no field for an empty base.
#[test]
fn test_class_deriving_from_a_hidden_empty_class_is_refused() {
    let hdr = indoc! {"
        namespace n {
            struct A { int a = 1; };
            namespace {
                struct A {};
                struct D : A { int value = 4; };
            }
            inline int read(const n::A& a) { return a.a; }
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::n::read(&ffi::n::A::new().within_unique_ptr()), c_int(1));
        },
        quote! {
            generate_ns!("n")
        },
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "This names n::(anonymous namespace)::A, which is not bound".to_string(),
            ]),
            make_error_finder("D"),
        ])),
        None,
    );
}

/// What a namespace hidden by one of its enclosing scope declares is listed
/// as not bound, in the public module of that scope's namespace.
#[test]
fn test_contents_of_a_hidden_namespace_are_listed_as_not_bound() {
    let hdr = indoc! {"
        namespace a {
            namespace b { inline int f() { return 1; } }
            namespace { namespace b { inline int g() { return 2; } struct T { int x; }; } }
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
                "This is declared in the namespace `a::(anonymous namespace)::b`, which C++ does not find by the name of its enclosing scope".to_string(),
            ]),
            make_error_finder("g"),
            make_error_finder("T"),
        ])),
        None,
    );
}

/// A class whose instantiated base names a hidden class is not bound, so the
/// base's spelling, which names the class through the enclosing scope, is
/// never matched against a `concrete!` name of another specialization.
#[test]
fn test_class_with_an_opaque_base_naming_a_hidden_class_is_refused() {
    let hdr = indoc! {"
        template <class T, int N>
        struct Boxed { int get() const { return N; } };
        namespace outer {
            struct S {};
            namespace {
                struct S {};
                struct Derived : Boxed<S, 1> {};
            }
            inline int other() { return 2; }
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::outer::other(), c_int(2));
        },
        quote! {
            generate_ns!("outer")
            concrete!("Boxed<outer::S, 1>", VisibleBox)
            instantiable!("VisibleBox")
        },
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "This names outer::(anonymous namespace)::S, which is not bound".to_string(),
            ]),
            make_error_finder("Derived"),
        ])),
        None,
    );
}

/// A class whose name a value of its scope hides is named in the generated
/// C++ through an elaborated type specifier, whether the hiding declaration
/// is an enumerator or a function no directive reaches.
#[test]
fn test_classes_hidden_by_values_not_generated_bind() {
    let hdr = indoc! {"
        namespace outer {
            struct B { int y; };
            enum E { B };
            inline int read_b(const struct B& b) { return b.y; }
        }
        namespace inner {
            namespace { struct C { int y; }; }
            enum F { C };
            inline int read_c(const struct C& c) { return c.y; }
        }
        namespace o3 {
            struct D { int y; };
            inline int D(int a) { return a; }
            inline int read_d(const struct D& d) { return d.y; }
        }
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::outer::read_b(&ffi::outer::B { y: 4 }), c_int(4));
            assert_eq!(ffi::inner::read_c(&ffi::inner::C { y: 5 }), c_int(5));
            assert_eq!(ffi::o3::read_d(&ffi::o3::D { y: 6 }), c_int(6));
        },
        &["outer::read_b", "inner::read_c", "o3::read_d"],
        &["outer::B", "inner::C", "o3::D"],
    );
}

/// A specialization with an argument whose name a global function hides is
/// refused with that reason.
#[test]
fn test_class_hidden_by_a_global_function_as_template_argument_is_refused() {
    let hdr = indoc! {"
        #include <map>
        namespace { struct A { int x; }; }
        inline int A(int a) { return a; }
        inline int count_a(const std::map<int, struct A>& m) { return static_cast<int>(m.size()); }
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! {
            generate!("count_a")
        },
        None,
        &["This names a specialization of a template with the argument struct A:"],
    );
}

/// The same where an enumerator of the enclosing namespace or a variable of
/// the same anonymous namespace hides it.
#[test]
fn test_hidden_class_as_template_argument_is_refused() {
    let hdr = indoc! {"
        #include <map>
        namespace outer {
            namespace { struct B { int y; }; }
            enum E { B };
            inline int count_b(const std::map<int, struct B>& m) { return static_cast<int>(m.size()); }
        }
        namespace o4 {
            namespace {
                struct V { int z; };
                const int V = 1;
            }
            inline int count_v(const std::map<int, struct V>& m) { return static_cast<int>(m.size()); }
            inline int other() { return 7; }
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::o4::other(), c_int(7));
        },
        quote! {
            generate_ns!("outer")
            generate_ns!("o4")
        },
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "This names a specialization of a template with the argument struct outer::B:"
                    .to_string(),
                "This names a specialization of a template with the argument struct o4::V:"
                    .to_string(),
            ]),
            make_error_finder("count_b"),
            make_error_finder("count_v"),
        ])),
        None,
    );
}

/// A function an anonymous namespace declares hides a global class of its
/// name from the unqualified name the generated C++ writes: the class binds
/// through an elaborated type specifier.
#[test]
fn test_global_class_hidden_by_an_anonymous_namespace_function_binds() {
    let hdr = indoc! {"
        struct Kept { int k; };
        namespace { inline int Kept(int a) { return a; } }
        inline int read(const struct Kept& k) { return k.k; }
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::read(&ffi::Kept { k: 8 }), c_int(8));
        },
        &["read"],
        &["Kept"],
    );
}

/// The same class as a template argument is refused with that reason.
#[test]
fn test_global_class_hidden_by_an_anonymous_namespace_function_in_template_arguments_is_refused() {
    let hdr = indoc! {"
        #include <map>
        struct Kept { int k; };
        namespace { inline int Kept(int a) { return a; } }
        inline int count(const std::map<int, struct Kept>& m) { return static_cast<int>(m.size()); }
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! {
            generate!("count")
        },
        None,
        &["This names a specialization of a template with the argument struct Kept:"],
    );
}

/// A using-declaration which brings in only a function leaves an anonymous
/// namespace's class of that name to the elaborated name C++ finds it by.
#[test]
fn test_anonymous_namespace_class_beside_a_using_declaration_of_a_function_binds() {
    let hdr = indoc! {"
        namespace source { inline int A(int x) { return x; } }
        namespace n {
            namespace { struct A { int x; }; }
            using source::A;
            inline int read(const struct A& a) { return a.x; }
            inline struct A make(int x) { struct A a; a.x = x; return a; }
        }
    "};
    run_test(
        "",
        hdr,
        quote! {
            let a = ffi::n::make(c_int(4)).within_box();
            assert_eq!(ffi::n::read(&a), c_int(4));
        },
        &["n::read", "n::make"],
        &[],
    );
}

/// A hidden class of an anonymous namespace is named from inside that
/// namespace: at global scope, through two anonymous namespaces and in a
/// namespace an anonymous namespace declares.
#[test]
fn test_hidden_anonymous_namespace_classes_are_named_inside_their_namespace() {
    let hdr = indoc! {"
        namespace { struct G { int g; }; }
        enum GlobalE { G };
        inline int read_g(const struct G& g) { return g.g; }
        namespace w {
            namespace { namespace { struct H { int h; }; } }
            inline int H(int a) { return a; }
            inline int read_h(const struct H& h) { return h.h; }
        }
        namespace v {
            namespace { namespace m { struct K { int k; }; enum E { K }; } }
            inline int read_k(const struct m::K& k) { return k.k; }
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::read_g(&ffi::G { g: 1 }), c_int(1));
            assert_eq!(ffi::w::read_h(&ffi::w::H { h: 2 }), c_int(2));
            assert_eq!(ffi::v::read_k(&ffi::v::m::K { k: 3 }), c_int(3));
        },
        quote! {
            generate!("read_g")
            generate_pod!("G")
            generate!("w::read_h")
            generate_pod!("w::H")
            generate!("v::read_k")
            generate_pod!("v::m::K")
        },
        None,
        Some(Box::new(CppMatcher::new(
            &[
                "namespace { typedef struct G G_autocxx_unshadowed; }",
                "namespace w { namespace { namespace { typedef struct H H_autocxx_unshadowed; } } }",
                "namespace v { namespace { namespace m { typedef struct K K_autocxx_unshadowed; } } }",
            ],
            &[],
        ))),
        None,
    );
}

/// A class of an `extern "C"` block whose name a function of the enclosing
/// namespace hides binds through its elaborated name.
#[test]
fn test_class_in_a_linkage_specification_hidden_by_a_function_binds() {
    let hdr = indoc! {"
        namespace n {
            extern \"C\" { struct A { int x; }; }
            inline int A(int x) { return x; }
            inline int read(const struct A& a) { return a.x; }
            inline struct A make(int x) { struct A a; a.x = x; return a; }
        }
    "};
    run_test(
        "",
        hdr,
        quote! {
            let a = ffi::n::make(c_int(6)).within_box();
            assert_eq!(ffi::n::read(&a), c_int(6));
        },
        &["n::read", "n::make"],
        &[],
    );
}

/// A member class whose name a data member, a member function or an
/// enumerator of its class hides binds through its elaborated name.
#[test]
fn test_member_classes_hidden_by_members_bind() {
    let hdr = indoc! {"
        struct ByField { struct Node { int f; }; int Node; };
        struct ByMethod { struct Node { int m; }; int Node() const { return 0; } };
        struct ByEnum { enum { Node }; struct Node { int e; }; };
        inline struct ByField::Node make_field(int v) { struct ByField::Node n; n.f = v; return n; }
        inline int read_field(const struct ByField::Node& n) { return n.f; }
        inline struct ByMethod::Node make_method(int v) { struct ByMethod::Node n; n.m = v; return n; }
        inline int read_method(const struct ByMethod::Node* n) { return n->m; }
        inline struct ByEnum::Node make_enum(int v) { struct ByEnum::Node n; n.e = v; return n; }
        inline int read_enum(struct ByEnum::Node& n) { return n.e; }
    "};
    run_test(
        "",
        hdr,
        quote! {
            let field = ffi::make_field(c_int(1)).within_box();
            assert_eq!(ffi::read_field(&field), c_int(1));
            let method = ffi::make_method(c_int(2)).within_box();
            assert_eq!(unsafe { ffi::read_method(&*method) }, c_int(2));
            let mut by_enum = ffi::make_enum(c_int(3)).within_box();
            assert_eq!(ffi::read_enum(by_enum.as_mut()), c_int(3));
        },
        &[
            "make_field",
            "read_field",
            "make_method",
            "read_method",
            "make_enum",
            "read_enum",
        ],
        &[],
    );
}

/// An instantiation of a class template whose member class a data member, a
/// member function or an enumerator of the template hides binds, whether a
/// signature or an alias names it.
#[test]
fn test_instantiations_with_member_classes_hidden_by_members_bind() {
    let hdr = indoc! {"
        template <typename T> struct ByField { struct Node { T f; }; struct Node first; T Node; };
        template <typename T> struct ByMethod { struct Node { T m; }; struct Node first; T Node() const { return first.m; } };
        template <typename T> struct ByEnum { enum { Node }; struct Node { T e; }; struct Node first; };
        typedef ByEnum<int> EnumInt;
        inline ByField<int> make_field(int v) { ByField<int> b; b.first.f = v; b.Node = v + 1; return b; }
        inline int read_field(const ByField<int>& b) { return b.first.f * 10 + b.Node; }
        inline ByMethod<int> make_method(int v) { ByMethod<int> b; b.first.m = v; return b; }
        inline int read_method(const ByMethod<int>& b) { return b.Node(); }
        inline EnumInt make_enum(int v) { EnumInt b; b.first.e = v; return b; }
        inline int read_enum(const EnumInt& b) { return b.first.e + b.Node; }
    "};
    run_test(
        "",
        hdr,
        quote! {
            let field = ffi::make_field(c_int(1));
            assert_eq!(ffi::read_field(&field), c_int(12));
            let method = ffi::make_method(c_int(2));
            assert_eq!(ffi::read_method(&method), c_int(2));
            let by_enum = ffi::make_enum(c_int(3));
            assert_eq!(ffi::read_enum(&by_enum), c_int(3));
        },
        &[
            "make_field",
            "read_field",
            "make_method",
            "read_method",
            "make_enum",
            "read_enum",
            "EnumInt",
        ],
        &[],
    );
}

/// The same member classes named in a signature are refused as any member
/// class of an instantiation is. Each has its own name: bindgen names a
/// member class of an instantiation by its member name alone.
#[test]
fn test_member_classes_of_instantiations_hidden_by_members_are_refused() {
    let hdr = indoc! {"
        template <typename T> struct ByField { struct FieldNode { T f; }; T FieldNode; };
        template <typename T> struct ByMethod { struct MethodNode { T m; }; T MethodNode() const { return T(); } };
        template <typename T> struct ByEnum { enum { EnumNode }; struct EnumNode { T e; }; };
        inline int read_field(const struct ByField<int>::FieldNode& n) { return n.f; }
        inline int read_method(const struct ByMethod<int>::MethodNode& n) { return n.m; }
        inline int read_enum(const struct ByEnum<int>::EnumNode& n) { return n.e; }
        inline int other() { return 7; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::other(), c_int(7));
        },
        quote! {
            generate_all!()
        },
        None,
        Some(make_checks(vec![
            make_string_finder(
                ["FieldNode", "MethodNode", "EnumNode"]
                    .iter()
                    .map(|node| {
                        format!(
                            "{node} could not be generated because: This class is declared in a class template instantiation"
                        )
                    })
                    .collect(),
            ),
            make_error_finder("read_field"),
            make_error_finder("read_method"),
            make_error_finder("read_enum"),
        ])),
        None,
    );
}

/// Named through an alias, each is an opaque type which C++ functions pass
/// by reference.
#[test]
fn test_member_classes_of_instantiations_hidden_by_members_bind_through_aliases() {
    let hdr = indoc! {"
        template <typename T> struct ByField { struct FieldNode { T f; }; T FieldNode; };
        template <typename T> struct ByMethod { struct MethodNode { T m; }; T MethodNode() const { return T(); } };
        template <typename T> struct ByEnum { enum { EnumNode }; struct EnumNode { T e; }; };
        typedef struct ByField<int>::FieldNode FieldNodeInt;
        typedef struct ByMethod<int>::MethodNode MethodNodeInt;
        typedef struct ByEnum<int>::EnumNode EnumNodeInt;
        inline const FieldNodeInt& field_node() { static FieldNodeInt n{1}; return n; }
        inline const MethodNodeInt& method_node() { static MethodNodeInt n{2}; return n; }
        inline const EnumNodeInt& enum_node() { static EnumNodeInt n{3}; return n; }
        inline int read_field(const FieldNodeInt& n) { return n.f; }
        inline int read_method(const MethodNodeInt& n) { return n.m; }
        inline int read_enum(const EnumNodeInt& n) { return n.e; }
    "};
    run_test(
        "",
        hdr,
        quote! {
            fn opaque<T: autocxx::cxx::ExternType<Kind = autocxx::cxx::kind::Opaque>>() {}
            opaque::<ffi::FieldNodeInt>();
            opaque::<ffi::MethodNodeInt>();
            opaque::<ffi::EnumNodeInt>();
            assert_eq!(ffi::read_field(unsafe { ffi::field_node() }), c_int(1));
            assert_eq!(ffi::read_method(unsafe { ffi::method_node() }), c_int(2));
            assert_eq!(ffi::read_enum(unsafe { ffi::enum_node() }), c_int(3));
        },
        &[
            "field_node",
            "method_node",
            "enum_node",
            "read_field",
            "read_method",
            "read_enum",
        ],
        &[],
    );
}

/// An alias an anonymous namespace declares for the scope's own type of the
/// same name names that type: the type binds.
#[test]
fn test_anonymous_namespace_alias_of_the_scopes_own_name_binds() {
    let hdr = indoc! {"
        enum class E { X = 1, Y = 2 };
        namespace { using E = ::E; }
        inline int x(E e) { return static_cast<int>(e); }
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::x(ffi::E::Y), c_int(2));
        },
        &["x", "E"],
        &[],
    );
}

/// `n::stat` finds the class `n` declares, so a function of that name an
/// anonymous namespace inside `n` declares is not bound, and the class says
/// so.
#[test]
fn test_anonymous_namespace_function_hidden_by_a_class_of_the_scope_is_noted_on_the_class() {
    let hdr = indoc! {"
        namespace n {
            struct stat { int v = 3; };
            namespace { inline int stat() { return 7; } }
            inline int get(const n::stat& s) { return s.v; }
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::n::get(&ffi::n::stat::new().within_unique_ptr()), c_int(3));
        },
        quote! {
            generate_ns!("n")
        },
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "An anonymous namespace of this scope declares the same name, `n::(anonymous namespace)::stat`".to_string(),
            ]),
            make_string_absence_finder(vec!["stat_autocxx_hidden".to_string()]),
        ])),
        None,
    );
}

/// A type declared in an anonymous namespace is a different type in each
/// C++ file, so another bridge's binding of it cannot be imported.
#[test]
fn test_extern_cpp_type_of_an_anonymous_namespace_type_is_refused() {
    let hdr = indoc! {"
        namespace { struct Token { int t; }; }
        inline int other() { return 1; }
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! {
            generate!("other")
            extern_cpp_type!("Token", crate::Token)
        },
        None,
        &["extern_cpp_type! names Token, which a header of this include_cpp! block declares in an anonymous namespace"],
    );
}

/// `extern_cpp_type!` of a specialization of an anonymous namespace template
/// is refused.
#[test]
fn test_extern_cpp_type_of_an_anonymous_namespace_template_is_refused() {
    let hdr = indoc! {"
        namespace { template <typename T> struct Token { T t; }; }
        inline int read(const Token<int>& token) { return token.t; }
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! {
            generate!("read")
            extern_cpp_type!("Token<int>", crate::TokenInt)
        },
        None,
        &["extern_cpp_type! names Token, which a header of this include_cpp! block declares in an anonymous namespace"],
    );
}

/// The same for a specialization with an argument declared there.
#[test]
fn test_extern_cpp_type_with_an_anonymous_namespace_argument_is_refused() {
    let hdr = indoc! {"
        namespace n { template <typename T> struct Holder { T t; }; }
        namespace { struct Arg { int a; }; }
        inline int read(const n::Holder<Arg>& holder) { return holder.t.a; }
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! {
            generate!("read")
            extern_cpp_type!("n::Holder<Arg>", crate::HolderArg)
        },
        None,
        &["extern_cpp_type! names Arg, which a header of this include_cpp! block declares in an anonymous namespace"],
    );
}

/// A class an anonymous namespace declares by a Rust keyword is compared with
/// the enclosing namespace's names by its C++ name: beside a class named
/// like its Rust identifier it is refused for its name alone.
#[test]
fn test_anonymous_namespace_class_named_by_a_rust_keyword_is_not_hidden() {
    let hdr = indoc! {"
        namespace n {
            struct type_ { int unused; };
            namespace { struct type { int x; }; }
            inline int read(const type& a) { return a.x; }
        }
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! {
            generate!("n::read")
        },
        None,
        &["The item name 'type' is a reserved word in Rust."],
    );
}

/// A class an anonymous namespace declares by the Rust identifier of a
/// class of the enclosing namespace named by a keyword binds.
#[test]
fn test_anonymous_namespace_class_named_like_an_escaped_keyword_binds() {
    let hdr = indoc! {"
        namespace n {
            struct type { int unused; };
            namespace { struct type_ { int x; }; }
            inline int read(const type_& a) { return a.x; }
            inline type_ make(int x) { type_ a; a.x = x; return a; }
        }
    "};
    run_test(
        "",
        hdr,
        quote! {
            let a = ffi::n::make(c_int(3)).within_box();
            assert_eq!(ffi::n::read(&a), c_int(3));
        },
        &["n::read", "n::make"],
        &[],
    );
}

/// `extern_cpp_type!` of a class of a namespace whose anonymous namespace
/// declares a class of the same name imports the namespace's own class,
/// which C++ finds by that name.
#[test]
fn test_extern_cpp_type_of_a_class_hiding_an_anonymous_namespace_class_binds() {
    let hdr = indoc! {"
        namespace n {
            struct Token { int x; };
            namespace { struct Token { double y; }; }
            inline int read(const n::Token& t) { return t.x; }
            inline n::Token make(int x) { n::Token t; t.x = x; return t; }
        }
    "};
    let hexathorpe = syn::Token![#](proc_macro2::Span::call_site());
    let rs = quote! {
        pub mod base {
            autocxx::include_cpp! {
                #hexathorpe include "input.h"
                name!(ffi2)
                safety!(unsafe_ffi)
                generate!("n::make")
            }
            pub use ffi2::*;
        }
        pub mod dependent {
            autocxx::include_cpp! {
                #hexathorpe include "input.h"
                safety!(unsafe_ffi)
                generate!("n::read")
                extern_cpp_type!("n::Token", crate::base::n::Token)
            }
            pub use ffi::*;
        }
        fn main() {
            use autocxx::prelude::*;
            let t = base::n::make(c_int(5)).within_box();
            assert_eq!(dependent::n::read(&t), c_int(5));
        }
    };
    autocxx_integration_tests::do_run_test_manual("", hdr, rs, None, None)
        .expect("the namespace's own class imports");
}

/// A name an anonymous namespace and one nested in it both declare is
/// refused in both with that reason.
#[test]
fn test_name_nested_anonymous_namespaces_declare_is_refused() {
    let hdr = indoc! {"
        namespace n {
            namespace {
                struct T { int a; };
                namespace { struct T { int b; }; }
            }
            inline int other() { return 5; }
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::n::other(), c_int(5));
        },
        quote! {
            generate_ns!("n")
        },
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "Anonymous namespaces hoisted into this scope declare this name more than once: `n::(anonymous namespace)::T`, `n::(anonymous namespace)::(anonymous namespace)::T`."
                    .to_string(),
            ]),
        ])),
        None,
    );
}
