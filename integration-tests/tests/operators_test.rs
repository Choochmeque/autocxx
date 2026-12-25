// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Overloaded operators other than comparisons, bound as methods named after
//! the operator.

use crate::builder_modifiers::{make_bindgen_only_clang_arg_adder, make_cpp20_adder};
use crate::code_checkers::{
    make_checks, make_string_absence_finder, make_string_finder, CppMatcher,
};
use autocxx_integration_tests::{
    directives_from_lists, run_test, run_test_ex, run_test_expect_fail_with_error_ex,
};
use indoc::indoc;
use quote::quote;

/// The member arithmetic, bitwise and unary operators of a class Rust holds
/// behind a pointer, const and not.
#[test]
fn test_member_operators_of_a_non_pod_class() {
    let hdr = indoc! {"
        #include <cstdint>
        class Num {
        public:
            explicit Num(int32_t value) : v(value) {}
            int32_t get() const { return v; }
            Num operator+(const Num& o) const { return Num(v + o.v); }
            Num operator-(const Num& o) const { return Num(v - o.v); }
            Num operator*(int32_t o) const { return Num(v * o); }
            Num operator/(int32_t o) const { return Num(v / o); }
            Num operator%(int32_t o) const { return Num(v % o); }
            Num operator&(int32_t o) const { return Num(v & o); }
            Num operator|(int32_t o) const { return Num(v | o); }
            Num operator^(int32_t o) const { return Num(v ^ o); }
            Num operator<<(int32_t o) const { return Num(v << o); }
            Num operator>>(int32_t o) const { return Num(v >> o); }
            Num operator-() const { return Num(-v); }
            Num operator+() const { return Num(v); }
            bool operator!() const { return v == 0; }
            Num operator~() const { return Num(~v); }
            int32_t operator*() const { return v * 10; }
        private:
            int32_t v;
        };
    "};
    let rs = quote! {
        let a = ffi::Num::new(12).within_unique_ptr();
        let b = ffi::Num::new(5).within_unique_ptr();
        assert_eq!(a.operator_add(&b).within_unique_ptr().get(), 17);
        assert_eq!(a.operator_sub(&b).within_unique_ptr().get(), 7);
        assert_eq!(a.operator_mul(3).within_unique_ptr().get(), 36);
        assert_eq!(a.operator_div(5).within_unique_ptr().get(), 2);
        assert_eq!(a.operator_rem(5).within_unique_ptr().get(), 2);
        assert_eq!(a.operator_bitand(4).within_unique_ptr().get(), 4);
        assert_eq!(a.operator_bitor(1).within_unique_ptr().get(), 13);
        assert_eq!(a.operator_bitxor(4).within_unique_ptr().get(), 8);
        assert_eq!(a.operator_shl(1).within_unique_ptr().get(), 24);
        assert_eq!(a.operator_shr(2).within_unique_ptr().get(), 3);
        assert_eq!(a.operator_neg().within_unique_ptr().get(), -12);
        assert_eq!(a.operator_pos().within_unique_ptr().get(), 12);
        assert!(!a.operator_not());
        assert_eq!(a.operator_compl().within_unique_ptr().get(), !12);
        assert_eq!(a.operator_deref(), 120);
    };
    run_test("", hdr, rs, &["Num"], &[]);
}

/// The same on a POD class, whose results Rust holds by value, along with the
/// compound assignments and increments, which return the receiver.
#[test]
fn test_member_operators_of_a_pod_class() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Vec2 {
            int32_t x;
            int32_t y;
            Vec2 operator+(const Vec2& o) const { return Vec2{x + o.x, y + o.y}; }
            Vec2 operator*(int32_t k) const { return Vec2{x * k, y * k}; }
            Vec2 operator-() const { return Vec2{-x, -y}; }
            Vec2& operator+=(const Vec2& o) { x += o.x; y += o.y; return *this; }
            Vec2& operator-=(const Vec2& o) { x -= o.x; y -= o.y; return *this; }
            Vec2& operator*=(int32_t k) { x *= k; y *= k; return *this; }
            Vec2& operator/=(int32_t k) { x /= k; y /= k; return *this; }
            Vec2& operator%=(int32_t k) { x %= k; y %= k; return *this; }
            Vec2& operator&=(int32_t k) { x &= k; y &= k; return *this; }
            Vec2& operator|=(int32_t k) { x |= k; y |= k; return *this; }
            Vec2& operator^=(int32_t k) { x ^= k; y ^= k; return *this; }
            Vec2& operator<<=(int32_t k) { x <<= k; y <<= k; return *this; }
            Vec2& operator>>=(int32_t k) { x >>= k; y >>= k; return *this; }
            Vec2& operator++() { ++x; ++y; return *this; }
            Vec2& operator--() { --x; --y; return *this; }
            Vec2 operator++(int) { Vec2 old = *this; ++x; ++y; return old; }
            Vec2 operator--(int) { Vec2 old = *this; --x; --y; return old; }
        };
    "};
    let rs = quote! {
        let a = ffi::Vec2 { x: 1, y: 2 };
        let b = ffi::Vec2 { x: 10, y: 20 };
        let sum = a.operator_add(&b);
        assert_eq!((sum.x, sum.y), (11, 22));
        let scaled = a.operator_mul(3);
        assert_eq!((scaled.x, scaled.y), (3, 6));
        let neg = a.operator_neg();
        assert_eq!((neg.x, neg.y), (-1, -2));
        let mut c = ffi::Vec2 { x: 6, y: 9 };
        let mut c = std::pin::Pin::new(&mut c);
        assert_eq!(c.as_mut().operator_add_assign(&b).x, 16);
        assert_eq!(c.as_mut().operator_sub_assign(&b).x, 6);
        assert_eq!(c.as_mut().operator_mul_assign(2).y, 18);
        assert_eq!(c.as_mut().operator_div_assign(3).y, 6);
        assert_eq!(c.as_mut().operator_rem_assign(4).x, 0);
        assert_eq!(c.y, 2);
        c.as_mut().operator_bitor_assign(5);
        assert_eq!((c.x, c.y), (5, 7));
        c.as_mut().operator_bitand_assign(6);
        assert_eq!((c.x, c.y), (4, 6));
        c.as_mut().operator_bitxor_assign(1);
        assert_eq!((c.x, c.y), (5, 7));
        c.as_mut().operator_shl_assign(2);
        assert_eq!((c.x, c.y), (20, 28));
        c.as_mut().operator_shr_assign(1);
        assert_eq!((c.x, c.y), (10, 14));
        assert_eq!(c.as_mut().operator_inc().x, 11);
        assert_eq!(c.as_mut().operator_dec().x, 10);
        let old = c.as_mut().operator_post_inc();
        assert_eq!((old.x, c.x), (10, 11));
        let old = c.as_mut().operator_post_dec();
        assert_eq!((old.x, c.x), (11, 10));
    };
    run_test("", hdr, rs, &[], &["Vec2"]);
}

