// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Calls which leave out trailing arguments C++ declares defaults for.

use crate::code_checkers::{
    make_checks, make_error_finder, make_string_absence_finder, make_string_finder,
};
use autocxx_integration_tests::{
    directives_from_lists, do_run_test_manual, make_msvc_warning_scope, run_test, run_test_ex,
    run_test_expect_fail_with_error_ex,
};
use indoc::indoc;
use proc_macro2::Span;
use quote::quote;
use syn::Token;

/// The text a withheld form's note gives where another declaration of the
/// name may be selected instead.
const MAY_NOT_SELECT: &str = "may not select";

#[test]
fn test_omit_default_arguments_of_a_free_function() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <string>
        inline std::string describe(int32_t a, int32_t b = 2, const std::string& s = std::string(\"x\")) {
            return std::to_string(a) + \":\" + std::to_string(b) + \":\" + s;
        }
    "};
    let rs = quote! {
        assert_eq!(ffi::describe_omit2(1).to_str().expect("utf-8"), "1:2:x");
        assert_eq!(ffi::describe_omit1(1, 5).to_str().expect("utf-8"), "1:5:x");
        cxx::let_cxx_string!(s = "y");
        assert_eq!(ffi::describe(1, 5, &s).to_str().expect("utf-8"), "1:5:y");
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["describe"], &[], None),
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "`describe` without its last 2 arguments, for which C++ supplies the defaults it declares: `b`, `s`.".to_string(),
        ])])),
        None,
    );
}

#[test]
fn test_omit_each_count_of_three_default_arguments() {
    let hdr = indoc! {"
        #include <cstdint>
        inline int32_t tally(int32_t a = 1, int32_t b = 10, int32_t c = 100) { return a + b + c; }
    "};
    let rs = quote! {
        assert_eq!(ffi::tally_omit3(), 111);
        assert_eq!(ffi::tally_omit2(2), 112);
        assert_eq!(ffi::tally_omit1(2, 20), 122);
        assert_eq!(ffi::tally(2, 20, 200), 222);
    };
    run_test("", hdr, rs, &["tally"], &[]);
}

#[test]
fn test_omit_default_arguments_of_methods() {
    let hdr = indoc! {"
        #include <cstdint>
        class Meter {
        public:
            Meter() : base(0) {}
            int32_t read(int32_t scale = 2) const { return base * scale + scale; }
            void bump(int32_t by = 3) { base += by; }
            int32_t lvalue_only(int32_t add = 4) & { return base + add; }
            static int32_t twice(int32_t v = 21) { return v * 2; }
        private:
            int32_t base;
        };
    "};
    let rs = quote! {
        let mut m = ffi::Meter::new().within_unique_ptr();
        m.pin_mut().bump_omit1();
        assert_eq!(m.read_omit1(), 8);
        assert_eq!(m.read(3), 12);
        assert_eq!(m.pin_mut().lvalue_only_omit1(), 7);
        assert_eq!(ffi::Meter::twice_omit1(), 42);
        assert_eq!(ffi::Meter::twice(2), 4);
    };
    run_test("", hdr, rs, &["Meter"], &[]);
}

/// Declared copy and move constructors take a `Kept`, which a construction
/// from an integer reaches only through a conversion, so they leave the
/// shorter form of `Kept`'s other constructor alone.
#[test]
fn test_omit_default_arguments_of_a_constructor() {
    let hdr = indoc! {"
        #include <cstdint>
        class Widget {
        public:
            Widget(int32_t a, int32_t b = 5) : total(a + b) {}
            int32_t sum() const { return total; }
        private:
            int32_t total;
        };
        class Kept {
        public:
            Kept(int32_t a, int32_t b = 5) : total(a + b) {}
            Kept(const Kept& other) : total(other.total) {}
            Kept(Kept&& other) : total(other.total) {}
            int32_t sum() const { return total; }
        private:
            int32_t total;
        };
    "};
    let rs = quote! {
        assert_eq!(ffi::Widget::new_omit1(1).within_unique_ptr().sum(), 6);
        assert_eq!(ffi::Widget::new_omit1(2).within_box().sum(), 7);
        assert_eq!(ffi::Widget::new(1, 2).within_unique_ptr().sum(), 3);
        assert_eq!(ffi::Kept::new_omit1(1).within_unique_ptr().sum(), 6);
    };
    run_test("", hdr, rs, &["Widget", "Kept"], &[]);
}

/// `Both()` beside `Both(int32_t = 3)`: a construction passing nothing
/// matches both, so neither the default constructor nor the shorter form of
/// the other is generated.
#[test]
fn test_omit_default_arguments_beside_a_default_constructor() {
    let hdr = indoc! {"
        #include <cstdint>
        class Both {
        public:
            Both() : v(1) {}
            Both(int32_t a = 3) : v(a) {}
            int32_t get() const { return v; }
        private:
            int32_t v;
        };
    "};
    let rs = quote! {
        assert_eq!(ffi::Both::new1(7).within_unique_ptr().get(), 7);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["Both"], &[], None),
        // C4520, multiple default constructors, is what this test declares.
        make_msvc_warning_scope(&[4520]),
        Some(make_checks(vec![make_string_finder(vec![
            "new1_omit1".to_string(),
            MAY_NOT_SELECT.to_string(),
        ])])),
        None,
    );
}

/// The defaults of a virtual function are those of the class the call is
/// made through, whichever override it reaches.
#[test]
fn test_omit_default_arguments_of_a_virtual_function() {
    let hdr = indoc! {"
        #include <cstdint>
        class Shape {
        public:
            Shape() {}
            virtual ~Shape() {}
            virtual int32_t scaled(int32_t by = 1) const { return by; }
            virtual int32_t blend(int32_t a = 1, int32_t b = 2) const { return a + b; }
        };
        class Square : public Shape {
        public:
            Square() {}
            int32_t scaled(int32_t by = 2) const override { return by * 100; }
        };
    "};
    let rs = quote! {
        let square = ffi::Square::new().within_unique_ptr();
        assert_eq!(square.scaled_omit1(), 200);
        let shape: &ffi::Shape = AsRef::<ffi::Shape>::as_ref(&*square);
        assert_eq!(shape.scaled_omit1(), 100);
        assert_eq!(shape.blend_omit2(), 3);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["Shape", "Square"], &[], None),
        None,
        Some(make_string_finder(vec![
            "The default is the one `Shape` declares".to_string(),
            "The defaults are the ones `Shape` declares".to_string(),
        ])),
        None,
    );
}

#[test]
fn test_omit_default_arguments_of_a_throwing_function() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <stdexcept>
        inline int32_t risky(int32_t a, int32_t b = 1) {
            if (a < 0) {
                throw std::runtime_error(\"negative\");
            }
            return a + b;
        }
    "};
    let rs = quote! {
        assert!(ffi::risky_omit1(-1).is_err());
        assert!(matches!(ffi::risky_omit1(2), Ok(3)));
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            generate!("risky")
            throws!("risky")
        },
        None,
        None,
        None,
    );
}

/// Defaults which are temporaries, move-only values, statics and calls,
/// each evaluated by C++ at the call.
#[test]
fn test_omit_default_arguments_of_every_kind_of_value() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <memory>
        class MoveOnly {
        public:
            explicit MoveOnly(int32_t v) : value(v) {}
            MoveOnly(MoveOnly&&) = default;
            MoveOnly(const MoveOnly&) = delete;
            int32_t get() const { return value; }
        private:
            int32_t value;
        };
        struct Limits {
            static const int32_t kDefault = 9;
        };
        inline int32_t next_count() {
            static int32_t n = 0;
            return ++n;
        }
        inline int32_t consume(int32_t a, MoveOnly m = MoveOnly(5)) { return a + m.get(); }
        inline int32_t owned(int32_t a, std::unique_ptr<int32_t> p = std::make_unique<int32_t>(6)) { return a + *p; }
        inline int32_t limited(int32_t a = Limits::kDefault) { return a; }
        inline int32_t counted(int32_t a = next_count()) { return a; }
    "};
    let rs = quote! {
        assert_eq!(ffi::consume_omit1(1), 6);
        assert_eq!(ffi::owned_omit1(1), 7);
        assert_eq!(ffi::limited_omit1(), 9);
        assert_eq!(ffi::counted_omit1(), 1);
        assert_eq!(ffi::counted_omit1(), 2);
    };
    run_test(
        "",
        hdr,
        rs,
        &["MoveOnly", "consume", "owned", "limited", "counted"],
        &[],
    );
}

/// A default which a later declaration adds is one C++ supplies all the same.
#[test]
fn test_omit_default_argument_added_by_a_redeclaration() {
    let hdr = indoc! {"
        #include <cstdint>
        inline int32_t later(int32_t a, int32_t b);
        inline int32_t later(int32_t a, int32_t b = 7);
        inline int32_t later(int32_t a, int32_t b) { return a + b; }
    "};
    let rs = quote! {
        assert_eq!(ffi::later_omit1(1), 8);
    };
    run_test("", hdr, rs, &["later"], &[]);
}

/// `pick(int32_t)` beside `pick(int32_t, int32_t = 2)`: a call passing one
/// argument matches both, so the shorter form is withheld and both
/// declarations stay callable with every argument.
#[test]
fn test_omit_default_arguments_beside_a_shorter_overload() {
    let hdr = indoc! {"
        #include <cstdint>
        inline int32_t pick(int32_t a) { return a; }
        inline int32_t pick(int32_t a, int32_t b = 2) { return a * b + 1000; }
    "};
    let rs = quote! {
        assert_eq!(ffi::pick(3), 3);
        assert_eq!(ffi::pick1(3, 4), 1012);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["pick"], &[], None),
        None,
        Some(make_checks(vec![
            make_error_finder("pick1_omit1"),
            make_string_finder(vec![MAY_NOT_SELECT.to_string()]),
        ])),
        None,
    );
}

/// Overloads whose defaults reach arities no other overload accepts each keep
/// those forms; two overloads which both accept one argument lose theirs.
#[test]
fn test_omit_default_arguments_of_overloads() {
    let hdr = indoc! {"
        #include <cstdint>
        inline int32_t spread(int32_t a, int32_t b = 1) { return a + b; }
        inline int32_t spread(int32_t a, int32_t b, int32_t c, int32_t d = 4) { return a + b + c + d + 100; }
        inline int32_t blend(int32_t a, int32_t b = 1) { return a + b; }
        inline int32_t blend(int32_t a, double c = 2.0) { return a + static_cast<int32_t>(c) + 100; }
    "};
    let rs = quote! {
        assert_eq!(ffi::spread_omit1(5), 6);
        assert_eq!(ffi::spread1_omit1(1, 2, 3), 110);
        assert_eq!(ffi::blend(1, 2), 3);
        assert_eq!(ffi::blend1(1, 2.0), 103);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["spread", "blend"], &[], None),
        None,
        Some(make_checks(vec![
            make_error_finder("blend_omit1"),
            make_error_finder("blend1_omit1"),
        ])),
        None,
    );
}

/// A C++ function already named like a shorter form keeps its name, and the
/// form is withheld with a note on the function it would have shortened.
#[test]
fn test_omit_default_arguments_beside_a_function_of_the_same_name() {
    let hdr = indoc! {"
        #include <cstdint>
        inline int32_t clash(int32_t a, int32_t b = 2) { return a + b; }
        inline int32_t clash_omit1(int32_t a) { return a * 1000; }
    "};
    let rs = quote! {
        assert_eq!(ffi::clash_omit1(3), 3000);
        assert_eq!(ffi::clash(3, 4), 7);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["clash", "clash_omit1"], &[], None),
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "another binding already has that name".to_string(),
        ])])),
        None,
    );
}

