// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Overloaded operators other than comparisons, bound as methods named after
//! the operator.

use crate::builder_modifiers::make_cpp20_adder;
use crate::code_checkers::{make_checks, make_string_absence_finder, make_string_finder};
use autocxx_integration_tests::{directives_from_lists, run_test, run_test_ex};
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