/// Compound assignments, increments and decrements of a class Rust holds
/// behind a pointer, and a subscript returning a reference into the receiver
/// beside a `const` one.
#[test]
fn test_mutating_member_operators_of_a_non_pod_class() {
    let hdr = indoc! {"
        #include <cstdint>
        class Counter {
        public:
            Counter() : n(0), slots{1, 2, 3} {}
            int32_t get() const { return n; }
            Counter& operator+=(int32_t k) { n += k; return *this; }
            Counter& operator<<=(int32_t k) { n <<= k; return *this; }
            Counter& operator++() { ++n; return *this; }
            Counter& operator--() { --n; return *this; }
            Counter operator++(int) { Counter old = *this; ++n; return old; }
            Counter operator--(int) { Counter old = *this; --n; return old; }
            int32_t& operator[](uint32_t i) { return slots[i]; }
            const int32_t& operator[](uint32_t i) const { return slots[i]; }
        private:
            int32_t n;
            int32_t slots[3];
        };
    "};
    let rs = quote! {
        let mut c = ffi::Counter::new().within_unique_ptr();
        assert_eq!(c.pin_mut().operator_add_assign(3).get(), 3);
        assert_eq!(c.pin_mut().operator_shl_assign(2).get(), 12);
        assert_eq!(c.pin_mut().operator_inc().get(), 13);
        assert_eq!(c.pin_mut().operator_dec().get(), 12);
        assert_eq!(c.pin_mut().operator_post_inc().within_unique_ptr().get(), 12);
        assert_eq!(c.get(), 13);
        assert_eq!(c.pin_mut().operator_post_dec().within_unique_ptr().get(), 13);
        assert_eq!(c.get(), 12);
        *c.pin_mut().operator_index(1) = 20;
        assert_eq!(*c.operator_index1(1), 20);
        assert_eq!(*c.operator_index1(2), 3);
    };
    run_test("", hdr, rs, &["Counter"], &[]);
}

/// Operators declared outside the class - at namespace scope and as hidden
/// friends - bound as methods of the class their first operand is, or, for one
/// whose first operand is no class, of the second's under a reflected name.
#[test]
fn test_non_member_operators() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace units {
        class Meters {
        public:
            explicit Meters(int32_t value) : v(value) {}
            int32_t get() const { return v; }
            friend Meters operator+(const Meters& a, const Meters& b) { return Meters(a.v + b.v); }
            friend Meters operator*(int32_t k, const Meters& m) { return Meters(k * m.v); }
            friend Meters operator-(const Meters& m) { return Meters(-m.v); }
            friend Meters& operator++(Meters& m) { ++m.v; return m; }
            friend Meters operator++(Meters& m, int) { Meters old = m; ++m.v; return old; }
            friend Meters& operator*=(Meters& m, int32_t k) { m.v *= k; return m; }
        private:
            int32_t v;
        };
        inline Meters operator-(const Meters& a, const Meters& b) { return Meters(a.get() - b.get()); }
        inline Meters operator/(const Meters& a, int32_t k) { return Meters(a.get() / k); }
        inline Meters operator%(int32_t k, const Meters& m) { return Meters(k % m.get()); }
        inline Meters operator~(const Meters& m) { return Meters(~m.get()); }
        inline Meters& operator--(Meters& m) { m = Meters(m.get() - 1); return m; }
        inline Meters operator--(Meters& m, int) { Meters old = m; m = Meters(m.get() - 1); return old; }
        inline Meters& operator-=(Meters& m, int32_t k) { m = Meters(m.get() - k); return m; }
        inline Meters operator|(int32_t k, const Meters& m) { return Meters(k | m.get()); }
        inline Meters operator+(const Meters& m) { return Meters(m.get() + 1000); }
        inline bool operator!(const Meters& m) { return m.get() == 0; }
        inline int32_t operator*(const Meters& m) { return m.get() * 100; }
        }
    "};
    let rs = quote! {
        let a = ffi::units::Meters::new(12).within_unique_ptr();
        let b = ffi::units::Meters::new(5).within_unique_ptr();
        assert_eq!(a.operator_add(&b).within_unique_ptr().get(), 17);
        assert_eq!(a.operator_sub(&b).within_unique_ptr().get(), 7);
        assert_eq!(a.operator_rmul(3).within_unique_ptr().get(), 36);
        assert_eq!(a.operator_div(4).within_unique_ptr().get(), 3);
        assert_eq!(b.operator_rrem(12).within_unique_ptr().get(), 2);
        assert_eq!(a.operator_neg().within_unique_ptr().get(), -12);
        assert_eq!(a.operator_compl().within_unique_ptr().get(), !12);
        assert_eq!(b.operator_rbitor(8).within_unique_ptr().get(), 13);
        assert_eq!(a.operator_pos().within_unique_ptr().get(), 1012);
        assert!(!a.operator_not());
        assert_eq!(a.operator_deref(), 1200);
        let mut c = ffi::units::Meters::new(1).within_unique_ptr();
        assert_eq!(c.pin_mut().operator_inc().get(), 2);
        assert_eq!(c.pin_mut().operator_post_inc().within_unique_ptr().get(), 2);
        assert_eq!(c.get(), 3);
        assert_eq!(c.pin_mut().operator_dec().get(), 2);
        assert_eq!(c.pin_mut().operator_post_dec().within_unique_ptr().get(), 2);
        assert_eq!(c.get(), 1);
        assert_eq!(c.pin_mut().operator_mul_assign(6).get(), 6);
        assert_eq!(c.pin_mut().operator_sub_assign(2).get(), 4);
    };
    run_test("", hdr, rs, &["units::Meters"], &[]);
}

/// Overloads of one operator are numbered as other overloads are, the class's
/// own members first; a unary and a binary `-` are different operators.
#[test]
fn test_overloaded_operators_are_numbered() {
    let hdr = indoc! {"
        #include <cstdint>
        class Acc {
        public:
            explicit Acc(int32_t value) : v(value) {}
            int32_t get() const { return v; }
            Acc operator+(const Acc& o) const { return Acc(v + o.v); }
            Acc operator+(int32_t o) const { return Acc(v + o + 100); }
            Acc operator-(const Acc& o) const { return Acc(v - o.v); }
            Acc operator-() const { return Acc(-v); }
        private:
            int32_t v;
        };
        inline Acc operator+(const Acc& a, bool b) { return Acc(a.get() + (b ? 1000 : 0)); }
    "};
    let rs = quote! {
        let a = ffi::Acc::new(1).within_unique_ptr();
        let b = ffi::Acc::new(2).within_unique_ptr();
        assert_eq!(a.operator_add(&b).within_unique_ptr().get(), 3);
        assert_eq!(a.operator_add1(2).within_unique_ptr().get(), 103);
        assert_eq!(a.operator_add2(true).within_unique_ptr().get(), 1001);
        assert_eq!(a.operator_sub(&b).within_unique_ptr().get(), -1);
        assert_eq!(a.operator_neg().within_unique_ptr().get(), -1);
    };
    run_test("", hdr, rs, &["Acc"], &[]);
}

/// A derived class has the operators its base declares, the postfix ones
/// included.
#[test]
fn test_inherited_operators() {
    let hdr = indoc! {"
        #include <cstdint>
        class Base {
        public:
            Base() : n(0) {}
            int32_t get() const { return n; }
            int32_t operator+(int32_t k) const { return n + k; }
            Base& operator+=(int32_t k) { n += k; return *this; }
            int32_t operator++(int) { return n++; }
        private:
            int32_t n;
        };
        class Derived : public Base {
        public:
            Derived() {}
            int32_t extra() const { return 1; }
        };
    "};
    let rs = quote! {
        let mut d = ffi::Derived::new().within_unique_ptr();
        assert_eq!(d.extra(), 1);
        d.pin_mut().operator_add_assign(4);
        assert_eq!(d.operator_add(1), 5);
        assert_eq!(d.pin_mut().operator_post_inc(), 4);
        assert_eq!(d.get(), 5);
    };
    run_test("", hdr, rs, &["Derived"], &[]);
}

/// An operand the operator takes by value: another class's, copied in from a
/// reference, and the receiver's, copied from it; one whose class cannot be
/// copied is withheld.
#[test]
fn test_operators_taking_operands_by_value() {
    let hdr = indoc! {"
        #include <cstdint>
        class Amount {
        public:
            explicit Amount(int32_t value) : v(value) {}
            int32_t get() const { return v; }
            Amount operator+(Amount o) const { return Amount(v + o.v); }
        private:
            int32_t v;
        };
        inline Amount operator-(Amount a, Amount b) { return Amount(a.get() - b.get()); }
        class Unique {
        public:
            Unique() {}
            Unique(const Unique&) = delete;
            int32_t get() const { return 3; }
        };
        inline int32_t operator-(Unique u) { return -u.get(); }
    "};
    let rs = quote! {
        let a = ffi::Amount::new(7).within_unique_ptr();
        let b = ffi::Amount::new(2).within_unique_ptr();
        assert_eq!(a.operator_add(&b).within_unique_ptr().get(), 9);
        assert_eq!(a.operator_sub(&b).within_unique_ptr().get(), 5);
        assert_eq!(ffi::Unique::new().within_unique_ptr().get(), 3);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["Amount", "Unique"], &[], None),
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "fn operator_neg (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
        ])])),
        None,
    );
}

/// A class's `operator<<` and `operator>>` with a standard stream are bound as
/// `write_to` and `read_from` on the class, taking the stream; a stream class
/// of the program's own has its own as `operator_shl`.
#[test]
fn test_stream_operators() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <istream>
        #include <ostream>
        #include <sstream>
        #include <string>
        namespace shapes {
        class Point {
        public:
            Point(int32_t px, int32_t py) : x(px), y(py) {}
            int32_t sum() const { return x + y; }
            friend std::ostream& operator<<(std::ostream& os, const Point& p) {
                return os << '(' << p.x << \", \" << p.y << ')';
            }
            friend std::istream& operator>>(std::istream& is, Point& p) { return is >> p.x >> p.y; }
        private:
            int32_t x;
            int32_t y;
        };
        class Text {
        public:
            Text() {}
            Text(const Text&) = delete;
            std::string str() const { return out.str(); }
            std::ostream& output() { return out; }
            std::istream& input() { return in; }
            void feed(const std::string& s) { in.str(s); }
        private:
            std::ostringstream out;
            std::istringstream in;
        };
        class Log {
        public:
            Log() : total(0) {}
            int32_t get() const { return total; }
            int32_t total;
        };
        inline Log& operator<<(Log& log, int32_t v) { log.total += v; return log; }
        }
    "};
    let rs = quote! {
        let mut p = ffi::shapes::Point::new(1, 2).within_unique_ptr();
        let mut text = ffi::shapes::Text::new().within_unique_ptr();
        p.write_to(text.pin_mut().output());
        assert_eq!(text.str().to_str().expect("utf-8"), "(1, 2)");
        cxx::let_cxx_string!(numbers = "30 12");
        text.pin_mut().feed(&numbers);
        p.pin_mut().read_from(text.pin_mut().input());
        assert_eq!(p.sum(), 42);
        let mut log = ffi::shapes::Log::new().within_unique_ptr();
        log.pin_mut().operator_shl(3).operator_shl(4);
        assert_eq!(log.get(), 7);
    };
    run_test(
        "",
        hdr,
        rs,
        &["shapes::Point", "shapes::Text", "shapes::Log"],
        &[],
    );
}