#[test]
fn test_omit_default_arguments_in_a_namespace() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace outer {
            inline int32_t nsf(int32_t a = 3) { return a; }
            class InNs {
            public:
                InNs(int32_t v = 4) : val(v) {}
                int32_t get() const { return val; }
                class Core {
                public:
                    Core() {}
                    int32_t twice(int32_t v = 6) const { return v * 2; }
                };
            private:
                int32_t val;
            };
        }
    "};
    let rs = quote! {
        assert_eq!(ffi::outer::nsf_omit1(), 3);
        assert_eq!(ffi::outer::InNs::new_omit1().within_unique_ptr().get(), 4);
        assert_eq!(ffi::outer::InNs_Core::new().within_unique_ptr().twice_omit1(), 12);
    };
    run_test(
        "",
        hdr,
        rs,
        &["outer::nsf", "outer::InNs", "outer::InNs_Core"],
        &[],
    );
}

#[test]
fn test_omit_default_arguments_of_a_call_operator() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Adder {
            int32_t operator()(int32_t a, int32_t b = 5) const { return a + b; }
        };
    "};
    let rs = quote! {
        let adder = ffi::Adder::new().within_unique_ptr();
        assert_eq!(adder.call_omit1(1), 6);
        assert_eq!(adder.call(1, 2), 3);
    };
    run_test("", hdr, rs, &["Adder"], &[]);
}

