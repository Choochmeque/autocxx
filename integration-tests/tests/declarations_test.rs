// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! What one record of a function's declaration knows and another needs: a
//! using-declared member beside an own member, and a typed pointer to an
//! overload whose return type is itself qualified.

use crate::code_checkers::{make_string_absence_finder, make_string_finder};
use autocxx_integration_tests::{
    directives_from_lists, make_msvc_warning_scope, run_test, run_test_ex,
    run_test_expect_fail_with_error,
};
use indoc::indoc;
use quote::quote;

/// An own member taking `char` does not hide a base's taking `uint32_t`: C++
/// hides only behind the same parameter types, so the base's is bound.
#[test]
fn test_using_declaration_beside_an_own_member_of_another_parameter_type() {
    let hdr = indoc! {"
        #include <cstdint>
        struct dp_B {
            uint32_t pick(uint32_t x) const { return x + 50; }
        };
        struct dp_D : public dp_B {
            using dp_B::pick;
            uint32_t pick(char) const { return 7; }
        };
    "};
    let rs = quote! {
        let d = ffi::dp_D::new().within_unique_ptr();
        assert_eq!(d.pick(0), 7);
        assert_eq!(d.pick1(5), 55);
    };
    run_test("", hdr, rs, &["dp_D"], &[]);
}

/// The same for a class parameter against an arithmetic one, and two classes.
#[test]
fn test_using_declaration_beside_own_members_taking_other_classes() {
    let hdr = indoc! {"
        #include <cstdint>
        struct dp_X { uint32_t v; };
        struct dp_Y { uint32_t v; };
        struct dp_B {
            uint32_t take(const dp_X& x) const { return x.v + 50; }
            uint32_t give(double) const { return 60; }
        };
        struct dp_D : public dp_B {
            using dp_B::take;
            using dp_B::give;
            uint32_t take(const dp_Y& y) const { return y.v + 7; }
            uint32_t give(const dp_Y&) const { return 8; }
        };
    "};
    let rs = quote! {
        let d = ffi::dp_D::new().within_unique_ptr();
        let x = ffi::dp_X { v: 1 };
        assert_eq!(d.take1(&x), 51);
        assert_eq!(d.give1(1.0), 60);
    };
    run_test("", hdr, rs, &["dp_D"], &["dp_X", "dp_Y"]);
}

/// An own `volatile` member is another overload than the base's, which C++
/// does not hide behind it: the base's is bound, the own one refused.
#[test]
fn test_using_declaration_beside_an_own_volatile_member() {
    let hdr = indoc! {"
        #include <cstdint>
        struct dv_B {
            uint32_t pick(uint32_t x) { return x + 50; }
            uint32_t peek(uint32_t x) const { return x + 60; }
        };
        struct dv_D : public dv_B {
            using dv_B::pick;
            using dv_B::peek;
            uint32_t pick(uint32_t x) volatile { return x + 7; }
            uint32_t peek(uint32_t x) const volatile { return x + 8; }
        };
    "};
    let rs = quote! {
        let mut d = ffi::dv_D::new().within_unique_ptr();
        assert_eq!(d.pin_mut().pick1(5), 55);
        assert_eq!(d.peek1(5), 65);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["dv_D"], &[], None),
        None,
        Some(make_string_finder(vec![
            "fn pick (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
            "fn peek (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
        ])),
        None,
    );
}

/// A call by name cannot pick between `f(int)` and `f(int, int = 0)`, so each
/// is called through a pointer of its own type, which writes the `const` C++
/// put on the return type: after a pointer, whose own qualifier it is.
#[test]
fn test_overload_with_const_return_called_through_typed_pointer() {
    let hdr = indoc! {"
        #include <cstdint>
        inline const int32_t dr_f(int32_t a, int32_t b = 0) { return a + b + 1; }
        inline const int32_t dr_f(int32_t a) { return a + 100; }
        struct dr_S {
            int32_t v = 9;
            const int32_t at(int32_t a, int32_t b = 0) const { return a - b; }
            const int32_t at(int32_t a) const { return a + 200; }
            int32_t* const slot(int32_t a, int32_t b = 0) { return a == b ? &v : nullptr; }
            int32_t* const slot(int32_t) { return &v; }
        };
    "};
    let rs = quote! {
        assert_eq!(ffi::dr_f(5, 2), 8);
        assert_eq!(ffi::dr_f1(5), 105);
        let mut s = ffi::dr_S::new().within_unique_ptr();
        assert_eq!(s.at(5, 2), 3);
        assert_eq!(s.at1(5), 205);
        assert!(s.pin_mut().slot(1, 2).is_null());
        assert_eq!(unsafe { *s.pin_mut().slot1(1) }, 9);
    };
    run_test("", hdr, rs, &["dr_f", "dr_S"], &[]);
}

/// A reference return's `const` is its referent's, which its type spells.
#[test]
fn test_overload_with_const_reference_return_called_through_typed_pointer() {
    let hdr = indoc! {"
        #include <cstdint>
        struct dr_R {
            int32_t v = 3;
            const int32_t& get(int32_t a, int32_t b = 0) const { return a == b ? v : v; }
            const int32_t& get(int32_t) const { return v; }
        };
    "};
    let rs = quote! {
        let r = ffi::dr_R::new().within_unique_ptr();
        assert_eq!(*r.get(1, 2), 3);
        assert_eq!(*r.get1(1), 3);
    };
    run_test("", hdr, rs, &["dr_R"], &[]);
}

/// A `const` class result is copied out of the call by a constructor the
/// class may not have, so no typed pointer is made for it, and the overload a
/// call by name cannot pick is refused with a note.
#[test]
fn test_overload_with_const_class_return_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        struct dr_M {
            dr_M() = default;
            dr_M(const dr_M&) = default;
            ~dr_M() {}
        };
        struct dr_T {
            const dr_M make(int32_t a, int32_t b = 0) const { return a == b ? dr_M{} : dr_M{}; }
            const dr_M make(int32_t) const { return dr_M{}; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {},
        directives_from_lists(&["dr_T", "dr_M"], &[], None),
        None,
        Some(make_string_finder(vec![
            "fn make1 (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
        ])),
        None,
    );
}

/// `rust::Str` is a value Rust spells as a reference: its `const` is the
/// result's own, so the overload is refused like a class's.
#[test]
fn test_overload_with_const_rust_str_return_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        #include \"cxx.h\"
        struct dr_U {
            const rust::Str name(int32_t a, int32_t b = 0) const { return a == b ? rust::Str(\"x\") : rust::Str(\"y\"); }
            const rust::Str name(int32_t) const { return rust::Str(\"z\"); }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {},
        directives_from_lists(&["dr_U"], &[], None),
        None,
        Some(make_string_finder(vec![
            "fn name1 (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
        ])),
        None,
    );
}

/// `Box<I>` and `Box<int>` may be one C++ type under two generated names: an
/// own member taking one may hide the base's taking the other.
#[test]
fn test_using_declaration_beside_an_own_member_taking_an_instantiation_leaves_a_note() {
    let hdr = indoc! {"
        #include <cstdint>
        using dq_I = int32_t;
        template <class T> struct dq_Box { T value; };
        struct dq_B2 {
            int32_t pick(const dq_Box<dq_I>&) const { return 1; }
        };
        struct dq_D2 : public dq_B2 {
            using dq_B2::pick;
            int32_t pick(const dq_Box<int32_t>&) const { return 2; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {},
        directives_from_lists(&["dq_D2"], &[], None),
        None,
        Some(make_string_finder(vec![
            "fn pick1 (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
        ])),
        None,
    );
}

/// The same for `volatile` on a returned value.
#[test]
fn test_overload_with_volatile_return_called_through_typed_pointer() {
    let hdr = indoc! {"
        #include <cstdint>
        inline volatile int32_t dr_g(int32_t a, int32_t b = 0) { return a + b + 1; }
        inline volatile int32_t dr_g(int32_t a) { return a + 100; }
    "};
    let rs = quote! {
        assert_eq!(ffi::dr_g(5, 2), 8);
        assert_eq!(ffi::dr_g1(5), 105);
    };
    run_test("", hdr, rs, &["dr_g"], &[]);
}

/// The same for call operators, which share their class.
#[test]
fn test_call_operators_with_const_return_called_through_typed_pointer() {
    let hdr = indoc! {"
        #include <cstdint>
        struct dr_Op {
            const int32_t operator()(int32_t a, int32_t b = 0) const { return a - b; }
            const int32_t operator()(int32_t a) const { return a + 300; }
        };
    "};
    let rs = quote! {
        let op = ffi::dr_Op::new().within_unique_ptr();
        assert_eq!(op.call(5, 2), 3);
        assert_eq!(op.call1(5), 305);
    };
    run_test("", hdr, rs, &["dr_Op"], &[]);
}

/// `int` and `int32_t` may be one C++ type, so an own member taking one may
/// hide the base's taking the other: the base's is not bound beside it.
#[test]
fn test_using_declaration_beside_an_own_member_of_a_maybe_equal_integer_leaves_a_note() {
    let hdr = indoc! {"
        #include <cstdint>
        struct dq_B {
            int32_t pick(int x) const { return x + 50; }
        };
        struct dq_D : public dq_B {
            using dq_B::pick;
            int32_t pick(int32_t x) const { return x + 7; }
        };
    "};
    let rs = quote! {
        let d = ffi::dq_D::new().within_unique_ptr();
        assert_eq!(d.pick(5), 12);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["dq_D"], &[], None),
        None,
        Some(make_string_finder(vec![
            "fn pick1 (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
            "none of those tells an own member of this class apart from the base's here"
                .to_string(),
        ])),
        None,
    );
}

/// `int` and `int32_t` may be one C++ type, so `dd_f(a)` with an `int` may
/// select the overload taking `int32_t` instead of omitting `b`: no form
/// omitting it is bound, and both declarations are.
#[test]
fn test_no_omission_beside_an_overload_of_a_maybe_equal_integer() {
    let hdr = indoc! {"
        #include <cstdint>
        inline int32_t dd_f(int a, int b = 0) { return a + b; }
        inline int32_t dd_f(int32_t a) { return a + 100; }
    "};
    let rs = quote! {
        assert_eq!(ffi::dd_f(autocxx::c_int(5), autocxx::c_int(2)), 7);
        assert_eq!(ffi::dd_f1(5), 105);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["dd_f"], &[], None),
        None,
        Some(make_string_absence_finder(vec![
            "fn dd_f_omit1 (a".to_string()
        ])),
        None,
    );
}

const CONST_RETURN_HDR: &str = indoc! {"
    #include <cstdint>
    #include <memory>
    #include <string>
    struct cr_MoveOnly {
        explicit cr_MoveOnly(int32_t value) : v(new int32_t(value)) {}
        cr_MoveOnly(cr_MoveOnly&&) = default;
        cr_MoveOnly(const cr_MoveOnly&) = delete;
        int32_t get() const { return *v; }
        std::unique_ptr<int32_t> v;
    };
    struct cr_ConstMovable {
        explicit cr_ConstMovable(int32_t value) : v(value) {}
        cr_ConstMovable(const cr_ConstMovable&& other) : v(other.v + 1) {}
        cr_ConstMovable(const cr_ConstMovable&) = delete;
        int32_t get() const { return v; }
        int32_t v;
    };
    struct cr_Copyable {
        explicit cr_Copyable(int32_t value) : v(value) {}
        int32_t get() const { return v; }
        int32_t v;
    };
    inline const cr_MoveOnly cr_make_move_only(int32_t value) { return cr_MoveOnly(value); }
    inline const cr_ConstMovable cr_make_const_movable(int32_t value) {
        return cr_ConstMovable(value);
    }
    inline const cr_Copyable cr_make_copyable(int32_t value) { return cr_Copyable(value); }
    struct cr_Factory {
        const cr_MoveOnly made() const { return cr_MoveOnly(5); }
        int32_t other() const { return 6; }
    };
    struct cr_BothMoves {
        cr_BothMoves(int32_t value) : v(value) {}
        cr_BothMoves(cr_BothMoves&&) = delete;
        cr_BothMoves(const cr_BothMoves&& other) : v(other.v + 10) {}
        cr_BothMoves(const cr_BothMoves&) = delete;
        int32_t get() const { return v; }
        int32_t v;
    };
    inline const cr_BothMoves cr_make_both_moves(int32_t value) { return {value}; }
    struct cr_VolatileCopy {
        cr_VolatileCopy() : v(0) {}
        cr_VolatileCopy(cr_VolatileCopy&&) = default;
        cr_VolatileCopy(const volatile cr_VolatileCopy& other) : v(other.v) {}
        int32_t get() const { return v; }
        int32_t v;
    };
    inline const cr_VolatileCopy cr_make_volatile_copy(int32_t value) {
        cr_VolatileCopy made;
        made.v = value;
        return made;
    }
    struct cr_Forwarding {
        explicit cr_Forwarding(int32_t value) : v(value) {}
        template <typename U> cr_Forwarding(U&& other) : v(other.v + 20) {}
        cr_Forwarding(cr_Forwarding&&) = default;
        cr_Forwarding(const cr_Forwarding&) = delete;
        int32_t get() const { return v; }
        int32_t v;
    };
    inline const cr_Forwarding cr_make_forwarding(int32_t value) { return cr_Forwarding(value); }
    struct cr_OnlyMutableCopy {
        cr_OnlyMutableCopy() = default;
        cr_OnlyMutableCopy(cr_OnlyMutableCopy&) = delete;
    };
    struct cr_ConvertsBack {
        cr_ConvertsBack(int32_t value) : v(value) {}
        operator int32_t() const { return v + 30; }
        int32_t get() const { return v; }
        cr_OnlyMutableCopy m;
        int32_t v;
    };
    inline const cr_ConvertsBack cr_make_converts_back(int32_t value) { return {value}; }
    template <typename T> struct cr_Box {
        T t;
    };
    struct cr_BoxHolder {
        cr_Box<int32_t> box;
        int32_t get() const { return box.t; }
    };
    inline const cr_BoxHolder cr_make_box_holder(int32_t value) {
        cr_BoxHolder holder;
        holder.box.t = value;
        return holder;
    }
    struct cr_StringHolder {
        std::string s;
        int32_t v;
        int32_t get() const { return v; }
    };
    inline const cr_StringHolder cr_make_string_holder(int32_t value) {
        cr_StringHolder holder;
        holder.v = value;
        return holder;
    }
"};

/// A class returned `const` by value is constructed from that `const` object,
/// through `T(const T&&)` where the class declares one and `T(const T&)`
/// otherwise.
#[test]
fn test_const_class_return_constructed_from_a_const_source() {
    let rs = quote! {
        let movable = ffi::cr_make_const_movable(3).within_unique_ptr();
        assert!(movable.get() >= 3);
        let copyable = ffi::cr_make_copyable(4).within_unique_ptr();
        assert_eq!(copyable.get(), 4);
    };
    run_test(
        "",
        CONST_RETURN_HDR,
        rs,
        &[
            "cr_make_const_movable",
            "cr_make_copyable",
            "cr_ConstMovable",
            "cr_Copyable",
        ],
        &[],
    );
}

/// A move-only class returned `const` by value cannot be constructed from the
/// `const` object at C++14, so the function is turned down with a note.
#[test]
fn test_const_move_only_return_is_refused() {
    run_test_expect_fail_with_error(
        "",
        CONST_RETURN_HDR,
        quote! {},
        &["cr_make_move_only", "cr_MoveOnly"],
        &[],
        "returns `const cr_MoveOnly` by value",
    );
}

/// A method doing the same is left out of its class, with the note on it.
#[test]
fn test_const_move_only_method_return_is_refused() {
    let rs = quote! {
        let factory = ffi::cr_Factory::new().within_unique_ptr();
        assert_eq!(factory.other(), 6);
    };
    run_test_ex(
        "",
        CONST_RETURN_HDR,
        rs,
        directives_from_lists(&["cr_Factory", "cr_MoveOnly"], &[], None),
        None,
        Some(make_string_finder(vec![
            "returns `const cr_MoveOnly` by value".to_string(),
        ])),
        None,
    );
}

/// Beside a deleted `T(T&&)`, a declared `T(const T&&)` is still the
/// constructor C++ picks for the `const` object.
#[test]
fn test_const_return_with_both_move_constructors() {
    let rs = quote! {
        let made = ffi::cr_make_both_moves(3).within_unique_ptr();
        // C++14 may elide the call to the constructor it checked.
        assert!(made.get() == 3 || made.get() == 13);
    };
    run_test(
        "",
        CONST_RETURN_HDR,
        rs,
        &["cr_make_both_moves", "cr_BothMoves"],
        &[],
    );
}

/// `T(const volatile T&)` binds to no rvalue, so a class whose only other
/// constructor is `T(T&&)` cannot be made from its `const` result.
#[test]
fn test_const_return_with_only_a_volatile_copy_is_refused() {
    run_test_expect_fail_with_error(
        "",
        CONST_RETURN_HDR,
        quote! {},
        &["cr_make_volatile_copy", "cr_VolatileCopy"],
        &[],
        "returns `const cr_VolatileCopy` by value",
    );
}

/// A class with a member whose type is not fully understood keeps its
/// implicit copy constructor, so its `const` result is bound.
#[test]
fn test_const_return_of_class_with_unanalysed_members() {
    let rs = quote! {
        let boxed = ffi::cr_make_box_holder(7).within_unique_ptr();
        assert_eq!(boxed.get(), 7);
        let strung = ffi::cr_make_string_holder(8).within_unique_ptr();
        assert_eq!(strung.get(), 8);
    };
    run_test(
        "",
        CONST_RETURN_HDR,
        rs,
        &[
            "cr_make_box_holder",
            "cr_BoxHolder",
            "cr_make_string_holder",
            "cr_StringHolder",
        ],
        &[],
    );
}

/// A constructor template may take the `const` object where the class's own
/// copy constructor cannot, so C++ is left to decide.
#[test]
fn test_const_return_of_class_with_a_constructor_template() {
    let rs = quote! {
        let made = ffi::cr_make_forwarding(4).within_unique_ptr();
        assert!(made.get() == 4 || made.get() == 24);
    };
    run_test(
        "",
        CONST_RETURN_HDR,
        rs,
        &["cr_make_forwarding", "cr_Forwarding"],
        &[],
    );
}

/// A deleted implicit copy constructor may be `T(T&)`, which takes no `const`
/// object, so a converting constructor reached through a conversion function
/// may still make the class from it.
#[test]
fn test_const_return_made_through_a_conversion_function() {
    let rs = quote! {
        let made = ffi::cr_make_converts_back(5).within_unique_ptr();
        assert_eq!(made.get(), 35);
    };
    run_test(
        "",
        CONST_RETURN_HDR,
        rs,
        &["cr_make_converts_back", "cr_ConvertsBack"],
        &[],
    );
}

const TWO_MOVES_HDR: &str = indoc! {"
    #include <cstdint>
    struct tm_Plain {
        tm_Plain() : which(0) {}
        tm_Plain(tm_Plain&&) : which(1) {}
        tm_Plain(const tm_Plain&&) : which(2) {}
        tm_Plain(volatile tm_Plain&&) : which(3) {}
        tm_Plain(const volatile tm_Plain&&) : which(4) {}
        uint32_t which;
    };
    struct tm_PlainConst {
        tm_PlainConst() : which(0) {}
        tm_PlainConst(tm_PlainConst&&) : which(1) {}
        tm_PlainConst(const tm_PlainConst&&) : which(2) {}
        uint32_t which;
    };
    struct tm_PlainVolatile {
        tm_PlainVolatile() : which(0) {}
        tm_PlainVolatile(tm_PlainVolatile&&) : which(1) {}
        tm_PlainVolatile(volatile tm_PlainVolatile&&) : which(3) {}
        uint32_t which;
    };
    struct tm_ConstBoth {
        tm_ConstBoth() : which(0) {}
        tm_ConstBoth(const tm_ConstBoth&&) : which(2) {}
        tm_ConstBoth(const volatile tm_ConstBoth&&) : which(4) {}
        uint32_t which;
    };
    struct tm_VolatileBoth {
        tm_VolatileBoth() : which(0) {}
        tm_VolatileBoth(volatile tm_VolatileBoth&&) : which(3) {}
        tm_VolatileBoth(const volatile tm_VolatileBoth&&) : which(4) {}
        uint32_t which;
    };
    struct tm_Ambiguous {
        tm_Ambiguous() : which(0) {}
        tm_Ambiguous(const tm_Ambiguous&&) : which(2) {}
        tm_Ambiguous(volatile tm_Ambiguous&&) : which(3) {}
        uint32_t which;
    };
    struct tm_DeletedPlain {
        tm_DeletedPlain() : which(0) {}
        tm_DeletedPlain(tm_DeletedPlain&&) = delete;
        tm_DeletedPlain(const tm_DeletedPlain&&) : which(2) {}
        tm_DeletedPlain(const volatile tm_DeletedPlain&&) : which(4) {}
        uint32_t which;
    };
    class tm_PrivatePlain {
    public:
        tm_PrivatePlain() : which(0) {}
        tm_PrivatePlain(const tm_PrivatePlain&&) : which(2) {}
        uint32_t which;
    private:
        tm_PrivatePlain(tm_PrivatePlain&&) : which(1) {}
    };
    class tm_ProtectedPlain {
    public:
        tm_ProtectedPlain() : which(0) {}
        tm_ProtectedPlain(const tm_ProtectedPlain&&) : which(2) {}
        uint32_t which;
    protected:
        tm_ProtectedPlain(tm_ProtectedPlain&&) : which(1) {}
    };
    struct tm_Aliased;
    using tm_Moved = tm_Aliased&&;
    using tm_ConstMoved = const tm_Aliased&&;
    struct tm_Aliased {
        tm_Aliased() : which(0) {}
        tm_Aliased(tm_Moved) : which(1) {}
        tm_Aliased(tm_ConstMoved) : which(2) {}
        uint32_t which;
    };
    struct tm_VolatileAliased;
    using tm_VolatileMoved = volatile tm_VolatileAliased&&;
    struct tm_VolatileAliased {
        tm_VolatileAliased() : which(0) {}
        tm_VolatileAliased(tm_VolatileAliased&&) : which(1) {}
        tm_VolatileAliased(tm_VolatileMoved) : which(3) {}
        uint32_t which;
    };
"};

/// Of two or more move constructors, `move_new` calls the one whose source
/// binds a non-`const` rvalue best: the least qualified one.
#[test]
fn test_move_new_calls_the_least_qualified_move_constructor() {
    let rs = quote! {
        let source = ffi::tm_Plain::new().within_box();
        moveit! { let moved = autocxx::moveit::new::mov(source); }
        assert_eq!(moved.which(), 1);
        let source = ffi::tm_PlainConst::new().within_box();
        moveit! { let moved = autocxx::moveit::new::mov(source); }
        assert_eq!(moved.which(), 1);
        let source = ffi::tm_PlainVolatile::new().within_box();
        moveit! { let moved = autocxx::moveit::new::mov(source); }
        assert_eq!(moved.which(), 1);
        let source = ffi::tm_ConstBoth::new().within_box();
        moveit! { let moved = autocxx::moveit::new::mov(source); }
        assert_eq!(moved.which(), 2);
        let source = ffi::tm_VolatileBoth::new().within_box();
        moveit! { let moved = autocxx::moveit::new::mov(source); }
        assert_eq!(moved.which(), 3);
    };
    run_test_ex(
        "",
        TWO_MOVES_HDR,
        rs,
        directives_from_lists(
            &[
                "tm_Plain",
                "tm_PlainConst",
                "tm_PlainVolatile",
                "tm_ConstBoth",
                "tm_VolatileBoth",
            ],
            &[],
            None,
        ),
        None,
        Some(make_string_finder(vec![
            "which calls `T(T&&)`: of the class's move constructors Rust can call, that one's source binds a non-`const` rvalue of the class better than this one's"
                .to_string(),
            "which calls `T(const T&&)`".to_string(),
            "which calls `T(volatile T&&)`".to_string(),
        ])),
        None,
    );
}

/// `T(const T&&)` and `T(volatile T&&)` bind a non-`const` rvalue equally
/// well, so C++ cannot move one and neither is bound as `move_new`.
#[test]
fn test_ambiguous_move_constructors_are_refused() {
    let rs = quote! {
        static_assertions::assert_not_impl_any!(ffi::tm_Ambiguous: autocxx::moveit::MoveNew);
        assert_eq!(ffi::tm_Ambiguous::new().within_unique_ptr().which(), 0);
    };
    run_test_ex(
        "",
        TWO_MOVES_HDR,
        rs,
        directives_from_lists(&["tm_Ambiguous"], &[], None),
        None,
        Some(make_string_finder(vec![
            "Of the class's move constructors Rust can call, `T(const T&&)`, `T(volatile T&&)`, none has a source which binds a non-`const` rvalue of the class better than all the others'"
                .to_string(),
        ])),
        None,
    );
}

/// A deleted, private or protected move constructor takes no part: of the
/// others, `move_new` calls the least qualified.
#[test]
fn test_move_new_beside_a_deleted_or_private_move_constructor() {
    let rs = quote! {
        let source = ffi::tm_DeletedPlain::new().within_box();
        moveit! { let moved = autocxx::moveit::new::mov(source); }
        assert_eq!(moved.which(), 2);
        let source = ffi::tm_PrivatePlain::new().within_box();
        moveit! { let moved = autocxx::moveit::new::mov(source); }
        assert_eq!(moved.which(), 2);
        let source = ffi::tm_ProtectedPlain::new().within_box();
        moveit! { let moved = autocxx::moveit::new::mov(source); }
        assert_eq!(moved.which(), 2);
    };
    run_test(
        "",
        TWO_MOVES_HDR,
        rs,
        &["tm_DeletedPlain", "tm_PrivatePlain", "tm_ProtectedPlain"],
        &[],
    );
}

/// A source named through an alias is ranked as the alias resolves.
#[test]
fn test_move_new_beside_move_constructors_named_through_aliases() {
    let rs = quote! {
        let source = ffi::tm_Aliased::new().within_box();
        moveit! { let moved = autocxx::moveit::new::mov(source); }
        assert_eq!(moved.which(), 1);
    };
    run_test("", TWO_MOVES_HDR, rs, &["tm_Aliased"], &[]);
}

/// A `volatile` source named through an alias cannot be ranked, so neither
/// move constructor is bound as `move_new`.
#[test]
fn test_move_constructor_with_a_volatile_alias_source_is_refused() {
    let rs = quote! {
        static_assertions::assert_not_impl_any!(ffi::tm_VolatileAliased: autocxx::moveit::MoveNew);
        assert_eq!(ffi::tm_VolatileAliased::new().within_unique_ptr().which(), 0);
    };
    run_test_ex(
        "",
        TWO_MOVES_HDR,
        rs,
        directives_from_lists(&["tm_VolatileAliased"], &[], None),
        None,
        Some(make_string_finder(vec![
            "autocxx cannot rank the sources of the class's move constructors Rust can call"
                .to_string(),
        ])),
        None,
    );
}

/// MSVC's C4521 and C4522, several copy constructors and several assignment
/// operators, which is what [`TWO_COPIES_HDR`] declares.
const TWO_COPIES_MSVC_WARNINGS: &[u32] = &[4521, 4522];

const TWO_COPIES_HDR: &str = indoc! {"
    #include <cstdint>
    struct tc_Both {
        tc_Both() : which(0) {}
        tc_Both(const tc_Both&) : which(1) {}
        tc_Both(const volatile tc_Both&) : which(2) {}
        uint32_t which;
    };
    struct tc_All {
        tc_All() : which(0) {}
        tc_All(tc_All&) : which(3) {}
        tc_All(volatile tc_All&) : which(4) {}
        tc_All(const tc_All&) : which(1) {}
        tc_All(const volatile tc_All&) : which(2) {}
        uint32_t which;
    };
    struct tc_MutableBeside {
        tc_MutableBeside() : which(0) {}
        tc_MutableBeside(tc_MutableBeside&) : which(3) {}
        tc_MutableBeside(const volatile tc_MutableBeside&) : which(2) {}
        uint32_t which;
    };
    struct tc_DeletedConst {
        tc_DeletedConst() : which(0) {}
        tc_DeletedConst(const tc_DeletedConst&) = delete;
        tc_DeletedConst(const volatile tc_DeletedConst&) : which(2) {}
        uint32_t which;
    };
    class tc_ProtectedConst {
    public:
        tc_ProtectedConst() : which(0) {}
        tc_ProtectedConst(const volatile tc_ProtectedConst&) : which(2) {}
        uint32_t which;
    protected:
        tc_ProtectedConst(const tc_ProtectedConst&) : which(1) {}
    };
    struct tc_Assigned {
        tc_Assigned() : which(0) {}
        tc_Assigned(const tc_Assigned&) : which(1) {}
        tc_Assigned& operator=(const tc_Assigned&) { which = 11; return *this; }
        tc_Assigned& operator=(const volatile tc_Assigned&) { which = 12; return *this; }
        tc_Assigned& operator=(tc_Assigned&&) { which = 13; return *this; }
        tc_Assigned& operator=(const tc_Assigned&&) { which = 14; return *this; }
        uint32_t which;
    };
"};

/// Of two or more copy constructors, `copy_new` calls the one whose source
/// binds a `const` lvalue best: `T(const T&)` before `T(const volatile T&)`. `T(T&)` and
/// `T(volatile T&)` bind no `const` source and are ordinary constructors.
#[test]
fn test_copy_new_calls_the_least_qualified_copy_constructor() {
    let rs = quote! {
        let source = ffi::tc_Both::new().within_box();
        moveit! { let copied = autocxx::moveit::new::copy(&*source); }
        assert_eq!(copied.which(), 1);
        let source = ffi::tc_All::new().within_box();
        moveit! { let copied = autocxx::moveit::new::copy(&*source); }
        assert_eq!(copied.which(), 1);
        let mut source = ffi::tc_All::new().within_unique_ptr();
        assert_eq!(ffi::tc_All::new1(source.pin_mut()).within_unique_ptr().which(), 3);
        let source = ffi::tc_MutableBeside::new().within_box();
        moveit! { let copied = autocxx::moveit::new::copy(&*source); }
        assert_eq!(copied.which(), 2);
    };
    run_test_ex(
        "",
        TWO_COPIES_HDR,
        rs,
        directives_from_lists(&["tc_Both", "tc_All", "tc_MutableBeside"], &[], None),
        make_msvc_warning_scope(TWO_COPIES_MSVC_WARNINGS),
        Some(make_string_finder(vec![
            "which calls `T(const T&)`: of the class's copy constructors Rust can call, that one's source binds a `const` lvalue of the class better than this one's"
                .to_string(),
        ])),
        None,
    );
}

/// A deleted or protected copy constructor takes no part: `copy_new` calls
/// the other.
#[test]
fn test_copy_new_beside_a_deleted_copy_constructor() {
    let rs = quote! {
        let source = ffi::tc_DeletedConst::new().within_box();
        moveit! { let copied = autocxx::moveit::new::copy(&*source); }
        assert_eq!(copied.which(), 2);
        let source = ffi::tc_ProtectedConst::new().within_box();
        moveit! { let copied = autocxx::moveit::new::copy(&*source); }
        assert_eq!(copied.which(), 2);
    };
    run_test_ex(
        "",
        TWO_COPIES_HDR,
        rs,
        directives_from_lists(&["tc_DeletedConst", "tc_ProtectedConst"], &[], None),
        make_msvc_warning_scope(TWO_COPIES_MSVC_WARNINGS),
        None,
        None,
    );
}

/// Each `operator=` is a method of its own, so several of them are bound side
/// by side. The one taking `const volatile T&` carries a note: the pointer to
/// member it is called through cannot spell its parameter.
#[test]
fn test_several_assignment_operators_are_each_bound() {
    let rs = quote! {
        let source = ffi::tc_Assigned::new().within_unique_ptr();
        let mut target = ffi::tc_Assigned::new().within_unique_ptr();
        target.pin_mut().operator_assign(&source);
        assert_eq!(target.which(), 11);
        target
            .pin_mut()
            .operator_assign2(ffi::tc_Assigned::new().within_unique_ptr());
        assert_eq!(target.which(), 13);
        target
            .pin_mut()
            .operator_assign3(ffi::tc_Assigned::new().within_unique_ptr());
        assert_eq!(target.which(), 14);
    };
    run_test_ex(
        "",
        TWO_COPIES_HDR,
        rs,
        directives_from_lists(&["tc_Assigned"], &[], None),
        make_msvc_warning_scope(TWO_COPIES_MSVC_WARNINGS),
        Some(make_string_finder(vec![
            "autocxx cannot write the C++ type of its parameter 1 exactly".to_string(),
        ])),
        None,
    );
}