/// A subscript, and a dereference, of a class Rust holds by value and of one it
/// holds behind a pointer.
#[test]
fn test_subscript_and_dereference_operators() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Triple {
            int32_t v[3];
            int32_t& operator[](uint32_t i) { return v[i]; }
            int32_t operator[](int32_t i) const { return v[i] * 10; }
        };
        class Cell {
        public:
            Cell() : v(4) {}
            int32_t& operator*() { return v; }
            const int32_t& operator*() const { return v; }
        private:
            int32_t v;
        };
    "};
    let rs = quote! {
        let mut t = ffi::Triple { v: [1, 2, 3] };
        let mut t = std::pin::Pin::new(&mut t);
        *t.as_mut().operator_index(0) = 7;
        assert_eq!(t.operator_index1(0), 70);
        assert_eq!(t.v, [7, 2, 3]);
        let mut c = ffi::Cell::new().within_unique_ptr();
        *c.pin_mut().operator_deref() += 1;
        assert_eq!(*c.operator_deref1(), 5);
    };
    run_test("", hdr, rs, &["Cell"], &["Triple"]);
}

/// The operators autocxx does not bind leave a note saying so where a method
/// would be, rather than vanishing.
#[test]
fn test_refused_operators_are_noted() {
    let hdr = indoc! {"
        #include <cstddef>
        #include <cstdint>
        class Handle {
        public:
            Handle() : v(1) {}
            int32_t get() const { return v; }
            Handle* operator->() { return this; }
            Handle* operator&() { return this; }
            int32_t operator,(int32_t k) const { return k; }
            bool operator&&(const Handle&) const { return true; }
            bool operator||(const Handle&) const { return true; }
            static void* operator new(std::size_t n) { return ::operator new(n); }
            static void operator delete(void* p) { ::operator delete(p); }
            template <typename T> int32_t operator+(T k) const { return v + static_cast<int32_t>(k); }
        private:
            int32_t v;
        };
    "};
    let rs = quote! {
        assert_eq!(ffi::Handle::new().within_unique_ptr().get(), 1);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["Handle"], &[], None),
        None,
        Some(make_checks(vec![make_string_finder(
            [
                "operator_arrow",
                "operator_address_of",
                "operator_comma",
                "operator_and",
                "operator_or",
                "operator_new",
                "operator_delete",
                "operator_add",
            ]
            .into_iter()
            .map(|name| format!("fn {name} (_uhoh : autocxx :: BindingGenerationFailure)"))
            .collect(),
        )])),
        None,
    );
}

/// `operator->*` and `operator co_await` are noted too.
#[test]
fn test_member_pointer_and_co_await_operators_are_noted() {
    let hdr = indoc! {"
        #include <cstdint>
        class Probe {
        public:
            Probe() : v(1) {}
            int32_t get() const { return v; }
            int32_t operator->*(int32_t k) const { return v + k; }
            Probe operator co_await() const { return *this; }
        private:
            int32_t v;
        };
    "};
    let rs = quote! {
        assert_eq!(ffi::Probe::new().within_unique_ptr().get(), 1);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["Probe"], &[], None),
        make_cpp20_adder(),
        Some(make_checks(vec![make_string_finder(
            ["operator_arrow_star", "operator_co_await"]
                .into_iter()
                .map(|name| format!("fn {name} (_uhoh : autocxx :: BindingGenerationFailure)"))
                .collect(),
        )])),
        None,
    );
}

/// A literal operator, which takes no class, is noted as a free function.
#[test]
fn test_literal_operator_is_noted() {
    let hdr = indoc! {"
        inline int operator\"\"_probe(unsigned long long k) { return static_cast<int>(k); }
        inline int plain() { return 2; }
    "};
    let rs = quote! {
        assert_eq!(ffi::plain(), autocxx::c_int(2));
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! { generate_all!() },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "pub struct operator_literal ;".to_string(),
            "a literal operator is called by a literal written with its suffix".to_string(),
        ])])),
        None,
    );
}

/// The reflected form of each binary operator which has one, where the first
/// operand is no class autocxx binds.
#[test]
fn test_reflected_operators() {
    let hdr = indoc! {"
        #include <cstdint>
        class Bits {
        public:
            explicit Bits(int32_t value) : v(value) {}
            int32_t get() const { return v; }
        private:
            int32_t v;
        };
        inline int32_t operator-(int32_t k, const Bits& b) { return k - b.get(); }
        inline int32_t operator/(int32_t k, const Bits& b) { return k / b.get(); }
        inline int32_t operator&(int32_t k, const Bits& b) { return k & b.get(); }
        inline int32_t operator^(int32_t k, const Bits& b) { return k ^ b.get(); }
        inline int32_t operator<<(int32_t k, const Bits& b) { return k << b.get(); }
        inline int32_t operator>>(int32_t k, const Bits& b) { return k >> b.get(); }
    "};
    let rs = quote! {
        let b = ffi::Bits::new(2).within_unique_ptr();
        assert_eq!(b.operator_rsub(7), 5);
        assert_eq!(b.operator_rdiv(9), 4);
        assert_eq!(b.operator_rbitand(6), 2);
        assert_eq!(b.operator_rbitxor(6), 4);
        assert_eq!(b.operator_rshl(3), 12);
        assert_eq!(b.operator_rshr(12), 3);
    };
    run_test("", hdr, rs, &["Bits"], &[]);
}

/// Operators withheld with a note: a postfix member beside a non-member of
/// the same operands, which the operator expression may call instead, and
/// that non-member; a compound assignment whose first operand is no class,
/// which has no reflected form; one taking the class by rvalue reference; and
/// a postfix one over an enumeration, noted on the enumeration.
#[test]
fn test_operators_withheld_for_their_operands() {
    let hdr = indoc! {"
        #include <cstdint>
        class Twice {
        public:
            Twice() : n(0) {}
            int32_t get() const { return n; }
            int32_t operator++(int) { return n++; }
            int32_t n;
        };
        inline int32_t operator++(Twice& t, int) { return t.n += 10; }
        inline int32_t& operator+=(int32_t& k, const Twice& t) { k += t.get(); return k; }
        inline int32_t operator-(Twice&& t) { return -t.get(); }
        enum class Level : int32_t { Low, High };
        inline Level operator++(Level& l, int) {
            Level old = l;
            l = Level::High;
            return old;
        }
        inline int32_t rank(Level l) { return static_cast<int32_t>(l); }
    "};
    let rs = quote! {
        assert_eq!(ffi::Twice::new().within_unique_ptr().get(), 0);
        assert_eq!(ffi::rank(ffi::Level::High), 1);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["Twice", "Level", "rank"], &[], None),
        None,
        Some(make_checks(vec![make_string_finder(
            [
                "operator_post_inc",
                "operator_post_inc1",
                "operator_add_assign",
                "operator_neg",
            ]
            .into_iter()
            .map(|name| format!("fn {name} (_uhoh : autocxx :: BindingGenerationFailure)"))
            .chain(std::iter::once(
                "C++ declares operator++ here, which autocxx cannot bind: it operates on \
                 enumerations"
                    .to_string(),
            ))
            .collect(),
        )])),
        None,
    );
}

/// A postfix member a class inherits, `const`, and one a using-declaration
/// makes public; one withheld on its own class stays withheld there.
#[test]
fn test_inherited_postfix_operators() {
    let hdr = indoc! {"
        #include <cstdint>
        class Base {
        public:
            Base() : n(4) {}
            int32_t get() const { return n; }
            int32_t operator++(int) const { return n + 1; }
        private:
            int32_t n;
        };
        class Derived : public Base {
        public:
            Derived() {}
        };
        class Counter {
        public:
            Counter() : n(0) {}
            int32_t operator++(int) { return n++; }
            int32_t get() const { return n; }
        private:
            int32_t n;
        };
        class Wrapped : private Counter {
        public:
            Wrapped() {}
            using Counter::operator++;
            using Counter::get;
        };
        class Tied {
        public:
            Tied() : n(0) {}
            int32_t operator++(int) { return n++; }
            int32_t n;
        };
        inline int32_t operator++(Tied& t, int) { return t.n += 10; }
        class TiedUser : private Tied {
        public:
            TiedUser() {}
            using Tied::operator++;
        };
    "};
    let rs = quote! {
        let d = ffi::Derived::new().within_unique_ptr();
        assert_eq!(d.operator_post_inc(), 5);
        let mut w = ffi::Wrapped::new().within_unique_ptr();
        assert_eq!(w.pin_mut().operator_post_inc(), 0);
        assert_eq!(w.get(), 1);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["Derived", "Wrapped", "TiedUser"], &[], None),
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "fn operator_post_inc (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
        ])])),
        None,
    );
}