/// A `returns_borrow_from!` directive naming a parameter the shorter form
/// leaves out withholds that form; one naming a parameter it keeps does not.
#[test]
fn test_omit_default_arguments_with_a_borrow_directive() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Item {
            int32_t v;
        };
        inline const Item& fallback() {
            static const Item item{7};
            return item;
        }
        inline const Item& choose(const Item& a, const Item& b = fallback()) { return a.v > b.v ? a : b; }
        inline const Item& first(const Item& a, const Item& b = fallback()) { return a.v > b.v ? a : a; }
    "};
    let rs = quote! {
        let item = ffi::Item { v: 3 };
        assert_eq!(ffi::first_omit1(&item).v, 3);
        assert_eq!(ffi::choose(&item, &item).v, 3);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            generate_pod!("Item")
            generate!("choose")
            generate!("first")
            returns_borrow_from!("choose", "b")
            returns_borrow_from!("first", "a")
        },
        None,
        Some(make_checks(vec![
            make_error_finder("choose_omit1"),
            make_string_finder(vec!["names the parameter b".to_string()]),
        ])),
        None,
    );
}

/// A function template of the name may be selected by a call passing fewer
/// arguments, and autocxx cannot see its parameters.
#[test]
fn test_omit_default_arguments_beside_a_function_template() {
    let hdr = indoc! {"
        #include <cstdint>
        template <typename T> int32_t tmpl(T) { return 1; }
        inline int32_t tmpl(int32_t a, int32_t b = 2) { return a + b; }
    "};
    let rs = quote! {
        assert_eq!(ffi::tmpl(1, 2), 3);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["tmpl"], &[], None),
        None,
        Some(make_checks(vec![
            make_error_finder("tmpl_omit1"),
            make_string_finder(vec![MAY_NOT_SELECT.to_string()]),
        ])),
        None,
    );
}

/// A using-declaration brings members of a base into the set a call on the
/// deriving class chooses from.
#[test]
fn test_omit_default_arguments_beside_a_using_declaration() {
    let hdr = indoc! {"
        #include <cstdint>
        class Base {
        public:
            Base() {}
            int32_t m(int32_t a) const { return a; }
        };
        class Derived : public Base {
        public:
            Derived() {}
            using Base::m;
            int32_t m(int32_t a, int32_t b = 1) const { return a + b; }
        };
    "};
    let rs = quote! {
        let d = ffi::Derived::new().within_unique_ptr();
        assert_eq!(d.m(1, 2), 3);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["Derived"], &[], None),
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "m_omit1".to_string(),
            MAY_NOT_SELECT.to_string(),
        ])])),
        None,
    );
}

/// A form is unsafe for what it passes, as any function is: one leaving out
/// every raw pointer is safe, one keeping a raw pointer is not.
#[test]
fn test_omit_default_arguments_unsafety_of_their_own() {
    let hdr = indoc! {"
        #include <cstdint>
        inline int32_t peek(const int32_t* p = nullptr) { return p ? *p : -1; }
        inline int32_t poke(const int32_t* p, int32_t add = 1) { return *p + add; }
        class Path {
        public:
            Path(const char* s = nullptr, int32_t n = 0) : len(s ? n : -1) {}
            int32_t get() const { return len; }
        private:
            int32_t len;
        };
    "};
    let rs = quote! {
        assert_eq!(ffi::peek_omit1(), -1);
        let value = 4;
        assert_eq!(unsafe { ffi::poke_omit1(&value) }, 5);
        assert_eq!(ffi::Path::new_omit2().within_unique_ptr().get(), -1);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["peek", "poke", "Path"], &[], None),
        None,
        Some(make_checks(vec![
            make_string_finder(vec!["unsafe fn poke_omit1".to_string()]),
            make_string_absence_finder(vec!["unsafe fn peek_omit1".to_string()]),
        ])),
        None,
    );
}

/// Without a `safety!` directive every form is unsafe, as every function is.
#[test]
fn test_omit_default_arguments_unsafe_policy() {
    let hdr = indoc! {"
        #include <cstdint>
        inline int32_t peek(const int32_t* p = nullptr) { return p ? *p : -1; }
    "};
    let hexathorpe = Token![#](Span::call_site());
    let rs = quote! {
        use autocxx::prelude::*;
        include_cpp!(
            #hexathorpe include "input.h"
            generate!("peek")
        );
        fn main() {
            assert_eq!(unsafe { ffi::peek_omit1() }, -1);
        }
    };
    do_run_test_manual(
        "",
        hdr,
        rs,
        None,
        Some(make_string_finder(vec!["unsafe fn peek_omit1".to_string()])),
    )
    .expect("builds and runs");
}

/// A namespace is a module, so a withheld form's stub does not take its name.
#[test]
fn test_omit_default_arguments_beside_a_namespace_of_the_same_name() {
    let hdr = indoc! {"
        #include <cstdint>
        inline int32_t nsclash(int32_t a, int32_t b = 2) { return a + b; }
        inline int32_t nsclash(int32_t a) { return a; }
        namespace nsclash_omit1 {
            struct S {
                int32_t value;
            };
        }
    "};
    let rs = quote! {
        assert_eq!(ffi::nsclash(1, 2), 3);
        assert_eq!(ffi::nsclash_omit1::S { value: 4 }.value, 4);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            generate!("nsclash")
            generate_pod!("nsclash_omit1::S")
        },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "another binding already has that name".to_string(),
        ])])),
        None,
    );
}

/// A constructor template may be selected by a construction passing fewer
/// arguments, and autocxx cannot see its parameters.
#[test]
fn test_omit_default_arguments_beside_a_constructor_template() {
    let hdr = indoc! {"
        #include <cstdint>
        class Tpl {
        public:
            template <typename T> Tpl(T a, T b, T c) : v(static_cast<int32_t>(a + b + c)) {}
            Tpl(int32_t a, int32_t b = 1) : v(a + b) {}
            int32_t get() const { return v; }
        private:
            int32_t v;
        };
    "};
    let rs = quote! {
        assert_eq!(ffi::Tpl::new(1, 2).within_unique_ptr().get(), 3);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["Tpl"], &[], None),
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "new_omit1".to_string(),
            "knows too little".to_string(),
        ])])),
        None,
    );
}

/// A parameter C++ leaves unnamed is named in notes and doc comments as it
/// reaches Rust.
#[test]
fn test_omit_default_arguments_of_unnamed_parameters() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Item {
            int32_t v;
        };
        inline const Item& fallback() {
            static const Item item{7};
            return item;
        }
        inline const Item& second(const Item& a, const Item& = fallback()) { return a; }
        inline int32_t unnamed(int32_t a, int32_t = 3) { return a; }
    "};
    let rs = quote! {
        let item = ffi::Item { v: 3 };
        assert_eq!(ffi::second(&item, &item).v, 3);
        assert_eq!(ffi::unnamed_omit1(5), 5);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            generate_pod!("Item")
            generate!("second")
            generate!("unnamed")
            returns_borrow_from!("second", "#1")
        },
        None,
        Some(make_checks(vec![
            make_error_finder("second_omit1"),
            make_string_finder(vec![
                "names the parameter arg1".to_string(),
                "C++ supplies the default it declares: `arg1`".to_string(),
            ]),
        ])),
        None,
    );
}

