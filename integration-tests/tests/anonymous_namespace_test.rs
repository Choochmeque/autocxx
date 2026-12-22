// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! What a header declares in an anonymous namespace.

use crate::code_checkers::{make_error_finder, make_string_finder};
use autocxx_integration_tests::{run_test, run_test_ex};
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