/// A non-member operator returning a function pointer, called through a
/// pointer of its own type.
#[test]
fn test_operator_returning_a_function_pointer() {
    let hdr = indoc! {"
        #include <cstdint>
        typedef int32_t (*step_t)(int32_t);
        inline int32_t twice(int32_t v) { return 2 * v; }
        class Stepper {
        public:
            Stepper() {}
            int32_t get() const { return 1; }
        };
        inline step_t operator~(const Stepper&) { return &twice; }
    "};
    let rs = quote! {
        let s = ffi::Stepper::new().within_unique_ptr();
        assert_eq!(s.get(), 1);
        let _f = s.operator_compl();
    };
    run_test("", hdr, rs, &["Stepper", "step_t"], &[]);
}

/// Operators whose type autocxx cannot write exactly are noted: the overloads
/// of a member beside a `consteval` one, whose address may not be taken, and
/// a non-member returning a `const` class.
#[test]
fn test_operators_of_inexact_type_are_noted() {
    let hdr = indoc! {"
        #include <cstdint>
        class Coin {
        public:
            explicit Coin(int32_t value) : v(value) {}
            Coin(const Coin& other) : v(other.v) {}
            ~Coin() {}
            int32_t get() const { return v; }
            consteval int32_t operator*(int32_t k) const { return k; }
            int32_t operator*(double k) const { return v * static_cast<int32_t>(k); }
        private:
            int32_t v;
        };
        inline const Coin operator-(const Coin& c, int32_t k) { return Coin(c.get() - k); }
    "};
    let rs = quote! {
        assert_eq!(ffi::Coin::new(3).within_unique_ptr().get(), 3);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["Coin"], &[], None),
        make_cpp20_adder(),
        Some(make_checks(vec![make_string_finder(
            ["operator_mul", "operator_mul1", "operator_sub"]
                .into_iter()
                .map(|name| format!("fn {name} (_uhoh : autocxx :: BindingGenerationFailure)"))
                .collect(),
        )])),
        None,
    );
}

/// An operator bindgen generated no function for, as for a deleted one, is
/// noted, a member and a friend alike.
#[test]
fn test_operators_bindgen_declined_are_noted() {
    let hdr = indoc! {"
        #include <cstdint>
        class Shy {
        public:
            Shy() : v(2) {}
            int32_t get() const { return v; }
            int32_t operator+(int32_t k) const = delete;
            friend int32_t operator-(const Shy& s, int32_t k) = delete;
        private:
            int32_t v;
        };
    "};
    let rs = quote! {
        assert_eq!(ffi::Shy::new().within_unique_ptr().get(), 2);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["Shy"], &[], None),
        None,
        Some(make_checks(vec![make_string_finder(
            ["operator_add", "operator_sub"]
                .into_iter()
                .map(|name| format!("fn {name} (_uhoh : autocxx :: BindingGenerationFailure)"))
                .collect(),
        )])),
        None,
    );
}

/// An operator over enumerations and no class is withheld with a note on the
/// enumeration, as is a stream operator writing one.
#[test]
fn test_operators_over_enumerations_are_noted() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <ostream>
        enum class Color : int32_t { Red = 1, Green = 2 };
        inline Color operator|(Color a, Color b) {
            return static_cast<Color>(static_cast<int32_t>(a) | static_cast<int32_t>(b));
        }
        inline Color& operator|=(Color& a, Color b) { a = a | b; return a; }
        inline std::ostream& operator<<(std::ostream& o, Color c) {
            return o << static_cast<int32_t>(c);
        }
        enum Flags : uint32_t { FlagA = 1, FlagB = 2 };
        inline Flags operator~(Flags a) { return static_cast<Flags>(~static_cast<uint32_t>(a)); }
        inline int32_t mix(Color c, Flags f) {
            return static_cast<int32_t>(c) + static_cast<int32_t>(f);
        }
    "};
    let rs = quote! {
        assert_eq!(ffi::mix(ffi::Color::Green, ffi::Flags::FlagB), 4);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["Color", "Flags", "mix"], &[], None),
        None,
        Some(make_checks(vec![make_string_finder(
            [
                "operator_bitor",
                "operator_bitor_assign",
                "write_to",
                "operator_compl",
            ]
            .into_iter()
            .map(|name| format!("fn {name} (_uhoh : autocxx :: BindingGenerationFailure)"))
            .collect(),
        )])),
        None,
    );
}

/// A friend operator template which its namespace declares again gets one
/// note, whichever of the classes befriending it is generated.
#[test]
fn test_friend_operator_template_declared_again_is_noted_once() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Cell {
            int32_t v;
            template <typename T> friend Cell operator+(Cell c, T k);
        };
        struct Hidden {
            template <typename T> friend Cell operator+(Cell c, T k);
        };
        template <typename T> Cell operator+(Cell c, T k) { return Cell{c.v + static_cast<int32_t>(k)}; }
    "};
    let rs = quote! {
        assert_eq!(ffi::Cell { v: 2 }.v, 2);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&[], &["Cell"], None),
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "fn operator_add (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
            ]),
            make_string_absence_finder(vec![
                "fn operator_add1 (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
            ]),
        ])),
        None,
    );
}

/// A class template with only value parameters befriending an operator
/// template leaves the note on the operand's class.
#[test]
fn test_friend_operator_template_of_a_value_parameter_template_is_noted() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Cell {
            int32_t v;
        };
        template <int N> class Slot {
        public:
            Slot() : v(N) {}
            int32_t get() const { return v; }
            template <typename T> friend Cell operator+(Cell c, T k);
        private:
            int32_t v;
        };
        template <typename T> Cell operator+(Cell c, T k) { return Cell{c.v + static_cast<int32_t>(k)}; }
    "};
    let rs = quote! {
        assert_eq!(ffi::Cell { v: 2 }.v, 2);
        assert_eq!(ffi::Slot2::new().get(), 2);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            generate_pod!("Cell")
            concrete!("Slot<2>", Slot2)
            instantiable!("Slot2")
        },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "fn operator_add (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
        ])])),
        None,
    );
}

/// A note on an enumeration is numbered past an enumerator of its name.
#[test]
fn test_operator_note_beside_an_enumerator_of_its_name() {
    let hdr = indoc! {"
        #include <cstdint>
        enum class Mode : uint32_t { operator_bitor = 1, operator_add = 2 };
        inline Mode operator|(Mode a, Mode) { return a; }
        template <typename T> Mode operator+(Mode m, T) { return m; }
        inline uint32_t raw(Mode m) { return static_cast<uint32_t>(m); }
    "};
    let rs = quote! {
        assert_eq!(ffi::raw(ffi::Mode::operator_bitor), 1);
        assert_eq!(ffi::raw(ffi::Mode::operator_add), 2);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["Mode", "raw"], &[], None),
        None,
        Some(make_checks(vec![make_string_finder(
            ["operator_bitor1", "operator_add1"]
                .into_iter()
                .map(|name| format!("fn {name} (_uhoh : autocxx :: BindingGenerationFailure)"))
                .collect(),
        )])),
        None,
    );
}

/// A note on a Rust enum is numbered past the constants bindgen writes for
/// enumerators repeating an earlier one's value, as well as its variants.
#[test]
fn test_operator_note_beside_an_enumerator_alias_of_a_rust_enum() {
    let hdr = indoc! {"
        #include <cstdint>
        enum class Tone : uint32_t { Low = 1, operator_bitor = 1, operator_bitor1 = 1 };
        inline Tone operator|(Tone a, Tone) { return a; }
        inline uint32_t level(Tone t) { return static_cast<uint32_t>(t); }
    "};
    let rs = quote! {
        assert_eq!(ffi::level(ffi::Tone::Low), 1);
        assert_eq!(ffi::level(ffi::Tone::operator_bitor1), 1);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(
            &["Tone", "level"],
            &[],
            Some(quote! { enum_style!(RustifiedEnum, "Tone") }),
        ),
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "fn operator_bitor2 (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
        ])])),
        None,
    );
}

/// An operator template declared in a namespace is noted on the first class
/// or enumeration among its operands; one taking neither is not.
#[test]
fn test_namespace_scope_operator_templates_are_noted() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace geo {
        struct Meters { int32_t v; };
        enum class Unit : int32_t { Metre, Foot };
        template <typename T> Meters operator*(const Meters& m, T k) {
            return Meters{m.v * static_cast<int32_t>(k)};
        }
        template <typename T> Unit operator+(Unit u, T) { return u; }
        template <typename T> T operator-(T a, T) { return a; }
        inline int32_t value(const Meters& m, Unit) { return m.v; }
        }
    "};
    let rs = quote! {
        assert_eq!(ffi::geo::value(&ffi::geo::Meters { v: 3 }, ffi::geo::Unit::Metre), 3);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["geo::Unit", "geo::value"], &["geo::Meters"], None),
        None,
        Some(make_checks(vec![
            make_string_finder(
                ["operator_mul", "operator_add"]
                    .into_iter()
                    .map(|name| format!("fn {name} (_uhoh : autocxx :: BindingGenerationFailure)"))
                    .collect(),
            ),
            make_string_absence_finder(vec![
                "fn operator_sub (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
            ]),
        ])),
        None,
    );
}