/// The item a method's note is filed under is renamed where a C++ item
/// already has that name; the note's stub keeps the form's name.
#[test]
fn test_omit_default_arguments_note_beside_an_item_of_its_name() {
    let hdr = indoc! {"
        #include <cstdint>
        class Base {
        public:
            Base() {}
            int32_t m(int32_t a) const { return a; }
        };
        class Derived : public Base {
        public:
            Derived() {}
            using Base::m;
            int32_t m(int32_t a, int32_t b = 1) const { return a + b; }
        };
        inline int32_t Derived_m_omit1() { return 9; }
    "};
    let rs = quote! {
        assert_eq!(ffi::Derived_m_omit1(), 9);
        assert_eq!(ffi::Derived::new().within_unique_ptr().m(1, 2), 3);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["Derived", "Derived_m_omit1"], &[], None),
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "m_omit1".to_string(),
            MAY_NOT_SELECT.to_string(),
        ])])),
        None,
    );
}

/// A `callback!` directive goes with every form which keeps its callback and
/// context; a form leaving out both is bound without it, and one leaving out
/// only part of what the directive pairs is withheld.
#[test]
fn test_omit_default_arguments_with_a_callback_directive() {
    let hdr = indoc! {"
        #include <cstdint>
        typedef void (*sink_t)(void* data, int32_t v);
        inline int32_t add_sink(sink_t cb, void* data = nullptr) {
            cb(data, 1);
            return 1;
        }
        inline int32_t maybe_sink(int32_t v, sink_t cb = nullptr, void* data = nullptr) {
            if (cb) {
                cb(data, v);
            }
            return v;
        }
        inline int32_t sink_times(sink_t cb, void* data, int32_t times = 2) {
            for (int32_t i = 0; i < times; ++i) {
                cb(data, i);
            }
            return times;
        }
        class Source {
        public:
            Source(sink_t cb, void* data, int32_t start = 4) : n(start) { cb(data, start); }
            int32_t get() const { return n; }
        private:
            int32_t n;
        };
    "};
    let rs = quote! {
        let seen = ::std::cell::Cell::new(0);
        assert_eq!(ffi::add_sink(|v| seen.set(seen.get() + v)), 1);
        assert_eq!(seen.get(), 1);
        assert_eq!(ffi::maybe_sink(5, |v| seen.set(seen.get() + v)), 5);
        assert_eq!(seen.get(), 6);
        assert_eq!(ffi::maybe_sink_omit2(7), 7);
        assert_eq!(seen.get(), 6);
        assert_eq!(ffi::sink_times_omit1(|v| seen.set(seen.get() + 10 + v)), 2);
        assert_eq!(seen.get(), 27);
        let source = ffi::Source::new_omit1(|v| seen.set(seen.get() + v)).within_unique_ptr();
        assert_eq!(source.get(), 4);
        assert_eq!(seen.get(), 31);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            generate!("add_sink")
            generate!("maybe_sink")
            generate!("sink_times")
            generate!("Source")
            callback!("add_sink", scope = call)
            callback!("maybe_sink", scope = call, callback = "cb", context = "data")
            callback!("sink_times", scope = call)
            callback!("Source::Source", scope = call)
        },
        None,
        Some(make_checks(vec![
            make_error_finder("add_sink_omit1"),
            make_error_finder("maybe_sink_omit1"),
            make_string_finder(vec!["callback! directive".to_string()]),
        ])),
        None,
    );
}

/// `throws!` names the C++ function, which every form calls: each form of a
/// constructor and of a method designated so throws as the full one does.
#[test]
fn test_omit_default_arguments_of_throwing_members() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <stdexcept>
        class Risky {
        public:
            Risky(int32_t a, int32_t b = 1) : v(a + b) {
                if (a < 0) {
                    throw std::runtime_error(\"negative\");
                }
            }
            int32_t check(int32_t a, int32_t b = 1) const {
                if (a < 0) {
                    throw std::runtime_error(\"negative\");
                }
                return v + a + b;
            }
        private:
            int32_t v;
        };
    "};
    let rs = quote! {
        assert!(ffi::Risky::new_omit1(-1).try_within_unique_ptr().is_err());
        let risky = ffi::Risky::new_omit1(2)
            .try_within_unique_ptr()
            .expect("constructs");
        assert!(risky.check_omit1(-1).is_err());
        assert!(matches!(risky.check_omit1(1), Ok(5)));
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            generate!("Risky")
            throws!("Risky::Risky")
            throws!("Risky::check")
        },
        None,
        None,
        None,
    );
}