/// A hidden friend `operator!=` with no `operator==` beside it is a method of
/// the class its operands name.
#[test]
fn test_hidden_friend_not_equal_is_a_method() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Unlike {
            Unlike(int32_t value) : i(value) {}
            int32_t i;
            friend bool operator!=(const Unlike& a, const Unlike& b) { return a.i != b.i; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let one = ffi::Unlike::new(1).within_unique_ptr();
            let other = ffi::Unlike::new(2).within_unique_ptr();
            assert!(one.operator_ne(&other));
            assert!(!one.operator_ne(&one));
        },
        directives_from_lists(&["Unlike"], &[], None),
        None,
        None,
        None,
    );
}

/// A hidden friend which only an operand of another class could find is
/// withheld with a note on the class it would be a method of.
#[test]
fn test_friend_operator_of_another_class_is_withheld() {
    let hdr = indoc! {"
        #include <cstdint>
        class Target {
        public:
            explicit Target(int32_t value) : v(value) {}
            int32_t get() const { return v; }
        private:
            int32_t v;
        };
        class Helper {
        public:
            Helper() {}
            friend Target operator+(const Target& t, int32_t k) { return Target(t.get() + k); }
        };
    "};
    let rs = quote! {
        assert_eq!(ffi::Target::new(2).within_unique_ptr().get(), 2);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["Target", "Helper"], &[], None),
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "fn operator_add (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
        ])])),
        None,
    );
}

/// A `consteval` operator is withheld with a note, a member, a hidden friend
/// and one at namespace scope alike, postfix ones included.
#[test]
fn test_consteval_operators_are_withheld() {
    let hdr = indoc! {"
        #include <cstdint>
        class Immediate {
        public:
            Immediate() {}
            uint32_t get() const { return 1; }
            consteval int operator+(int n) const { return n; }
            consteval int operator++(int) const { return 0; }
            friend consteval int operator-(const Immediate&, int n) { return n; }
        };
        consteval int operator*(const Immediate&, int n) { return n; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::Immediate::new().within_unique_ptr().get(), 1);
        },
        directives_from_lists(&["Immediate"], &[], None),
        make_cpp20_adder(),
        Some(make_string_finder(
            [
                "operator_add",
                "operator_post_inc",
                "operator_sub",
                "operator_mul",
            ]
            .into_iter()
            .map(|name| format!("fn {name} (_uhoh : autocxx :: BindingGenerationFailure)"))
            .chain(std::iter::once("consteval".to_string()))
            .collect(),
        )),
        None,
    );
}

/// A Rust subclass of a class with a virtual operator gets no override for it;
/// the superclass's own implementation stands, and is bound.
#[test]
fn test_subclass_of_a_class_with_a_virtual_operator() {
    let hdr = indoc! {"
        #include <cstdint>
        class Shape {
        public:
            Shape() {}
            virtual ~Shape() {}
            virtual uint32_t operator+(uint32_t k) const { return area() + k; }
            virtual uint32_t area() const = 0;
        };
        inline uint32_t grown(const Shape& s) { return s + 1; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let obs = MyShape::new_rust_owned(MyShape { a: 3, cpp_peer: Default::default() });
            assert_eq!(ffi::grown(obs.borrow().as_ref()), 4);
            assert_eq!(obs.borrow().as_ref().operator_add(2), 5);
        },
        quote! {
            generate!("Shape")
            generate!("grown")
            subclass!("Shape", MyShape)
        },
        None,
        Some(make_string_absence_finder(vec![
            "operator_add_super".to_string()
        ])),
        Some(quote! {
            use autocxx::subclass::CppSubclass;
            use ffi::Shape_methods;
            #[autocxx::subclass::subclass]
            pub struct MyShape {
                a: u32
            }
            impl Shape_methods for MyShape {
                fn area(&self) -> u32 {
                    self.a
                }
            }
        }),
    );
}

/// `throws!` designates an operator by its C++ name, and its binding returns
/// a `Result`.
#[test]
fn test_throws_designates_an_operator() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <stdexcept>
        class Checked {
        public:
            Checked() {}
            int32_t operator/(int32_t k) const {
                if (k == 0) { throw std::domain_error(\"division by zero\"); }
                return 12 / k;
            }
            int32_t operator%(int32_t k) const { return 12 % k; }
        };
        inline int32_t operator-(const Checked&, int32_t k) {
            if (k < 0) { throw std::domain_error(\"negative\"); }
            return 12 - k;
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let c = ffi::Checked::new().within_unique_ptr();
            assert_eq!(c.operator_div(4).expect("no exception"), 3);
            assert!(c.operator_div(0).is_err());
            assert_eq!(c.operator_sub(2).expect("no exception"), 10);
            assert!(c.operator_sub(-1).is_err());
            assert_eq!(c.operator_rem(5), 2);
        },
        quote! {
            generate!("Checked")
            throws!("Checked::operator/")
            throws!("operator-")
        },
        None,
        None,
        None,
    );
}

/// A reference an operator returns beside several it takes borrows from all of
/// them, so it outlives none: C++ does not say which it points into.
#[test]
fn test_operator_reference_borrows_from_every_reference_operand() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Selector {
            int32_t base;
            const int32_t& operator[](const int32_t& k) const { return k > 0 ? k : base; }
        };
    "};
    let rs = quote! {
        let s = ffi::Selector { base: 4 };
        let k = 7;
        assert_eq!(*s.operator_index(&k), 7);
        assert_eq!(*s.operator_index(&-1), 4);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&[], &["Selector"], None),
        None,
        Some(make_string_finder(vec![
            "fn operator_index < 'a > (self : & 'a output :: Selector , k : & 'a i32) -> & 'a i32"
                .to_string(),
        ])),
        None,
    );
}

/// A mutable reference an operator returns borrows from the mutable references
/// it takes alone: C++ hands one out into a `const` operand only through a
/// `const_cast`.
#[test]
fn test_operator_mutable_reference_borrows_from_mutable_operands() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Total {
            int32_t n;
            Total& operator+=(const Total& o) { n += o.n; return *this; }
        };
    "};
    let rs = quote! {
        let mut t = ffi::Total { n: 1 };
        let mut t = std::pin::Pin::new(&mut t);
        let r = {
            let o = ffi::Total { n: 2 };
            t.as_mut().operator_add_assign(&o)
        };
        assert_eq!(r.n, 3);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&[], &["Total"], None),
        None,
        None,
        None,
    );
}

/// `returns_borrow_from!` names an operand of a non-member operator by the
/// name C++ gives it, the operand the method's receiver stands for included.
#[test]
fn test_borrow_directive_names_the_operand_of_a_reflected_operator() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Value {
            int32_t n;
        };
        inline const int32_t& operator+(const int32_t& lhs, const Value& rhs) { return lhs > 0 ? rhs.n : lhs; }
    "};
    let rs = quote! {
        let v = ffi::Value { n: 3 };
        assert_eq!(*v.operator_radd(&1), 3);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            generate_pod!("Value")
            returns_borrow_from!("Value::operator+", "rhs")
        },
        None,
        Some(make_string_finder(vec![
            "autocxx_gen_this : & 'a Value , lhs : & i32".to_string(),
        ])),
        None,
    );
}

/// The operators a class template declares as members are bound on each
/// instantiation of it, postfix ones included, where their signatures name no
/// template parameter, as for the template's other members.
#[test]
fn test_member_operators_of_a_class_template() {
    let hdr = indoc! {"
        #include <cstdint>
        template <typename T> class Tally {
        public:
            Tally() : v(0), items{1, 2}, tag(nullptr) {}
            int64_t get() const { return v; }
            bool tagged() const { return tag != nullptr; }
            int64_t operator+(int64_t k) const { return v + k; }
            void operator+=(int64_t k) { v += k; }
            int64_t operator-() const { return -v; }
            int64_t operator++() { return ++v; }
            int64_t operator++(int) { return v++; }
            int32_t& operator[](uint32_t i) { return items[i]; }
            Tally& operator--() { --v; return *this; }
        private:
            int64_t v;
            int32_t items[2];
            T* tag;
        };
    "};
    let rs = quote! {
        let mut t = ffi::TallyU8::new();
        assert!(!t.tagged());
        t.pin_mut().operator_add_assign(5);
        assert_eq!(t.get(), 5);
        assert_eq!(t.operator_add(2), 7);
        assert_eq!(t.operator_neg(), -5);
        assert_eq!(t.pin_mut().operator_inc(), 6);
        assert_eq!(t.pin_mut().operator_post_inc(), 6);
        assert_eq!(t.get(), 7);
        *t.pin_mut().operator_index(1) = 9;
        assert_eq!(*t.pin_mut().operator_index(1), 9);
        assert_eq!(t.pin_mut().operator_dec().get(), 6);
        assert_eq!(t.get(), 6);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            concrete!("Tally<uint8_t>", TallyU8)
            instantiable!("TallyU8")
        },
        None,
        None,
        None,
    );
}

/// The same for a class template with a non-type parameter.
#[test]
fn test_member_operators_of_a_class_template_with_a_value_parameter() {
    let hdr = indoc! {"
        #include <cstdint>
        template <int N> class Offset {
        public:
            Offset() : v(0) {}
            int32_t get() const { return v; }
            int32_t operator+(int32_t k) const { return v + k + N; }
            void operator-=(int32_t k) { v -= k; }
            int32_t operator--(int) { return v--; }
        private:
            int32_t v;
        };
    "};
    let rs = quote! {
        let mut o = ffi::Offset16::new();
        assert_eq!(o.operator_add(1), 17);
        o.pin_mut().operator_sub_assign(3);
        assert_eq!(o.pin_mut().operator_post_dec(), -3);
        assert_eq!(o.get(), -4);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            concrete!("Offset<16>", Offset16)
            instantiable!("Offset16")
        },
        None,
        None,
        None,
    );
}

/// A postfix operator of an instantiation is called through a pointer typed
/// with its declaration in the class template, so a specialization declaring
/// it otherwise fails to compile rather than having its result converted.
#[test]
fn test_postfix_operator_of_a_specialization_declared_otherwise() {
    let hdr = indoc! {"
        #include <cstdint>
        template <int N> class Steps {
        public:
            Steps() {}
            int32_t operator++(int) { return N; }
        };
        template <> class Steps<0> {
        public:
            Steps() {}
            int64_t operator++(int) const { return 4294967296LL; }
        };
    "};
    run_test_expect_fail_with_error_ex(
        "",
        hdr,
        quote! {
            let mut s = ffi::Steps0::new();
            assert_eq!(s.pin_mut().operator_post_inc(), 0);
        },
        quote! {
            concrete!("Steps<0>", Steps0)
            instantiable!("Steps0")
        },
        // MSVC reports the failed initialization without naming the variable.
        if cfg!(target_env = "msvc") {
            "cannot convert from"
        } else {
            "autocxx_callee"
        },
    );
}

/// A friend operator of an instantiation is called by name and checked to
/// return what the class template declares, so an explicit specialization
/// declaring it with another return type fails to compile rather than having
/// its result converted.
#[test]
fn test_friend_operator_of_a_specialization_declared_otherwise() {
    let hdr = indoc! {"
        #include <cstdint>
        template <int N> class Steps {
        public:
            Steps() {}
            friend int32_t operator+(const Steps&, int32_t) { return N; }
        };
        template <> class Steps<0> {
        public:
            Steps() {}
            friend int64_t operator+(const Steps&, int32_t) { return 4294967296LL; }
        };
    "};
    run_test_expect_fail_with_error_ex(
        "",
        hdr,
        quote! {
            let s = ffi::Steps0::new();
            assert_eq!(s.operator_add(1), 0);
        },
        quote! {
            concrete!("Steps<0>", Steps0)
            instantiable!("Steps0")
        },
        "operator+",
    );
}

/// The same for a postfix friend, called by name with the `0` it is told
/// apart by.
#[test]
fn test_postfix_friend_of_a_specialization_declared_otherwise() {
    let hdr = indoc! {"
        #include <cstdint>
        template <int N> class Steps {
        public:
            Steps() {}
            friend int32_t operator++(Steps&, int) { return N; }
        };
        template <> class Steps<0> {
        public:
            Steps() {}
            friend int64_t operator++(Steps&, int) { return 4294967296LL; }
        };
    "};
    run_test_expect_fail_with_error_ex(
        "",
        hdr,
        quote! {
            let mut s = ffi::Steps0::new();
            assert_eq!(s.pin_mut().operator_post_inc(), 0);
        },
        quote! {
            concrete!("Steps<0>", Steps0)
            instantiable!("Steps0")
        },
        "operator++",
    );
}

/// A friend operator beside a member of the same operator over the same
/// operands, where the operator expression is ambiguous, is bound all the
/// same, called by name, which finds no member, under a numbered name.
#[test]
fn test_friend_operator_of_a_class_template_beside_a_member() {
    let hdr = indoc! {"
        #include <cstdint>
        template <typename T> class Duo {
        public:
            Duo() : tag(nullptr) {}
            int32_t operator+(int32_t) const { return 1; }
            friend int32_t operator+(const Duo&, int32_t) { return 2; }
            int32_t operator++(int) { return 3; }
            friend int32_t operator++(Duo&, int) { return 4; }
        private:
            T* tag;
        };
    "};
    let rs = quote! {
        let mut d = ffi::DuoU8::new();
        assert_eq!(d.operator_add(0), 1);
        assert_eq!(d.operator_add1(0), 2);
        assert_eq!(d.pin_mut().operator_post_inc(), 3);
        assert_eq!(d.pin_mut().operator_post_inc1(), 4);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            concrete!("Duo<uint8_t>", DuoU8)
            instantiable!("DuoU8")
        },
        None,
        None,
        None,
    );
}

/// A friend operator of a class template in an inline namespace, and one
/// declared `constexpr` or `noexcept`, is bound as any other.
#[test]
fn test_friend_operators_of_a_class_template_in_an_inline_namespace() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace outer {
        inline namespace v1 {
        template <typename T> class Box {
        public:
            Box() : n(5), tag(nullptr) {}
            friend constexpr int32_t operator+(const Box& b, int32_t k) { return b.n + k; }
            friend int32_t operator-(const Box& b, int32_t k) noexcept { return b.n - k; }
        private:
            int32_t n;
            T* tag;
        };
        }
        }
    "};
    let rs = quote! {
        let b = ffi::BoxU8::new();
        assert_eq!(b.operator_add(1), 6);
        assert_eq!(b.operator_sub(1), 4);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            concrete!("outer::Box<uint8_t>", BoxU8)
            instantiable!("BoxU8")
        },
        None,
        None,
        None,
    );
}

/// Member operators of a class template which name the class itself, by its
/// own name or with its own parameters, are bound on an `instantiable!`
/// instantiation and on a class deriving from one, the instantiation standing
/// for that name.
#[test]
fn test_member_operators_of_a_class_template_naming_the_class() {
    let hdr = indoc! {"
        #include <cstdint>
        template <typename T> class Vec2 {
        public:
            Vec2() : x(0), y(0), tag(nullptr) {}
            static Vec2 make(int32_t a, int32_t b) {
                Vec2 v;
                v.x = a;
                v.y = b;
                return v;
            }
            int32_t getx() const { return x; }
            int32_t gety() const { return y; }
            Vec2 operator+(const Vec2& o) const { return make(x + o.x, y + o.y); }
            Vec2& operator+=(const Vec2& o) {
                x += o.x;
                y += o.y;
                return *this;
            }
            Vec2 operator-() const { return make(-x, -y); }
            Vec2<T> operator*(int32_t k) const { return make(x * k, y * k); }
            Vec2 operator++(int) {
                Vec2 old = *this;
                ++x;
                return old;
            }
        private:
            int32_t x;
            int32_t y;
            T* tag;
        };
        class Pos : public Vec2<uint8_t> {
        public:
            Pos() {}
            int32_t sum() const { return getx() + gety(); }
        };
    "};
    let rs = quote! {
        let mut a = ffi::Vec2U8::make(1, 2);
        let b = ffi::Vec2U8::make(3, 4);
        let c = a.operator_add(&b);
        assert_eq!((c.getx(), c.gety()), (4, 6));
        assert_eq!(a.pin_mut().operator_add_assign(&b).getx(), 4);
        assert_eq!(a.gety(), 6);
        let n = c.operator_neg();
        assert_eq!((n.getx(), n.gety()), (-4, -6));
        let m = c.operator_mul(2);
        assert_eq!((m.getx(), m.gety()), (8, 12));
        let old = a.pin_mut().operator_post_inc();
        assert_eq!((old.getx(), a.getx()), (4, 5));
        let mut p = ffi::Pos::new().within_unique_ptr();
        assert_eq!(p.sum(), 0);
        let q = p.operator_add(&b);
        assert_eq!((q.getx(), q.gety()), (3, 4));
        p.pin_mut().operator_add_assign(&b);
        assert_eq!(p.sum(), 7);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            concrete!("Vec2<uint8_t>", Vec2U8)
            instantiable!("Vec2U8")
            generate!("Pos")
        },
        None,
        None,
        None,
    );
}

/// The same for a class template with a value parameter, whose own name is
/// recognised by its injected name, friends included. A friend taking the
/// instantiation by value as its receiver is noted: nothing says whether the
/// instantiation can be copied.
#[test]
fn test_operators_of_a_value_parameter_template_naming_the_class() {
    let hdr = indoc! {"
        #include <cstdint>
        template <int N> class Step {
        public:
            Step() : v(N) {}
            int32_t get() const { return v; }
            Step& operator-=(int32_t k) {
                v -= k;
                return *this;
            }
            Step operator+(const Step& o) const {
                Step r;
                r.v = v + o.v;
                return r;
            }
            friend Step operator-(const Step& s, int32_t k) {
                Step r;
                r.v = s.v - k;
                return r;
            }
            friend Step operator*(Step s, int32_t k) {
                s.v *= k;
                return s;
            }
        private:
            int32_t v;
        };
    "};
    let rs = quote! {
        let mut s = ffi::Step3::new();
        assert_eq!(s.pin_mut().operator_sub_assign(1).get(), 2);
        let t = ffi::Step3::new();
        assert_eq!(s.operator_add(&t).get(), 5);
        assert_eq!(t.operator_sub(1).get(), 2);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            concrete!("Step<3>", Step3)
            instantiable!("Step3")
        },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "fn operator_mul (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
        ])])),
        None,
    );
}