/// The C++ side of the forms which leave out a parameter autocxx cannot
/// bind: a pointer to a function returning a class by value.
const UNBINDABLE_DEFAULT_HDR: &str = indoc! {"
    #include <cstdint>
    class Label {
    public:
        Label() : v(0) {}
        Label(const Label& other) : v(other.v) {}
        ~Label() {}
        int32_t v;
    };
    typedef Label (*make_label_t)(int32_t);
    inline Label make_label(int32_t v) {
        Label label;
        label.v = v + 100;
        return label;
    }
    class Ring {
    public:
        Ring(make_label_t make = &make_label) : make_(make) {}
        int32_t apply(int32_t v) const { return make_(v).v; }
        static const Label& pick(const Label& a, make_label_t make = &make_label) {
            return make(0).v == a.v ? a : a;
        }
    private:
        make_label_t make_;
    };
    class Span {
    public:
        Span(int32_t base, make_label_t make = &make_label, int32_t extra = 3) : total(make(base).v + extra) {}
        int32_t get() const { return total; }
    private:
        int32_t total;
    };
    inline int32_t labelled(int32_t v, make_label_t make = &make_label) { return make(v).v; }
    inline int32_t labelled_more(int32_t v, make_label_t make = &make_label, int32_t extra = 3) {
        return make(v).v + extra;
    }
"};

/// A form leaving out every parameter autocxx cannot bind is generated
/// although the full function is not; one keeping such a parameter is not,
/// nor is one returning a reference, which no `returns_borrow_from!` could
/// be checked against on the full function.
#[test]
fn test_omit_default_arguments_leaving_out_an_unbindable_parameter() {
    let rs = quote! {
        assert_eq!(ffi::Ring::new_omit1().within_unique_ptr().apply(1), 101);
        assert_eq!(ffi::Span::new_omit2(1).within_unique_ptr().get(), 104);
        assert_eq!(ffi::labelled_omit1(2), 102);
        assert_eq!(ffi::labelled_more_omit2(2), 105);
    };
    run_test_ex(
        "",
        UNBINDABLE_DEFAULT_HDR,
        rs,
        directives_from_lists(&["Ring", "Span", "labelled", "labelled_more"], &[], None),
        None,
        Some(make_checks(vec![
            make_error_finder("labelled"),
            make_error_finder("labelled_more"),
            make_string_absence_finder(vec![
                "labelled_more_omit1".to_string(),
                "Span_new_omit1".to_string(),
                "pick_omit1".to_string(),
            ]),
        ])),
        None,
    );
}

/// The C++ side of the overloads a call leaving out arguments may or may not
/// reach. Each function says which declaration ran.
const OVERLOADS_BY_TYPE_HDR: &str = indoc! {"
    #include <cstdint>
    struct Name {
        int32_t id;
    };
    class Tok {
    public:
        Tok(int32_t c, bool flag = false) : which(flag ? 11 : 1), value(c) {}
        Tok(const Name& n, bool flag = false) : which(flag ? 12 : 2), value(n.id) {}
        int32_t kind() const { return which; }
        int32_t get() const { return value; }
        int32_t at(int32_t i, int32_t step = 1) const { return 100 + i * step; }
        int32_t at(const Name& n, int32_t step = 2) const { return 200 + n.id * step; }
    private:
        int32_t which;
        int32_t value;
    };
    inline int32_t route(int32_t v, int32_t step = 2) { return 1000 + v * step; }
    inline int32_t route(const Name& n, int32_t step = 3) { return 2000 + n.id * step; }
    inline int32_t route(double d, int32_t extra = 0, int32_t step = 4) {
        return 3000 + static_cast<int32_t>(d) * step + extra;
    }
"};

/// Overloads which take different types where the forms stop are each
/// reached by their own forms, as a call written in C++ with those arguments
/// selects them by type.
#[test]
fn test_omit_default_arguments_beside_overloads_of_other_types() {
    let rs = quote! {
        let name = ffi::Name { id: 7 };
        let by_int = ffi::Tok::new_omit1(5).within_unique_ptr();
        assert_eq!(by_int.kind(), 1);
        assert_eq!(by_int.get(), 5);
        let by_name = ffi::Tok::new1_omit1(&name).within_unique_ptr();
        assert_eq!(by_name.kind(), 2);
        assert_eq!(by_name.get(), 7);
        assert_eq!(by_int.at_omit1(3), 103);
        assert_eq!(by_int.at1_omit1(&name), 214);
        assert_eq!(ffi::route_omit1(3), 1006);
        assert_eq!(ffi::route1_omit1(&name), 2021);
        assert_eq!(ffi::route2_omit2(2.0), 3008);
        assert_eq!(ffi::route2_omit1(2.0, 7), 3015);
    };
    run_test_ex(
        "",
        OVERLOADS_BY_TYPE_HDR,
        rs,
        quote! {
            generate_pod!("Name")
            generate!("Tok")
            generate!("route")
        },
        None,
        None,
        None,
    );
}

/// Overloads whose types a call leaving out arguments cannot tell apart:
/// the same type by value and by reference, by `const` and mutable
/// reference, integers of two spellings, and a declaration whose parameter
/// types are not all known. Each form is withheld; the full declarations
/// still run as they should.
#[test]
fn test_omit_default_arguments_beside_overloads_of_matching_types() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Name {
            int32_t id;
        };
        class Label {
        public:
            Label() : v(0) {}
            Label(const Label& other) : v(other.v) {}
            ~Label() {}
            int32_t v;
        };
        inline int32_t byval(Name n, int32_t step = 0) { return 1 + n.id + step; }
        inline int32_t byval(const Name& n, double step = 0.0) { return 2 + n.id + static_cast<int32_t>(step); }
        inline int32_t byref(const Name& n, int32_t step = 0) { return 1 + n.id + step; }
        inline int32_t byref(Name& n, double step = 0.0) { return 2 + n.id + static_cast<int32_t>(step); }
        inline int32_t width(int32_t v, bool flag = false) { return flag ? 0 : 1 + v; }
        inline int32_t width(int64_t v, bool flag = false) { return flag ? 0 : 2 + static_cast<int32_t>(v); }
        inline int32_t unknown(const Name& n, int32_t step = 0) { return 1 + n.id + step; }
        inline int32_t unknown(Label (*make)(int32_t)) { return make(0).v; }
        inline int32_t apart(int32_t a, const Name& n, int32_t step = 0) { return 1 + a + n.id + step; }
        inline int32_t apart(double a, Name& n, int32_t step = 0) { return 2 + static_cast<int32_t>(a) + n.id + step; }
        class Pair {
        public:
            Pair(const Name& n, int32_t step = 0) : which(1 + n.id + step) {}
            Pair(Name& n, double step = 0.0) : which(2 + n.id + static_cast<int32_t>(step)) {}
            int32_t get() const { return which; }
        private:
            int32_t which;
        };
        class InBase {
        public:
            InBase(int64_t v) : which(static_cast<int32_t>(v)) {}
            int32_t which;
        };
        class Inherits : public InBase {
        public:
            using InBase::InBase;
            Inherits(const Name& n, int32_t step = 1) : InBase(static_cast<int64_t>(100 + n.id + step)) {}
            int32_t get() const { return which; }
        };
    "};
    let rs = quote! {
        let name = ffi::Name { id: 10 };
        assert_eq!(ffi::byval(ffi::Name { id: 10 }, 1), 12);
        assert_eq!(ffi::byval1(&name, 1.0), 13);
        assert_eq!(ffi::byref(&name, 1), 12);
        let mut mutable = ffi::Name { id: 10 };
        assert_eq!(ffi::byref1(::std::pin::Pin::new(&mut mutable), 1.0), 13);
        assert_eq!(ffi::width(1, false), 2);
        assert_eq!(ffi::width1(1, false), 3);
        assert_eq!(ffi::unknown(&name, 1), 12);
        assert_eq!(ffi::apart(1, &name, 1), 13);
        assert_eq!(ffi::apart1(1.0, ::std::pin::Pin::new(&mut mutable), 1), 14);
        assert_eq!(ffi::Pair::new(&name, 1).within_unique_ptr().get(), 12);
        assert_eq!(ffi::Pair::new1(::std::pin::Pin::new(&mut mutable), 1.0).within_unique_ptr().get(), 13);
        assert_eq!(ffi::Inherits::new(&name, 1).within_unique_ptr().get(), 111);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            generate_pod!("Name")
            generate!("byval")
            generate!("byref")
            generate!("width")
            generate!("unknown")
            generate!("apart")
            generate!("Pair")
            generate!("Inherits")
        },
        None,
        Some(make_checks(vec![
            make_error_finder("byval_omit1"),
            make_error_finder("byval1_omit1"),
            make_error_finder("byref_omit1"),
            make_error_finder("byref1_omit1"),
            make_error_finder("width_omit1"),
            make_error_finder("width1_omit1"),
            make_error_finder("unknown_omit1"),
            make_error_finder("apart_omit1"),
            make_error_finder("apart1_omit1"),
            make_string_finder(vec![
                "new1_omit1".to_string(),
                "`Pair(Name&, double)`".to_string(),
                "`Pair(const Name&, int32_t)`".to_string(),
                MAY_NOT_SELECT.to_string(),
                "knows too little".to_string(),
            ]),
        ])),
        None,
    );
}