/// A class template's friend `<<` writing it to a stream, and `>>` reading
/// it from one, are the instantiation's `write_to` and `read_from`.
#[test]
fn test_stream_friends_of_a_class_template() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <istream>
        #include <ostream>
        #include <sstream>
        #include <string>
        template <typename T> class Tag {
        public:
            Tag() : n(7), tag(nullptr) {}
            int32_t get() const { return n; }
            friend std::ostream& operator<<(std::ostream& os, const Tag& t) {
                return os << \"tag \" << t.n;
            }
            friend std::istream& operator>>(std::istream& is, Tag& t) { return is >> t.n; }
        private:
            int32_t n;
            T* tag;
        };
        class Text {
        public:
            Text() {}
            Text(const Text&) = delete;
            std::string str() const { return out.str(); }
            std::ostream& output() { return out; }
            std::istream& input() { return in; }
            void feed(const std::string& s) { in.str(s); }
        private:
            std::ostringstream out;
            std::istringstream in;
        };
    "};
    let rs = quote! {
        let mut t = ffi::TagU8::new();
        let mut text = ffi::Text::new().within_unique_ptr();
        t.write_to(text.pin_mut().output());
        assert_eq!(text.str().to_str().expect("utf-8"), "tag 7");
        cxx::let_cxx_string!(number = "42");
        text.pin_mut().feed(&number);
        t.pin_mut().read_from(text.pin_mut().input());
        assert_eq!(t.get(), 42);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            concrete!("Tag<uint8_t>", TagU8)
            instantiable!("TagU8")
            generate!("Text")
        },
        None,
        None,
        None,
    );
}

/// A friend operator of a class template whose operands are none of the
/// instantiation, which nothing autocxx generates is a method of, is noted on
/// the instantiation.
#[test]
fn test_friend_operator_of_a_class_template_over_another_class() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Cell {
            int32_t v;
        };
        template <typename T> class Holder {
        public:
            Holder() : tag(nullptr) {}
            bool tagged() const { return tag != nullptr; }
            friend int32_t operator-(const Cell& c, int32_t k) { return c.v - k; }
        private:
            T* tag;
        };
    "};
    let rs = quote! {
        assert!(!ffi::HolderU8::new().tagged());
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            generate_pod!("Cell")
            concrete!("Holder<uint8_t>", HolderU8)
            instantiable!("HolderU8")
        },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "fn operator_sub (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
        ])])),
        None,
    );
}

/// A member operator of a class template whose Rust name another member of
/// it declares is noted, the member keeping the name.
#[test]
fn test_member_operator_of_a_class_template_beside_a_member_of_its_name() {
    let hdr = indoc! {"
        #include <cstdint>
        template <typename T> class Named {
        public:
            Named() : tag(nullptr) {}
            int32_t operator_add(int32_t k) const { return k + 1; }
            int32_t operator+(int32_t k) const { return k + 2; }
        private:
            T* tag;
        };
    "};
    let rs = quote! {
        assert_eq!(ffi::NamedU8::new().operator_add(1), 2);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            concrete!("Named<uint8_t>", NamedU8)
            instantiable!("NamedU8")
        },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "fn operator_add1 (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
        ])])),
        None,
    );
}

/// A friend operator of a class template is bound on each `instantiable!`
/// instantiation of it, the instantiation standing for the class's own name,
/// and called as the operator expression, which finds it by
/// argument-dependent lookup. One naming a template parameter, and a friend
/// operator template, are noted there instead.
#[test]
fn test_friend_operators_of_a_class_template() {
    let hdr = indoc! {"
        #include <cstdint>
        template <typename T> class Pile {
        public:
            Pile() : n(0), tag(nullptr) {}
            int64_t size() const { return n; }
            bool tagged() const { return tag != nullptr; }
            void grow(int64_t k) { n += k; }
            friend Pile operator+(const Pile& a, const Pile& b) {
                Pile r;
                r.n = a.n + b.n;
                return r;
            }
            friend int64_t operator-(const Pile& a, int64_t k) { return a.n - k; }
            friend int64_t operator*(int64_t k, const Pile<T>& a) { return k * a.n; }
            friend Pile& operator<<=(Pile& a, int64_t k) { a.n <<= k; return a; }
            friend bool operator!(const Pile& a) { return a.n == 0; }
            friend T* operator~(const Pile& a) { return a.tag; }
            template <typename U> friend int64_t operator/(const Pile& a, U k) {
                return a.n / static_cast<int64_t>(k);
            }
        private:
            int64_t n;
            T* tag;
        };
    "};
    let rs = quote! {
        let mut p = ffi::PileU8::new();
        assert!(!p.tagged());
        assert!(p.operator_not());
        p.pin_mut().grow(3);
        let mut q = ffi::PileU8::new();
        q.pin_mut().grow(4);
        let r = p.operator_add(&q);
        assert_eq!(r.size(), 7);
        assert_eq!(r.operator_sub(2), 5);
        assert_eq!(r.operator_rmul(3), 21);
        assert_eq!(q.pin_mut().operator_shl_assign(1).size(), 8);
        assert!(!q.operator_not());
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            concrete!("Pile<uint8_t>", PileU8)
            instantiable!("PileU8")
        },
        None,
        Some(make_checks(vec![make_string_finder(
            ["operator_compl", "operator_div"]
                .into_iter()
                .map(|name| format!("fn {name} (_uhoh : autocxx :: BindingGenerationFailure)"))
                .collect(),
        )])),
        None,
    );
}

/// The friend operators of a class template, parsed as clang parses for the
/// MSVC target, which defers the bodies of templates
/// (`-fdelayed-template-parsing`) and so reports no definition for a friend
/// defined in one. Such a friend is bound all the same, and a deleted one is
/// still noted.
#[test]
fn test_friend_operators_of_a_class_template_with_delayed_template_parsing() {
    let hdr = indoc! {"
        #include <cstdint>
        template <typename T> class Knot {
        public:
            Knot() : n(3), tag(nullptr) {}
            friend int32_t operator+(const Knot& k, int32_t d) { return k.n + d; }
            friend int32_t operator-(const Knot&, int32_t) = delete;
            int32_t operator*(int32_t d) const { return n * d; }
        private:
            int32_t n;
            T* tag;
        };
    "};
    let rs = quote! {
        let k = ffi::KnotU8::new();
        assert_eq!(k.operator_add(4), 7);
        assert_eq!(k.operator_mul(2), 6);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            concrete!("Knot<uint8_t>", KnotU8)
            instantiable!("KnotU8")
        },
        make_bindgen_only_clang_arg_adder(&["-fdelayed-template-parsing"]),
        Some(make_string_finder(vec![
            "fn operator_sub (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
        ])),
        None,
    );
}

#[test]
fn test_operators_of_a_class_template_with_a_value_parameter() {
    let hdr = indoc! {"
        #include <cstdint>
        template <int N> class Offset {
        public:
            Offset() : v(0) {}
            int32_t get() const { return v + N; }
            int32_t operator-(int32_t k) const { return v + N - k; }
            friend int32_t operator+(const Offset& o, int32_t k) { return o.v + k + N; }
        private:
            int32_t v;
        };
    "};
    let rs = quote! {
        let o = ffi::Offset16::new();
        assert_eq!(o.get(), 16);
        assert_eq!(o.operator_sub(6), 10);
        assert_eq!(o.operator_add(4), 20);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            concrete!("Offset<16>", Offset16)
            instantiable!("Offset16")
        },
        None,
        None,
        None,
    );
}

/// A conversion operator to a type with a function type among its template
/// arguments is bound and called, as is one to a qualified pointer level,
/// and the generated C++ names each target from the global namespace as
/// clang spells it.
#[test]
fn test_conversion_operators_to_a_function_value_and_a_qualified_pointer() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <functional>
        class Holder {
        public:
            Holder() : text(\"x\"), texts(&text) {}
            operator std::function<int32_t(int32_t)>() const {
                return [](int32_t v) { return v + 1; };
            }
            operator const char *const *() const { return texts; }
        private:
            const char *text;
            const char *const *texts;
        };
    "};
    let rs = quote! {
        let h = ffi::Holder::new().within_unique_ptr();
        let f = h.to_function();
        assert!(matches!(f.call(4), Ok(5)));
        assert!(!h.to_char().is_null());
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            generate!("Holder")
        },
        None,
        Some(Box::new(CppMatcher::new(
            &[
                "operator ::std::function<int (int)>()",
                "operator const char *const *()",
            ],
            &[],
        ))),
        None,
    );
}