/// Whether a form takes a `callback!` directive is decided for that form
/// alone: a form leaving out the callback says nothing of a form of the
/// same name in another class or namespace which keeps it.
#[test]
fn test_omit_default_arguments_callback_directive_per_form() {
    let hdr = indoc! {"
        #include <cstdint>
        typedef void (*sink_t)(void*, int32_t);
        struct A {
            static int32_t f(int32_t v, sink_t cb = nullptr, void* data = nullptr) {
                if (cb) {
                    cb(data, v);
                }
                return v;
            }
        };
        struct B {
            static int32_t f(sink_t cb, void* data, int32_t x = 1, int32_t y = 2) {
                cb(data, x + y);
                return x + y;
            }
        };
        namespace na {
        inline int32_t g(int32_t v, sink_t cb = nullptr, void* data = nullptr) {
            if (cb) {
                cb(data, v);
            }
            return v;
        }
        }
        namespace nb {
        inline int32_t g(sink_t cb, void* data, int32_t x = 1, int32_t y = 2) {
            cb(data, x + y);
            return x + y;
        }
        }
    "};
    let rs = quote! {
        let seen = ::std::cell::Cell::new(0);
        assert_eq!(ffi::A::f_omit2(5), 5);
        assert_eq!(ffi::B::f_omit2(|v| seen.set(seen.get() + v)), 3);
        assert_eq!(seen.get(), 3);
        assert_eq!(ffi::na::g_omit2(5), 5);
        assert_eq!(ffi::nb::g_omit2(|v| seen.set(seen.get() + v)), 3);
        assert_eq!(seen.get(), 6);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            generate!("A")
            generate!("B")
            generate!("na::g")
            generate!("nb::g")
            callback!("A::f", scope = call, callback = "cb", context = "data")
            callback!("B::f", scope = call, callback = "cb", context = "data")
            callback!("na::g", scope = call, callback = "cb", context = "data")
            callback!("nb::g", scope = call, callback = "cb", context = "data")
        },
        None,
        None,
        None,
    );
}

/// A function refused for a parameter it has a default for keeps the forms
/// leaving that parameter out, and a `callback!` directive is obeyed by the
/// form taking the closure; a form leaving out everything the directive
/// pairs is bound without it.
#[test]
fn test_omit_default_arguments_callback_directive_on_a_refused_function() {
    let hdr = indoc! {"
        #include <cstdint>
        typedef void (*sink_t)(void*, int32_t);
        inline int32_t emit(int32_t v, sink_t cb = nullptr, void* data = nullptr, long double extra = 0.0L) {
            if (cb) {
                cb(data, v);
            }
            return v + static_cast<int32_t>(extra);
        }
    "};
    let rs = quote! {
        let seen = ::std::cell::Cell::new(0);
        assert_eq!(ffi::emit_omit1(7, |v| seen.set(seen.get() + v)), 7);
        assert_eq!(seen.get(), 7);
        assert_eq!(ffi::emit_omit3(8), 8);
        assert_eq!(seen.get(), 7);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            generate!("emit")
            callback!("emit", scope = call, callback = "cb", context = "data")
        },
        None,
        Some(make_checks(vec![
            make_error_finder("emit_omit2"),
            make_string_finder(vec!["callback! directive".to_string()]),
        ])),
        None,
    );
}

/// A `callback!` directive naming a function no binding of which can take
/// the closure stays a build error, although a form leaving out the callback
/// exists.
#[test]
fn test_omit_default_arguments_callback_directive_obeyed_by_no_form() {
    let hdr = indoc! {"
        #include <cstdint>
        typedef void (*sink_t)(void*, int32_t);
        inline int32_t f(int32_t v, long double unused = 0.0L, sink_t cb = nullptr, void* data = nullptr) {
            if (cb) {
                cb(data, v);
            }
            return v + static_cast<int32_t>(unused);
        }
    "};
    run_test_expect_fail_with_error_ex(
        "",
        hdr,
        quote! {},
        quote! {
            generate!("f")
            callback!("f", scope = call, callback = "cb", context = "data")
        },
        "The 'callback' directive for 'f' reaches f, which autocxx did not bind",
    );
}

/// A C variadic declaration takes the arguments past its fixed parameters
/// through its ellipsis, which loses to any parameter, so a form passing
/// more arguments than it has fixed parameters is bound. A `void*`
/// parameter is a type autocxx cannot tell from `std::nullptr_t`, so a form
/// stopping at one beside another declaration taking a pointer there is
/// withheld.
#[test]
fn test_omit_default_arguments_beside_variadic_and_untyped_overloads() {
    let hdr = indoc! {"
        #include <cstdint>
        inline int32_t vary(int32_t a, ...) { return 2000 + a; }
        inline int32_t vary(int32_t a, int32_t b, int32_t c = 5) { return a + b + c; }
        inline int32_t point(void* p, int32_t step = 0) { return p ? 1 + step : 2 + step; }
        inline int32_t point(int32_t* p, double step = 0.0) { return (p ? 3 : 4) + static_cast<int32_t>(step); }
    "};
    let rs = quote! {
        assert_eq!(ffi::vary1_omit1(1, 2), 8);
        let mut value = 1;
        assert_eq!(unsafe { ffi::point1(&mut value, 1.0) }, 4);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["vary", "point"], &[], None),
        None,
        Some(make_checks(vec![
            make_error_finder("point_omit1"),
            make_error_finder("point1_omit1"),
        ])),
        None,
    );
}

/// A `callback!` directive naming its parameters by position, with a
/// destroy function, on a function refused for a parameter it has a default
/// for: the form keeping all three takes the closure, the form leaving out
/// all three is bound without it, and one keeping only some is withheld.
#[test]
fn test_omit_default_arguments_notified_callback_on_a_refused_function() {
    let hdr = indoc! {"
        #include <cstdint>
        typedef void (*sink_t)(void*, int32_t);
        typedef void (*drop_t)(void*);
        inline int32_t notify(int32_t v, sink_t cb = nullptr, void* data = nullptr, drop_t done = nullptr, long double extra = 0.0L) {
            if (cb) {
                cb(data, v);
            }
            if (done) {
                done(data);
            }
            return v + static_cast<int32_t>(extra);
        }
    "};
    let rs = quote! {
        static SEEN: ::std::sync::atomic::AtomicI32 = ::std::sync::atomic::AtomicI32::new(0);
        assert_eq!(
            ffi::notify_omit1(7, |v| {
                SEEN.fetch_add(v, ::std::sync::atomic::Ordering::SeqCst);
            }),
            7
        );
        assert_eq!(SEEN.load(::std::sync::atomic::Ordering::SeqCst), 7);
        assert_eq!(ffi::notify_omit4(8), 8);
        assert_eq!(SEEN.load(::std::sync::atomic::Ordering::SeqCst), 7);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            generate!("notify")
            callback!("notify", scope = notified, callback = "#1", context = "#2", destroy = "done")
        },
        None,
        Some(make_checks(vec![
            make_error_finder("notify_omit2"),
            make_error_finder("notify_omit3"),
        ])),
        None,
    );
}

/// A constructor taking a function pointer first, beside a declared copy
/// constructor: deleted, defaulted or written out. The copy constructor
/// takes the class, which a function pointer reaches only through a
/// user-defined conversion, so the form keeping the function pointer is
/// bound and constructs through the constructor it shortens.
#[test]
fn test_omit_default_arguments_function_pointer_beside_a_copy_constructor() {
    let hdr = indoc! {"
        #include <cstdint>
        typedef void (*report_t)(int32_t);
        class Deleted {
        public:
            Deleted(report_t r, int32_t count = 3) : n(count) { r(count); }
            Deleted(const Deleted&) = delete;
            int32_t get() const { return n; }
        private:
            int32_t n;
        };
        class Defaulted {
        public:
            Defaulted(report_t r, int32_t count = 4) : n(count) { r(count); }
            Defaulted(const Defaulted&) = default;
            int32_t get() const { return n; }
        private:
            int32_t n;
        };
        class Written {
        public:
            Written(report_t r, int32_t count = 5) : n(count) { r(count); }
            Written(const Written& other) : n(other.n + 1000) {}
            Written(Written&& other) : n(other.n + 2000) {}
            int32_t get() const { return n; }
        private:
            int32_t n;
        };
    "};
    let rs = quote! {
        static SEEN: ::std::sync::atomic::AtomicI32 = ::std::sync::atomic::AtomicI32::new(0);
        let report = |v: i32| {
            SEEN.fetch_add(v, ::std::sync::atomic::Ordering::SeqCst);
        };
        assert_eq!(ffi::Deleted::new_omit1(report).within_unique_ptr().get(), 3);
        assert_eq!(SEEN.load(::std::sync::atomic::Ordering::SeqCst), 3);
        assert_eq!(ffi::Defaulted::new_omit1(report).within_unique_ptr().get(), 4);
        assert_eq!(SEEN.load(::std::sync::atomic::Ordering::SeqCst), 7);
        assert_eq!(ffi::Written::new_omit1(report).within_unique_ptr().get(), 5);
        assert_eq!(SEEN.load(::std::sync::atomic::Ordering::SeqCst), 12);
    };
    run_test("", hdr, rs, &["Deleted", "Defaulted", "Written"], &[]);
}

/// A function pointer or a `void*` is neither a class nor a number, so
/// overloads taking those leave the forms keeping one alone, for free
/// functions and methods alike, and each form calls the function it
/// shortens.
#[test]
fn test_omit_default_arguments_function_pointer_beside_other_kinds() {
    let hdr = indoc! {"
        #include <cstdint>
        typedef void (*report_t)(int32_t);
        struct Item {
            int32_t id;
        };
        inline int32_t pick(report_t r, int32_t v = 4) { r(v); return 1; }
        inline int32_t pick(const Item& item) { return 2 + item.id; }
        inline int32_t pick(int32_t v) { return 3 + v; }
        inline int32_t place(void* p, int32_t step = 6) { return (p ? 10 : 20) + step; }
        inline int32_t place(Item item) { return 30 + item.id; }
        class Host {
        public:
            Host() {}
            int32_t pick(report_t r, int32_t v = 5) const { r(v); return 10; }
            int32_t pick(Item item) const { return 20 + item.id; }
            int32_t pick(double d) const { return 30 + static_cast<int32_t>(d); }
        };
    "};
    let rs = quote! {
        static SEEN: ::std::sync::atomic::AtomicI32 = ::std::sync::atomic::AtomicI32::new(0);
        let report = |v: i32| {
            SEEN.fetch_add(v, ::std::sync::atomic::Ordering::SeqCst);
        };
        assert_eq!(ffi::pick_omit1(report), 1);
        assert_eq!(SEEN.load(::std::sync::atomic::Ordering::SeqCst), 4);
        assert_eq!(ffi::pick1(&ffi::Item { id: 1 }), 3);
        assert_eq!(ffi::pick2(1), 4);
        assert_eq!(unsafe { ffi::place_omit1(::std::ptr::null_mut()) }, 26);
        assert_eq!(ffi::place1(ffi::Item { id: 2 }), 32);
        let host = ffi::Host::new().within_unique_ptr();
        assert_eq!(host.pick_omit1(report), 10);
        assert_eq!(SEEN.load(::std::sync::atomic::Ordering::SeqCst), 9);
        assert_eq!(host.pick1(ffi::Item { id: 3 }), 23);
        assert_eq!(host.pick2(4.0), 34);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            generate_pod!("Item")
            generate!("pick")
            generate!("place")
            generate!("Host")
        },
        None,
        None,
        None,
    );
}

/// Where the form's first argument binds by reference both here and in
/// another declaration of the name, a pointer the form passes may convert to
/// that declaration's `bool`, and a class to its other class: each form is
/// withheld.
#[test]
fn test_omit_default_arguments_beside_overloads_it_may_convert_to() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Name {
            int32_t id;
        };
        struct Other {
            int32_t id;
        };
        struct Third {
            int32_t id;
        };
        inline int32_t flag(const Name& n, void* p, int32_t step = 0) { return n.id + (p ? 1 : 2) + step; }
        inline int32_t flag(const Name& n, bool b) { return n.id + (b ? 10 : 20); }
        inline int32_t mix(const Name& n, const Other& o, int32_t step = 0) { return n.id + o.id + step; }
        inline int32_t mix(const Name& n, const Third& t) { return n.id + 100 + t.id; }
    "};
    let rs = quote! {
        let name = ffi::Name { id: 1 };
        assert_eq!(unsafe { ffi::flag(&name, ::std::ptr::null_mut(), 1) }, 4);
        assert_eq!(ffi::flag1(&name, true), 11);
        assert_eq!(ffi::mix(&name, &ffi::Other { id: 2 }, 1), 4);
        assert_eq!(ffi::mix1(&name, &ffi::Third { id: 3 }), 104);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            generate_pod!("Name")
            generate_pod!("Other")
            generate_pod!("Third")
            generate!("flag")
            generate!("mix")
        },
        None,
        Some(make_checks(vec![
            make_error_finder("flag_omit1"),
            make_error_finder("mix_omit1"),
        ])),
        None,
    );
}