/// No conversion operator autocxx refuses reaches generated C++ in a form
/// which does not compile. A specialization over a value, the least
/// `long long` or `'\xff'` over an `unsigned char`, is a type bindgen does
/// not describe; Rust has no type for a pointer to a member function or a
/// pointer to a data member. Each note says so.
#[test]
fn test_conversion_operators_rust_cannot_name_are_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        template <long long N> class Box {
        public:
            Box() {}
        };
        template <unsigned char N> class Byte {
        public:
            Byte() {}
        };
        struct C {
            int32_t i;
            int32_t f() const { return i; }
        };
        typedef int32_t (C::*Getter)() const;
        class Holder {
        public:
            Holder() {}
            operator Box<(-9223372036854775807LL - 1)>() const { return {}; }
            operator Byte<255>() const { return {}; }
            operator Getter() const { return &C::f; }
            operator int32_t C::*() const { return &C::i; }
            int32_t kept() const { return 1; }
        };
    "};
    let rs = quote! {
        assert_eq!(ffi::Holder::new().within_unique_ptr().kept(), 1);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            generate!("Holder")
        },
        None,
        Some(make_string_finder(
            [
                "C++ declares a conversion operator to Box<(-9223372036854775807LL - 1)> here, which autocxx cannot bind: bindgen could not name this C++ type",
                "C++ declares a conversion operator to Byte<255> here, which autocxx cannot bind: bindgen could not name this C++ type",
                "C++ declares a conversion operator to Getter here, which autocxx cannot bind: This parameter or return is a pointer to member function (int32_t (C::*)() const)",
                "C++ declares a conversion operator to int32_t C::* here, which autocxx cannot bind: This signature or variable mentions a pointer to data member",
            ]
            .map(std::string::ToString::to_string)
            .to_vec(),
        )),
        None,
    );
}

/// A conversion operator to a type with a `restrict` beneath its top level
/// is refused, naming the part: the wrapper returns the Rust type, which
/// has no `restrict`, and g++ converts to it from no type with one. On
/// macOS the headers are read by Apple clang, which drops the `restrict`
/// from the canonical target, and the operator binds and is called; only
/// the note tells the two apart, so the expectation follows the platform.
#[test]
fn test_conversion_operator_to_a_buried_restrict() {
    let hdr = indoc! {"
        #include <cstdint>
        class Holder {
        public:
            Holder() : p(nullptr) {}
            operator int32_t *__restrict *() { return &p; }
            int32_t kept() const { return 1; }
        private:
            int32_t *p;
        };
    "};
    let (rs, checker) = if cfg!(target_vendor = "apple") {
        let rs = quote! {
            let mut h = ffi::Holder::new().within_unique_ptr();
            let p = h.pin_mut().to_int32_t();
            assert!(!p.is_null());
            assert!(unsafe { (*p).is_null() });
        };
        (rs, None)
    } else {
        let rs = quote! {
            assert_eq!(ffi::Holder::new().within_unique_ptr().kept(), 1);
        };
        let note = "it has `int *__restrict`, which the Rust signature has no way to carry";
        (rs, Some(make_string_finder(vec![note.to_string()])))
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            generate!("Holder")
        },
        None,
        checker,
        None,
    );
}

/// Nothing of a private or protected base is bound on the class, however the
/// class names that base, so no member of it takes an operator's name.
#[test]
fn test_operator_names_past_a_base_which_is_not_public() {
    for access in ["private", "protected"] {
        let hdr = format!(
            "#include <cstdint>
            struct on_C {{ void call() {{}} }};
            using on_CT = on_C;
            struct on_E {{ int32_t operator_eq() const {{ return 3; }} }};
            using on_ET = on_E;
            struct on_CP : {access} on_C {{ on_CP() {{}} int32_t operator()() const {{ return 7; }} }};
            struct on_CA : {access} on_CT {{ on_CA() {{}} int32_t operator()() const {{ return 8; }} }};
            struct on_EP : {access} on_E {{ on_EP() {{}} bool operator==(const on_EP&) const {{ return true; }} }};
            struct on_EA : {access} on_ET {{ on_EA() {{}} bool operator==(const on_EA&) const {{ return true; }} }};"
        );
        run_test(
            "",
            &hdr,
            quote! {
                assert_eq!(ffi::on_CP::new().within_unique_ptr().call(), 7);
                assert_eq!(ffi::on_CA::new().within_unique_ptr().call(), 8);
                let plain = ffi::on_EP::new().within_unique_ptr();
                assert!(plain.operator_eq(&plain));
                let alias = ffi::on_EA::new().within_unique_ptr();
                assert!(alias.operator_eq(&alias));
            },
            &["on_C", "on_E", "on_CP", "on_CA", "on_EP", "on_EA"],
            &[],
        );
    }
}

/// A public base's members are bound on the class, so they keep their names
/// there. The call operator is numbered past one and the comparison operator
/// is withheld.
#[test]
fn test_operator_names_past_a_public_base() {
    let hdr = indoc! {"
        #include <cstdint>
        struct op_C { int32_t call() const { return 1; } };
        using op_CT = op_C;
        struct op_E { int32_t operator_eq() const { return 3; } };
        using op_ET = op_E;
        struct op_CP : op_C { op_CP() {} int32_t operator()() const { return 7; } };
        struct op_CA : op_CT { op_CA() {} int32_t operator()() const { return 8; } };
        struct op_EP : op_E { op_EP() {} bool operator==(const op_EP&) const { return true; } };
        struct op_EA : op_ET { op_EA() {} bool operator==(const op_EA&) const { return true; } };
    "};
    run_test(
        "",
        hdr,
        quote! {
            let plain = ffi::op_CP::new().within_unique_ptr();
            assert_eq!((plain.call(), plain.call1()), (1, 7));
            let alias = ffi::op_CA::new().within_unique_ptr();
            assert_eq!((alias.call(), alias.call1()), (1, 8));
            assert_eq!(ffi::op_EP::new().within_unique_ptr().operator_eq(), 3);
            assert_eq!(ffi::op_EA::new().within_unique_ptr().operator_eq(), 3);
        },
        &["op_C", "op_E", "op_CP", "op_CA", "op_EP", "op_EA"],
        &[],
    );
}

/// A using-declaration binds a private base's member on the class, so that
/// member keeps its name. One of another name leaves the operator's alone.
#[test]
fn test_operator_names_past_a_using_declaration() {
    let hdr = indoc! {"
        #include <cstdint>
        struct ou_B {
            int32_t call() const { return 1; }
            int32_t other() const { return 2; }
        };
        using ou_BT = ou_B;
        struct ou_P : private ou_B {
            ou_P() {}
            using ou_B::call;
            int32_t operator()() const { return 7; }
        };
        struct ou_A : private ou_BT {
            ou_A() {}
            using ou_BT::call;
            int32_t operator()() const { return 8; }
        };
        struct ou_O : private ou_B {
            ou_O() {}
            using ou_B::other;
            int32_t operator()() const { return 9; }
        };
        struct ou_D : ou_P {
            ou_D() {}
            int32_t operator()() const { return 10; }
        };
    "};
    run_test(
        "",
        hdr,
        quote! {
            let plain = ffi::ou_P::new().within_unique_ptr();
            assert_eq!((plain.call(), plain.call1()), (1, 7));
            let alias = ffi::ou_A::new().within_unique_ptr();
            assert_eq!((alias.call(), alias.call1()), (1, 8));
            let other = ffi::ou_O::new().within_unique_ptr();
            assert_eq!((other.other(), other.call()), (2, 9));
            assert_eq!(ffi::ou_D::new().within_unique_ptr().call1(), 10);
        },
        &["ou_B", "ou_P", "ou_A", "ou_O", "ou_D"],
        &[],
    );
}

/// A base two levels up is bound on the class only where every step to it is
/// public.
#[test]
fn test_operator_names_past_a_base_two_levels_up() {
    let hdr = indoc! {"
        #include <cstdint>
        struct ot_T { int32_t call() const { return 1; } };
        struct ot_Pub : ot_T {};
        struct ot_Pri : private ot_T {};
        struct ot_PriPub : private ot_Pub { ot_PriPub() {} int32_t operator()() const { return 7; } };
        struct ot_PubPri : ot_Pri { ot_PubPri() {} int32_t operator()() const { return 8; } };
        struct ot_PubPub : ot_Pub { ot_PubPub() {} int32_t operator()() const { return 9; } };
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::ot_PriPub::new().within_unique_ptr().call(), 7);
            assert_eq!(ffi::ot_PubPri::new().within_unique_ptr().call(), 8);
            let public = ffi::ot_PubPub::new().within_unique_ptr();
            assert_eq!((public.call(), public.call1()), (1, 9));
        },
        &[
            "ot_T",
            "ot_Pub",
            "ot_Pri",
            "ot_PriPub",
            "ot_PubPri",
            "ot_PubPub",
        ],
        &[],
    );
}