/// Overloads which may take what a form keeping a function pointer passes:
/// another function pointer, and an object pointer, whose kind autocxx does
/// not tell from a function pointer's. Each form is withheld.
#[test]
fn test_omit_default_arguments_function_pointer_beside_pointers() {
    let hdr = indoc! {"
        #include <cstdint>
        typedef void (*report_t)(int32_t);
        typedef void (*measure_t)(double);
        inline int32_t twin(report_t r, int32_t v = 1) { r(v); return 1; }
        inline int32_t twin(measure_t m) { m(1.0); return 2; }
        inline int32_t vague(report_t r, int32_t v = 1) { r(v); return 1; }
        inline int32_t vague(int32_t* p) { return p ? 2 : 3; }
    "};
    let rs = quote! {
        static SEEN: ::std::sync::atomic::AtomicI32 = ::std::sync::atomic::AtomicI32::new(0);
        assert_eq!(
            ffi::twin(
                |v: i32| {
                    SEEN.fetch_add(v, ::std::sync::atomic::Ordering::SeqCst);
                },
                2
            ),
            1
        );
        assert_eq!(SEEN.load(::std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(unsafe { ffi::vague1(::std::ptr::null_mut()) }, 3);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["twin", "vague"], &[], None),
        None,
        Some(make_checks(vec![
            make_error_finder("twin_omit1"),
            make_error_finder("vague_omit1"),
        ])),
        None,
    );
}

/// A form is bound beside a declaration of the name which accepts as many
/// arguments where that declaration cannot take them: a function pointer is
/// passed by value, so the declaration is no better at it, and at another
/// argument it takes a type the form's argument does not convert to - a
/// mutable reference to a class for an integer, `bool` for a `std::string`.
#[test]
fn test_omit_default_arguments_beside_a_declaration_which_cannot_take_them() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <string>
        typedef int32_t (*dv_usage_t)(int32_t);
        struct dv_Opts { int32_t v; };
        inline int32_t dv_run(dv_usage_t u, int32_t a, int32_t b = 2) { return u(a) + b; }
        inline int32_t dv_run(dv_usage_t u, dv_Opts& o, int32_t b = 3) { return u(o.v) + b; }
        inline int32_t dv_path(const std::string& s, const std::string& t, bool b = true) {
            return static_cast<int32_t>(s.size() + t.size()) + (b ? 1 : 0);
        }
        inline int32_t dv_path(const std::string& s, bool b = true) {
            return static_cast<int32_t>(s.size()) + (b ? 10 : 0);
        }
    "};
    let rs = quote! {
        assert_eq!(ffi::dv_run_omit1(|x: i32| 2 * x, 5), 12);
        cxx::let_cxx_string!(s = "ab");
        cxx::let_cxx_string!(t = "c");
        assert_eq!(ffi::dv_path_omit1(&s, &t), 4);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["dv_run", "dv_path"], &[], None),
        None,
        None,
        None,
    );
}

/// A form stays withheld where the other declaration is viable and better at
/// an argument both take by reference: a non-`const` lvalue reference binds
/// the form's argument better than its own `const` one, and the other
/// argument converts.
#[test]
fn test_omit_default_arguments_withheld_where_the_call_is_ambiguous() {
    let hdr = indoc! {"
        #include <cstdint>
        struct da_Thing { int32_t v; };
        inline int32_t da_use(const da_Thing& t, int32_t a, int32_t b = 1) { return t.v + a + b; }
        inline int32_t da_use(da_Thing& t, double a, int32_t b = 2) { return t.v + static_cast<int32_t>(a) + b; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {},
        directives_from_lists(&["da_use", "da_Thing"], &[], None),
        None,
        Some(make_checks(vec![make_string_finder(vec![
            MAY_NOT_SELECT.to_string()
        ])])),
        None,
    );
}

/// A member a class inherits from a base has the forms the base's own member
/// has, each calling it on the receiver cast to the base, where C++ supplies
/// the base's defaults: a lone member, one of an overload set and a virtual
/// one. A form the base withholds is withheld on the deriving class too: an
/// `amb_omit1` would not compile, `amb(a)` being ambiguous in C++.
#[test]
fn test_omit_default_arguments_of_inherited_members() {
    let hdr = indoc! {"
        #include <cstdint>
        class ia_Base {
        public:
            ia_Base() {}
            virtual ~ia_Base() {}
            int32_t get(int32_t a, int32_t b = 2) const { return a + b; }
            int32_t pick(int32_t a, int32_t b = 3) const { return a * b; }
            int32_t pick(const char*) const { return 99; }
            virtual int32_t scaled(int32_t by = 4) const { return by; }
            int32_t amb(int32_t a, int32_t b = 1) const { return a + b; }
            int32_t amb(int32_t a) const { return a; }
        };
        class ia_Derived : public ia_Base {
        public:
            ia_Derived() {}
            int32_t scaled(int32_t by = 5) const override { return by * 100; }
        };
        class ia_Leaf : public ia_Base {
        public:
            ia_Leaf() {}
        };
    "};
    let rs = quote! {
        let leaf = ffi::ia_Leaf::new().within_unique_ptr();
        assert_eq!(leaf.get_omit1(5), 7);
        assert_eq!(leaf.pick_omit1(2), 6);
        assert_eq!(leaf.scaled_omit1(), 4);
        let derived = ffi::ia_Derived::new().within_unique_ptr();
        assert_eq!(derived.get_omit1(1), 3);
        assert_eq!(derived.scaled_omit1(), 500);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["ia_Base", "ia_Derived", "ia_Leaf"], &[], None),
        None,
        Some(make_checks(vec![make_string_finder(vec![
            MAY_NOT_SELECT.to_string()
        ])])),
        None,
    );
}
