// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The special member functions C++ declares, defaults or deletes for a
//! class, and the bindings autocxx gives it for each.

use crate::builder_modifiers::{make_cpp17_adder, make_cpp20_adder};
use crate::code_checkers::{
    make_checks, make_checks_without_building, make_string_absence_finder, make_string_finder,
    CppMatcher,
};
use autocxx_integration_tests::{
    directives_from_lists, run_test, run_test_ex, run_test_expect_fail_with_errors_ex,
};
use indoc::indoc;
use quote::quote;

/// A class whose base is a specialization of a class template has the
/// special members C++ gives it from the members the template declares with
/// its arguments, as does a class holding one ([class.copy.ctor]/6-10).
#[test]
fn test_special_members_through_a_specialization() {
    let hdr = indoc! {"
        #include <cstdint>
        template <typename T> struct sm_T { T w{}; };
        struct sm_D : sm_T<int32_t> { int32_t get() const { return w + 1; } };
        struct sm_F { sm_T<uint32_t> t; uint32_t get() const { return t.w + 2; } };
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::sm_D::new().within_unique_ptr().get(), 1);
            assert_eq!(ffi::sm_F::new().within_unique_ptr().get(), 2);
            static_assertions::assert_impl_all!(ffi::sm_D: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
            static_assertions::assert_impl_all!(ffi::sm_F: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
        },
        &["sm_D", "sm_F"],
        &[],
    );
}

/// A class whose one member is an instantiation, the template declaring no
/// constructor, copies, moves and destroys that member with the class.
#[test]
fn test_special_members_run_those_of_an_instantiation_member() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <type_traits>
        template <typename T> struct sm_Tmpl { T t; };
        struct sm_HoldsInt { sm_Tmpl<uint32_t> t; };
        inline void sm_set(sm_HoldsInt& holder, uint32_t value) { holder.t.t = value; }
        inline uint32_t sm_get(const sm_HoldsInt& holder) { return holder.t.t; }
        inline int32_t& sm_live_count() { static int32_t live = 0; return live; }
        inline int32_t sm_live() { return sm_live_count(); }
        struct sm_Counted {
            sm_Counted() : value(6) { ++sm_live_count(); }
            sm_Counted(const sm_Counted& other) : value(other.value + 1) { ++sm_live_count(); }
            sm_Counted(sm_Counted&& other) : value(other.value + 10) { ++sm_live_count(); }
            ~sm_Counted() { --sm_live_count(); }
            uint32_t value;
        };
        struct sm_HoldsCounted {
            sm_Tmpl<sm_Counted> t;
            uint32_t get() const { return t.t.value; }
        };
        static_assert(std::is_default_constructible<sm_HoldsInt>::value, \"default\");
        static_assert(std::is_copy_constructible<sm_HoldsInt>::value, \"copy\");
        static_assert(std::is_move_constructible<sm_HoldsInt>::value, \"move\");
        static_assert(std::is_trivially_destructible<sm_HoldsInt>::value, \"destructor\");
    "};
    run_test(
        "",
        hdr,
        quote! {
            let mut int = ffi::sm_HoldsInt::new().within_unique_ptr();
            ffi::sm_set(int.pin_mut(), 5);
            let mut copied = autocxx::moveit::new::copy(&*int).within_unique_ptr();
            assert_eq!(ffi::sm_get(&copied), 5);
            ffi::sm_set(copied.pin_mut(), 7);
            assert_eq!(ffi::sm_get(&int), 5);
            let moved = autocxx::moveit::new::mov(copied).within_unique_ptr();
            assert_eq!(ffi::sm_get(&moved), 7);

            let counted = ffi::sm_HoldsCounted::new().within_unique_ptr();
            assert_eq!((counted.get(), ffi::sm_live()), (6, 1));
            let copied = autocxx::moveit::new::copy(&*counted).within_unique_ptr();
            assert_eq!((copied.get(), ffi::sm_live()), (7, 2));
            let moved = autocxx::moveit::new::mov(copied).within_unique_ptr();
            assert_eq!(moved.get(), 17);
            drop(moved);
            assert_eq!(ffi::sm_live(), 1);
            drop(counted);
            assert_eq!(ffi::sm_live(), 0);
        },
        &[
            "sm_HoldsInt",
            "sm_set",
            "sm_get",
            "sm_live",
            "sm_HoldsCounted",
        ],
        &[],
    );
}

/// What the template's members cannot do, a class built on its
/// specialization cannot either: a `std::unique_ptr` member deletes the copy
/// constructor, and a declared deleted copy constructor deletes it and keeps
/// the move constructor from being declared, so moving selects the deleted
/// copy ([class.copy.ctor]/8, /10).
#[test]
fn test_special_members_a_specialization_deletes() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <memory>
        template <typename T> struct sm_U { std::unique_ptr<T> p; };
        struct sm_DU : sm_U<int32_t> { int32_t get() const { return 3; } };
        struct sm_FU { sm_U<uint32_t> u; int32_t get() const { return 4; } };
        template <typename T> struct sm_NC {
            sm_NC() = default;
            sm_NC(const sm_NC&) = delete;
            T v{};
        };
        struct sm_FNC { sm_NC<int32_t> v; int32_t get() const { return 5; } };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::sm_DU::new().within_unique_ptr().get(), 3);
            assert_eq!(ffi::sm_FU::new().within_unique_ptr().get(), 4);
            assert_eq!(ffi::sm_FNC::new().within_unique_ptr().get(), 5);
            static_assertions::assert_impl_all!(ffi::sm_DU: autocxx::moveit::MoveNew);
            static_assertions::assert_impl_all!(ffi::sm_FU: autocxx::moveit::MoveNew);
            static_assertions::assert_not_impl_any!(ffi::sm_DU: autocxx::moveit::CopyNew);
            static_assertions::assert_not_impl_any!(ffi::sm_FU: autocxx::moveit::CopyNew);
            static_assertions::assert_not_impl_any!(ffi::sm_FNC: autocxx::moveit::CopyNew, autocxx::moveit::MoveNew);
        },
        directives_from_lists(&["sm_DU", "sm_FU", "sm_FNC"], &[], None),
        None,
        None,
        None,
    );
}

/// An argument may make a member an rvalue reference, which deletes the copy
/// constructor ([class.copy.ctor]/10) as one the template declares does.
#[test]
fn test_special_members_of_a_specialization_with_an_rvalue_reference_member() {
    let hdr = indoc! {"
        #include <cstdint>
        template <typename T> struct sm_R { T r; };
        struct sm_HR { sm_R<int32_t&&> s; int32_t get() const { return 8; } };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            static_assertions::assert_impl_all!(ffi::sm_HR: autocxx::moveit::MoveNew);
            static_assertions::assert_not_impl_any!(ffi::sm_HR: autocxx::moveit::CopyNew);
        },
        directives_from_lists(&["sm_HR"], &[], None),
        None,
        Some(make_checks(vec![make_string_absence_finder(vec![
            "sm_HR_new_autocxx".to_string(),
        ])])),
        None,
    );
}

/// A specialization has its template's bases with the arguments in place of
/// the parameters ([temp.inst]/3), so a base which names a parameter is
/// asked about as the specialization it becomes. Where that base's template
/// has an explicit or partial specialization, the substituted base may be
/// one of those, and nothing is claimed. Nor is anything claimed where the
/// base's field does not say what C++ says of it: `sm_C1<const T>` has a
/// const member and so no default constructor, and its field is written
/// `sm_C1<T>`.
#[test]
fn test_special_members_through_a_base_naming_a_parameter() {
    let hdr = indoc! {"
        #include <cstdint>
        template <typename T> struct sm_B1 { T x{}; };
        template <typename T> struct sm_M1 : sm_B1<T> { T y{}; };
        struct sm_D1 : sm_M1<int32_t> { int32_t get() const { return x + y + 9; } };
        template <typename T> struct sm_N { sm_N() {} T x{}; };
        template <> struct sm_N<int32_t> { sm_N() = delete; int32_t x = 0; };
        template <typename T> struct sm_MN : sm_N<T> {};
        struct sm_DN : sm_MN<int32_t> { int32_t get() const { return x; } };
        template <typename T> struct sm_C1 { T a; };
        template <typename T> struct sm_C2 : sm_C1<const T> {};
        struct sm_DC : sm_C2<int32_t> { int32_t get() const { return a; } };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::sm_D1::new().within_unique_ptr().get(), 9);
            static_assertions::assert_impl_all!(ffi::sm_D1: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
        },
        directives_from_lists(&["sm_D1", "sm_DN", "sm_DC"], &[], None),
        None,
        Some(make_checks(vec![make_string_absence_finder(vec![
            "sm_DN_new_autocxx".to_string(),
            "sm_DC_new_autocxx".to_string(),
        ])])),
        None,
    );
}

/// A constructor template is a constructor its class declares, so C++ declares
/// no default constructor beside it ([class.default.ctor]/1). It is never a
/// copy or move constructor ([class.copy.ctor]/5), so those are declared as if
/// it were not there. C++ compiles the body of `sm_CTD()` only when something
/// calls it, so that one is not claimed either.
#[test]
fn test_special_members_through_a_template_with_a_constructor_template() {
    let hdr = indoc! {"
        #include <cstdint>
        template <typename T> struct sm_CT { template <typename U> sm_CT(U) {} T value; };
        struct sm_DCT : sm_CT<int32_t> {};
        struct sm_HCT { sm_CT<int32_t> m; };
        template <typename T> struct sm_CTD {
            sm_CTD() : value(22) {}
            template <typename U> sm_CTD(U) {}
            T value;
        };
        struct sm_DCTD : sm_CTD<int32_t> { int32_t get() const { return value; } };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            static_assertions::assert_impl_all!(ffi::sm_DCT: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
            static_assertions::assert_impl_all!(ffi::sm_HCT: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
            static_assertions::assert_impl_all!(ffi::sm_DCTD: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
        },
        directives_from_lists(&["sm_DCT", "sm_HCT", "sm_DCTD"], &[], None),
        None,
        Some(make_checks(vec![make_string_absence_finder(vec![
            "sm_DCT_new_autocxx".to_string(),
            "sm_HCT_new_autocxx".to_string(),
            "sm_DCTD_new_autocxx".to_string(),
        ])])),
        None,
    );
}

/// A class which declares a constructor template gets no implicit default
/// constructor ([class.default.ctor]/1). `sm_CtDed` has none either, as nothing
/// deduces its template parameter.
#[test]
fn test_no_default_constructor_beside_a_constructor_template() {
    let hdr = indoc! {"
        #include <cstdint>
        struct sm_CtOne { template <typename T> sm_CtOne(T) {} int32_t v = 0; };
        struct sm_CtDed { template <typename T> sm_CtDed(T = {}) {} int32_t v = 0; };
        struct sm_CtRest { template <typename... T> sm_CtRest(int32_t, T...) {} int32_t v = 0; };
        struct sm_DCtOne : sm_CtOne {};
        struct sm_HCtOne { sm_CtOne m; };
        struct sm_CtOwn {
            sm_CtOwn() : v(31) {}
            template <typename... T> sm_CtOwn(T&&...) : v(32) {}
            int32_t get() const { return v; }
            int32_t v;
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            static_assertions::assert_impl_all!(ffi::sm_CtOne: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
            static_assertions::assert_impl_all!(ffi::sm_HCtOne: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
            assert_eq!(ffi::sm_CtOwn::new().within_unique_ptr().get(), 31);
        },
        directives_from_lists(
            &[
                "sm_CtOne",
                "sm_CtDed",
                "sm_CtRest",
                "sm_DCtOne",
                "sm_HCtOne",
                "sm_CtOwn",
            ],
            &[],
            None,
        ),
        None,
        Some(make_checks(vec![make_string_absence_finder(vec![
            "sm_CtOne_new_autocxx".to_string(),
            "sm_CtDed_new_autocxx".to_string(),
            "sm_CtRest_new_autocxx".to_string(),
            "sm_DCtOne_new_autocxx".to_string(),
            "sm_HCtOne_new_autocxx".to_string(),
        ])])),
        None,
    );
}

/// A constructor template each of whose parameters has a default or is a pack
/// is a default constructor, of a class as of a class template. One is offered
/// for a class, where C++ checks it, even where `std::enable_if` may take it
/// away, and claimed through no class template: `sm_CtCon` has no default
/// constructor, and the body of the one of `sm_CtTpl` is compiled on use.
#[test]
fn test_default_constructor_which_is_a_constructor_template() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <type_traits>
        #define SM_PACK typename... T
        struct sm_CtVar {
            template <SM_PACK> sm_CtVar(T&&...) : v(41 + sizeof...(T)) {}
            int32_t get() const { return v; }
            int32_t v;
        };
        struct sm_CtDef {
            template <typename T = int32_t, int32_t N = 42> sm_CtDef(T t = {}, int32_t = 0) : v(N + t) {}
            int32_t get() const { return v; }
            int32_t v;
        };
        template <typename T> struct sm_CtBox { T v; };
        struct sm_CtTem {
            template <template <typename> class C = sm_CtBox> sm_CtTem(C<int32_t> c = {43}) : v(c.v) {}
            int32_t get() const { return v; }
            int32_t v;
        };
        struct sm_CtSfi {
            template <typename... T, typename = typename std::enable_if<(sizeof...(T) < 3)>::type>
            sm_CtSfi(T&&...) : v(44) {}
            int32_t get() const { return v; }
            int32_t v;
        };
        struct sm_DCtVar : sm_CtVar {};
        class sm_CtPro {
        protected:
            template <typename... T> sm_CtPro(T&&...) : v(45) {}
        public:
            int32_t get() const { return v; }
            int32_t v;
        };
        struct sm_DCtPro : sm_CtPro { int32_t got() const { return v; } };
        template <typename T> struct sm_CtTpl {
            template <typename... U> sm_CtTpl(U&&...) : v(46) {}
            int32_t get() const { return v; }
            T v;
        };
        struct sm_DCtTpl : sm_CtTpl<int32_t> { int32_t got() const { return v; } };
        template <typename T> struct sm_CtCon {
            template <typename... U, typename = typename std::enable_if<(sizeof...(U) > 0)>::type>
            sm_CtCon(U&&...) {}
            T v;
        };
        struct sm_DCtCon : sm_CtCon<int32_t> {};
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::sm_CtVar::new().within_unique_ptr().get(), 41);
            assert_eq!(ffi::sm_CtDef::new().within_unique_ptr().get(), 42);
            assert_eq!(ffi::sm_CtTem::new().within_unique_ptr().get(), 43);
            assert_eq!(ffi::sm_CtSfi::new().within_unique_ptr().get(), 44);
            assert_eq!(ffi::sm_DCtPro::new().within_unique_ptr().got(), 45);
            let _ = ffi::sm_DCtVar::new().within_unique_ptr();
        },
        directives_from_lists(
            &[
                "sm_CtVar",
                "sm_CtDef",
                "sm_CtTem",
                "sm_CtSfi",
                "sm_DCtVar",
                "sm_CtPro",
                "sm_DCtPro",
                "sm_DCtTpl",
                "sm_DCtCon",
            ],
            &[],
            None,
        ),
        None,
        Some(make_checks(vec![make_string_absence_finder(vec![
            "sm_CtPro_new_autocxx".to_string(),
            "sm_DCtTpl_new_autocxx".to_string(),
            "sm_DCtCon_new_autocxx".to_string(),
        ])])),
        None,
    );
}

/// Of two constructor templates callable with no arguments, `std::enable_if`
/// may leave one, so a class keeps `new()` for C++ to check.
#[test]
fn test_default_constructor_of_two_constrained_constructor_templates() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <type_traits>
        struct sm_CtTwo {
            template <typename T = int32_t, typename std::enable_if<std::is_integral<T>::value, int>::type = 0>
            sm_CtTwo() : v(47) {}
            template <typename T = int32_t, typename std::enable_if<!std::is_integral<T>::value, int>::type = 0>
            sm_CtTwo() : v(48) {}
            int32_t get() const { return v; }
            int32_t v;
        };
        struct sm_CtOneDel {
            template <typename T = int32_t, typename std::enable_if<!std::is_integral<T>::value, int>::type = 0>
            sm_CtOneDel() = delete;
            template <typename T = int32_t, typename std::enable_if<std::is_integral<T>::value, int>::type = 0>
            sm_CtOneDel() : v(49) {}
            int32_t get() const { return v; }
            int32_t v;
        };
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::sm_CtTwo::new().within_unique_ptr().get(), 47);
            assert_eq!(ffi::sm_CtOneDel::new().within_unique_ptr().get(), 49);
        },
        &["sm_CtTwo", "sm_CtOneDel"],
        &[],
    );
}

/// No default constructor comes from a constructor template which is deleted,
/// or of which a template argument does not exist, or from a constructor
/// deleted for the arguments alone ([temp.expl.spec]/1).
#[test]
fn test_no_default_constructor_from_an_unusable_constructor_template() {
    let hdr = indoc! {"
        #include <cstdint>
        struct sm_CtDel { template <typename U = int32_t> sm_CtDel() = delete; int32_t v = 0; };
        template <typename T> struct sm_CtDelT { template <typename U = int32_t> sm_CtDelT() = delete; T v{}; };
        struct sm_DCtDelT : sm_CtDelT<int32_t> {};
        template <typename T> struct sm_CtMiss {
            template <typename U = int32_t, typename = typename U::missing> sm_CtMiss() {}
            T v{};
        };
        struct sm_DCtMiss : sm_CtMiss<int32_t> {};
        template <typename T> struct sm_CtSpec { sm_CtSpec(); T v{}; };
        template <> sm_CtSpec<int32_t>::sm_CtSpec() = delete;
        struct sm_DCtSpec : sm_CtSpec<int32_t> {};
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            static_assertions::assert_impl_all!(ffi::sm_CtDel: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
            static_assertions::assert_impl_all!(ffi::sm_DCtDelT: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
            static_assertions::assert_impl_all!(ffi::sm_DCtMiss: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
        },
        directives_from_lists(
            &["sm_CtDel", "sm_DCtDelT", "sm_DCtMiss", "sm_DCtSpec"],
            &[],
            None,
        ),
        None,
        Some(make_checks(vec![make_string_absence_finder(vec![
            "sm_CtDel_new_autocxx".to_string(),
            "sm_DCtDelT_new_autocxx".to_string(),
            "sm_DCtMiss_new_autocxx".to_string(),
            "sm_DCtSpec_new_autocxx".to_string(),
        ])])),
        None,
    );
}

/// A `requires` clause on a special member of a class template may leave it out
/// for some arguments, so nothing is claimed for an instantiation.
#[test]
fn test_special_members_through_a_constrained_copy_constructor() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <type_traits>
        template <typename T> struct sm_Req {
            sm_Req() = default;
            sm_Req(const sm_Req&) requires std::is_same_v<T, char> = default;
            sm_Req(sm_Req&&) = delete;
            T v{};
        };
        struct sm_HReq { sm_Req<int32_t> m; };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            static_assertions::assert_not_impl_any!(ffi::sm_HReq: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
        },
        directives_from_lists(&["sm_HReq"], &[], None),
        make_cpp20_adder(),
        None,
        None,
    );
}

/// `T(const T&) = default` is deleted where a member is copied by `M(M&)`,
/// which takes no `const` lvalue ([dcl.fct.def.default]/2), so a class holding
/// one is neither copied nor moved. The class is a template as clang warns of
/// such a copy constructor in any other. C++20, as clang refuses it before.
#[test]
fn test_no_defaulted_const_copy_over_a_member_copied_from_a_mutable_one() {
    let hdr = indoc! {"
        struct sm_MutCopy { sm_MutCopy() {} sm_MutCopy(sm_MutCopy&) {} };
        template <typename T> struct sm_DefConst {
            sm_DefConst() {}
            sm_DefConst(const sm_DefConst&) = default;
            T m;
        };
        struct sm_HoldsDefConst { sm_DefConst<sm_MutCopy> m; };
        struct sm_DerivesDefConst : sm_DefConst<sm_MutCopy> {};
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            static_assertions::assert_not_impl_any!(ffi::sm_HoldsDefConst: autocxx::moveit::CopyNew, autocxx::moveit::MoveNew);
            static_assertions::assert_not_impl_any!(ffi::sm_DerivesDefConst: autocxx::moveit::CopyNew, autocxx::moveit::MoveNew);
        },
        directives_from_lists(&["sm_HoldsDefConst", "sm_DerivesDefConst"], &[], None),
        make_cpp20_adder(),
        None,
        None,
    );
}

/// The same for a class which is no template, by a member and by a base. clang
/// rightly warns of a copy constructor defaulted and deleted at once, so the
/// generated C++ is read and not built.
#[test]
fn test_no_defaulted_const_copy_of_a_class_over_a_member_copied_from_a_mutable_one() {
    let hdr = indoc! {"
        struct sm_Mut { sm_Mut() {} sm_Mut(sm_Mut&) {} };
        struct sm_ByMember {
            sm_ByMember() {}
            sm_ByMember(const sm_ByMember&) = default;
            sm_Mut m;
        };
        struct sm_ByBase : sm_Mut {
            sm_ByBase() {}
            sm_ByBase(const sm_ByBase&) = default;
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {},
        directives_from_lists(&["sm_ByMember", "sm_ByBase"], &[], None),
        make_cpp20_adder(),
        Some(make_checks_without_building(vec![Box::new(
            CppMatcher::new(
                &["::sm_ByMember()", "::sm_ByBase()"],
                &["construct<::sm_ByMember>", "construct<::sm_ByBase>"],
            ),
        )])),
        None,
    );
}

/// Hidden visibility changes nothing: a copy constructor defaulted in its class
/// is defined there, and C++20 deletes this one all the same.
#[cfg(not(target_os = "windows"))]
#[test]
fn test_no_hidden_defaulted_const_copy_over_a_member_copied_from_a_mutable_one() {
    let hdr = indoc! {"
        struct sm_HidMut { sm_HidMut() {} sm_HidMut(sm_HidMut&) {} };
        struct sm_Hid {
            sm_Hid() {}
            __attribute__((visibility(\"hidden\"))) sm_Hid(const sm_Hid&) = default;
            sm_HidMut m;
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {},
        directives_from_lists(&["sm_Hid"], &[], None),
        make_cpp20_adder(),
        Some(make_checks_without_building(vec![Box::new(
            CppMatcher::new(&["::sm_Hid()"], &["construct<::sm_Hid>"]),
        )])),
        None,
    );
}

/// `template <class U> T(U&&)` binds an rvalue more closely than `T(const T&)`
/// ([over.ics.rank]/3.2.3), so where it is deleted or private a `const` member
/// cannot be moved.
#[test]
fn test_no_move_where_a_deleted_constructor_template_takes_the_member() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <memory>
        template <typename T> struct sm_Fwd {
            sm_Fwd() {}
            sm_Fwd(const sm_Fwd&) {}
            template <typename U> sm_Fwd(U&&) = delete;
            T v{};
        };
        struct sm_FwdP {
            sm_FwdP() {}
            sm_FwdP(const sm_FwdP&) {}
            template <typename U> sm_FwdP(U&&) = delete;
        };
        class sm_FwdPri {
        public:
            sm_FwdPri() {}
            sm_FwdPri(const sm_FwdPri&) {}
        private:
            template <typename U> sm_FwdPri(U&&) {}
        };
        template <typename T> struct sm_FwdMv {
            sm_FwdMv() {}
            sm_FwdMv(const sm_FwdMv&&) {}
            template <typename U> sm_FwdMv(U&&) = delete;
            T v{};
        };
        template <typename T> struct sm_FwdCv {
            sm_FwdCv() {}
            sm_FwdCv(const volatile sm_FwdCv&) {}
            template <typename U> sm_FwdCv(const U&) = delete;
            T v{};
        };
        struct sm_HFwd { const sm_Fwd<int32_t> m; std::unique_ptr<int32_t> p; };
        struct sm_HFwdP { const sm_FwdP m; std::unique_ptr<int32_t> p; };
        struct sm_HFwdPri { const sm_FwdPri m; std::unique_ptr<int32_t> p; };
        struct sm_HFwdMv { sm_FwdMv<int32_t> m; };
        struct sm_HFwdCv { sm_FwdCv<int32_t> m; };
        struct sm_FwdCa {
            sm_FwdCa() {}
            sm_FwdCa& operator=(const sm_FwdCa&) { return *this; }
            template <typename U> sm_FwdCa(U&&) = delete;
        };
    "};
    run_test(
        "",
        hdr,
        quote! {
            static_assertions::assert_not_impl_any!(ffi::sm_HFwd: autocxx::moveit::MoveNew);
            static_assertions::assert_not_impl_any!(ffi::sm_HFwdP: autocxx::moveit::MoveNew);
            static_assertions::assert_not_impl_any!(ffi::sm_HFwdPri: autocxx::moveit::MoveNew);
            static_assertions::assert_not_impl_any!(ffi::sm_HFwdMv: autocxx::moveit::MoveNew);
            static_assertions::assert_not_impl_any!(ffi::sm_HFwdCv: autocxx::moveit::CopyNew);
            static_assertions::assert_not_impl_any!(ffi::sm_FwdCa: autocxx::moveit::MoveNew);
            static_assertions::assert_impl_all!(ffi::sm_FwdCa: autocxx::moveit::CopyNew);
        },
        &[
            "sm_HFwd",
            "sm_HFwdP",
            "sm_HFwdPri",
            "sm_HFwdMv",
            "sm_HFwdCv",
            "sm_FwdCa",
        ],
        &[],
    );
}

/// The copy constructor still moves a `const` member where no constructor
/// template binds the member more closely: C++ prefers `T(const T&)` to
/// `T(const U&)` ([over.match.best]/2), and `T(sm_Tag<U>&&)` takes no `T`. What
/// a class's own public `T(U&&)` does is for C++ to check: here it moves.
#[test]
fn test_moving_a_const_member_beside_a_constructor_template() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <memory>
        template <typename U> struct sm_Tag {};
        struct sm_Lv {
            sm_Lv() : v(51) {}
            sm_Lv(const sm_Lv& o) : v(o.v + 1) {}
            template <typename U> sm_Lv(const U&) = delete;
            template <typename U> sm_Lv(sm_Tag<U>&&) = delete;
            int32_t v;
        };
        struct sm_Pub {
            sm_Pub() : v(61) {}
            sm_Pub(const sm_Pub&) : v(0) {}
            template <typename U> sm_Pub(U&& o) : v(o.v + 1) {}
            int32_t v;
        };
        struct sm_HLv {
            sm_HLv() {}
            const sm_Lv m;
            std::unique_ptr<int32_t> p;
            int32_t get() const { return m.v; }
        };
        struct sm_HPub {
            const sm_Pub m;
            std::unique_ptr<int32_t> p;
            int32_t get() const { return m.v; }
        };
    "};
    run_test(
        "",
        hdr,
        quote! {
            autocxx::prelude::moveit! {
                let mut lv = ffi::sm_HLv::new();
                let moved_lv = autocxx::moveit::new::mov(lv);
                let mut held = ffi::sm_HPub::new();
                let moved_held = autocxx::moveit::new::mov(held);
            }
            assert_eq!(moved_lv.get(), 52);
            assert_eq!(moved_held.get(), 62);
        },
        &["sm_HLv", "sm_HPub"],
        &[],
    );
}

/// A member of a class template whose type names a parameter, `sm_NX<T>`, may
/// be a specialization with members of its own once the argument is known, and
/// its field may not say all the argument does: `sm_K<const T>` is written
/// `sm_K<T>` and has no default constructor. Nothing is claimed through one.
/// A member of the parameter's own type or of a standard type is understood.
#[test]
fn test_special_members_through_a_member_naming_a_parameter() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <memory>
        template <typename T> struct sm_NX { sm_NX() {} T x{}; };
        template <> struct sm_NX<int32_t> { sm_NX() = delete; int32_t x = 0; };
        template <typename T> struct sm_MNX { sm_NX<T> m; };
        struct sm_DNX : sm_MNX<int32_t> {};
        template <typename T> struct sm_K { T a; };
        template <typename T> struct sm_MK { sm_K<const T> m; };
        struct sm_HK { sm_MK<int32_t> m; };
        template <typename T> struct sm_MU { std::unique_ptr<T> p; T v[2]{}; };
        struct sm_HU { sm_MU<int32_t> m; int32_t get() const { return m.v[1] + 23; } };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::sm_HU::new().within_unique_ptr().get(), 23);
            static_assertions::assert_impl_all!(ffi::sm_HU: autocxx::moveit::MoveNew);
            static_assertions::assert_not_impl_any!(ffi::sm_HU: autocxx::moveit::CopyNew);
        },
        directives_from_lists(&["sm_DNX", "sm_HK", "sm_HU"], &[], None),
        None,
        Some(make_checks(vec![make_string_absence_finder(vec![
            "sm_DNX_new_autocxx".to_string(),
            "sm_HK_new_autocxx".to_string(),
        ])])),
        None,
    );
}

/// `T(const volatile T&)` copies a `volatile` member and binds to no rvalue
/// ([dcl.init.ref]/5), so a class holding a `const` member with that copy
/// constructor and no move constructor cannot be moved. A class template's
/// takes part in overload resolution as a class's does, but its body is compiled
/// only on use, so no copy is claimed through it.
#[test]
fn test_special_members_through_a_const_volatile_copy() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <memory>
        template <typename T> struct sm_CV { sm_CV() {} sm_CV(const volatile sm_CV&) {} T value{}; };
        struct sm_CVP { sm_CVP() {} sm_CVP(const volatile sm_CVP&) {} int32_t value = 0; };
        struct sm_HVol { volatile sm_CV<int32_t> m; };
        struct sm_HVolP { volatile sm_CVP m; };
        struct sm_HConst { sm_HConst() {} const sm_CV<int32_t> m; std::unique_ptr<int32_t> p; };
        struct sm_HConstP { sm_HConstP() {} const sm_CVP m; std::unique_ptr<int32_t> p; };
    "};
    run_test(
        "",
        hdr,
        quote! {
            static_assertions::assert_impl_all!(ffi::sm_HVolP: autocxx::moveit::CopyNew);
            static_assertions::assert_not_impl_any!(ffi::sm_HVol: autocxx::moveit::CopyNew);
            static_assertions::assert_not_impl_any!(ffi::sm_HConst: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
            static_assertions::assert_not_impl_any!(ffi::sm_HConstP: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
        },
        &["sm_HVol", "sm_HVolP", "sm_HConst", "sm_HConstP"],
        &[],
    );
}

/// An explicit specialization declares members of its own, so the template's
/// are no guide to it, and nothing is claimed.
#[test]
fn test_special_members_of_an_explicit_specialization_are_not_the_templates() {
    let hdr = indoc! {"
        #include <cstdint>
        template <typename T> struct sm_E { T w{}; };
        template <> struct sm_E<char> {
            sm_E() {}
            sm_E(const sm_E&) = delete;
            char w = 0;
        };
        struct sm_DE : sm_E<char> { int32_t get() const { return 6; } };
        struct sm_FE { sm_E<char> e; int32_t get() const { return 7; } };
    "};
    run_test(
        "",
        hdr,
        quote! {
            static_assertions::assert_not_impl_any!(ffi::sm_DE: autocxx::moveit::CopyNew, autocxx::moveit::MoveNew);
            static_assertions::assert_not_impl_any!(ffi::sm_FE: autocxx::moveit::CopyNew, autocxx::moveit::MoveNew);
        },
        &["sm_DE", "sm_FE"],
        &[],
    );
}

/// A `std::vector` member is copied by copying its elements, so the class
/// holding one is copyable where they are.
#[test]
fn test_special_members_through_a_vector_member() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <vector>
        struct sm_A { int32_t v; };
        struct sm_Bag {
            sm_Bag() : items{sm_A{4}, sm_A{5}} {}
            uint32_t size() const { return static_cast<uint32_t>(items.size()); }
            std::vector<sm_A> items;
        };
        struct sm_Ints { std::vector<int32_t> v; };
        struct sm_Ptrs { std::vector<int32_t*> v; };
        struct sm_Nested { std::vector<std::vector<int32_t>> v; };
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::sm_Bag::new().within_unique_ptr().size(), 2);
            static_assertions::assert_impl_all!(ffi::sm_Bag: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
            static_assertions::assert_impl_all!(ffi::sm_Ints: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
            static_assertions::assert_impl_all!(ffi::sm_Ptrs: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
            static_assertions::assert_impl_all!(ffi::sm_Nested: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
        },
        &["sm_Bag", "sm_Ints", "sm_Ptrs", "sm_Nested"],
        &[],
    );
}

/// C++ compiles what a class template provides only when something uses it
/// ([temp.inst]/3): the body of a constructor and a default member initializer.
/// The instantiation declares the member all the same, so nothing is claimed
/// through one: none of what is missing here compiles.
#[test]
fn test_no_special_members_through_a_definition_compiled_on_use() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <utility>
        struct sm_NoCopy { sm_NoCopy() {} sm_NoCopy(const sm_NoCopy&) = delete; };
        struct sm_NoDefault { sm_NoDefault(int32_t) {} };
        template <typename T> struct sm_UCopy {
            sm_UCopy() = default;
            sm_UCopy(const sm_UCopy& other) : value(other.value) {}
            T value;
        };
        template <typename T> struct sm_UMove {
            sm_UMove() = default;
            sm_UMove(sm_UMove&& other) : value(std::move(other.value)) {}
            T value;
        };
        template <typename T> struct sm_UDefault { sm_UDefault() {} T value; };
        template <typename T> struct sm_UVariadic {
            template <typename... U> sm_UVariadic(U&&...) {}
            T value;
        };
        template <typename T> struct sm_UEmpty { T value{}; };
        template <typename T> struct sm_UValue { T value = nullptr; };
        struct sm_HCopy { sm_UCopy<sm_NoCopy> m; };
        struct sm_DCopy : sm_UCopy<sm_NoCopy> {};
        struct sm_HHCopy { sm_HCopy m; };
        struct sm_HMove { sm_UMove<sm_NoCopy> m; };
        struct sm_HDefault { sm_UDefault<sm_NoDefault> m; };
        struct sm_HVariadic { sm_UVariadic<sm_NoDefault> m; };
        struct sm_HEmpty { sm_UEmpty<sm_NoDefault> m; };
        struct sm_HValue { sm_UValue<int32_t> m; };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            static_assertions::assert_not_impl_any!(ffi::sm_HCopy: autocxx::moveit::CopyNew, autocxx::moveit::MoveNew);
            static_assertions::assert_not_impl_any!(ffi::sm_DCopy: autocxx::moveit::CopyNew, autocxx::moveit::MoveNew);
            static_assertions::assert_not_impl_any!(ffi::sm_HHCopy: autocxx::moveit::CopyNew, autocxx::moveit::MoveNew);
            static_assertions::assert_not_impl_any!(ffi::sm_HMove: autocxx::moveit::CopyNew, autocxx::moveit::MoveNew);
            let _ = ffi::sm_HCopy::new().within_unique_ptr();
            let _ = ffi::sm_HHCopy::new().within_unique_ptr();
            let _ = ffi::sm_HMove::new().within_unique_ptr();
            static_assertions::assert_impl_all!(ffi::sm_HDefault: autocxx::moveit::CopyNew, autocxx::moveit::MoveNew);
            static_assertions::assert_impl_all!(ffi::sm_HValue: autocxx::moveit::CopyNew, autocxx::moveit::MoveNew);
        },
        directives_from_lists(
            &[
                "sm_HCopy",
                "sm_DCopy",
                "sm_HHCopy",
                "sm_HMove",
                "sm_HDefault",
                "sm_HVariadic",
                "sm_HEmpty",
                "sm_HValue",
            ],
            &[],
            None,
        ),
        None,
        Some(make_checks(vec![
            make_string_absence_finder(
                ["HDefault", "HVariadic", "HEmpty", "HValue"]
                    .map(|class| format!("sm_{class}_new_autocxx"))
                    .to_vec(),
            ),
            make_string_finder(vec![
                "it uses the copy constructor of its base class `sm_UCopy<sm_NoCopy>`".to_string(),
            ]),
        ])),
        None,
    );
}

/// The note a class gets for a member it is not given names a base which is an
/// instantiation as the header writes it, `uint32_t` staying `uint32_t`.
#[test]
fn test_the_note_on_a_base_names_an_instantiation_as_the_header_does() {
    let hdr = indoc! {"
        #include <cstdint>
        template <typename T> struct sm_NBase { sm_NBase() {} T value; };
        struct sm_NPlain : sm_NBase<uint32_t> {};
        struct sm_NNested : sm_NBase<sm_NBase<uint16_t>> {};
        struct sm_NPointer : sm_NBase<const char*> {};
    "};
    run_test_ex(
        "",
        hdr,
        quote! {},
        directives_from_lists(&["sm_NPlain", "sm_NNested", "sm_NPointer"], &[], None),
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "it uses the default constructor of its base class `sm_NBase<uint32_t>`"
                    .to_string(),
                "it does not understand its base class `sm_NBase<sm_NBase<uint16_t>>`".to_string(),
                "it uses the default constructor of its base class `sm_NBase<const char *>`"
                    .to_string(),
            ]),
            make_string_absence_finder(vec!["unsigned".to_string()]),
        ])),
        None,
    );
}

/// The destructor of a class template is compiled only on use as well, and so
/// is a virtual member function, which the virtual table names. Either keeps a
/// class holding an instantiation from having any special member claimed. No
/// such object can be destroyed here, so what is generated is read alone.
#[test]
fn test_no_special_members_through_an_object_compiled_on_use() {
    let hdr = indoc! {"
        #include <cstdint>
        template <typename T> struct sm_UDestroy { ~sm_UDestroy() { value.missing(); } T value; };
        struct sm_HDestroy { sm_UDestroy<int32_t> m; };
        template <typename T> struct sm_UVirtual { virtual ~sm_UVirtual() = default; virtual void go() { value.missing(); } T value; };
        template <typename T> struct sm_UPure { virtual ~sm_UPure() = default; virtual void go() = 0; T value; };
        template <typename T> struct sm_UOverride : sm_UPure<T> { void go() { this->value.missing(); } };
        struct sm_HVirtual { sm_UVirtual<int32_t> m; };
        struct sm_HOverride { sm_UOverride<int32_t> m; };
        template <typename T> struct sm_UConvert { virtual ~sm_UConvert() = default; virtual operator int32_t() const { return value.missing(); } T value; };
        struct sm_HConvert { sm_UConvert<int32_t> m; };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {},
        directives_from_lists(
            &["sm_HDestroy", "sm_HVirtual", "sm_HOverride", "sm_HConvert"],
            &[],
            None,
        ),
        None,
        Some(make_checks_without_building(vec![Box::new(
            CppMatcher::new(
                &["sm_HDestroy", "sm_HVirtual", "sm_HOverride", "sm_HConvert"],
                &[
                    "construct<::sm_HDestroy>",
                    "construct<::sm_HVirtual>",
                    "construct<::sm_HOverride>",
                    "construct<::sm_HConvert>",
                    "::sm_HDestroy()",
                    "::sm_HVirtual()",
                    "::sm_HOverride()",
                    "::sm_HConvert()",
                ],
            ),
        )])),
        None,
    );
}

/// A class may ask for its special members with `= default`, which uses its
/// members' as an implicit one does. A function returning a `const` object is
/// kept: only what is known to be missing keeps C++ from moving one.
#[test]
fn test_defaulted_special_members_over_a_definition_compiled_on_use() {
    let hdr = indoc! {"
        #include <cstdint>
        struct sm_DefNoCopy { sm_DefNoCopy() {} sm_DefNoCopy(const sm_DefNoCopy&) = delete; };
        template <typename T> struct sm_DefU {
            sm_DefU() = default;
            sm_DefU(const sm_DefU& other) : value(other.value) {}
            T value{};
        };
        struct sm_DefH {
            sm_DefH() = default;
            sm_DefH(const sm_DefH&) = default;
            sm_DefU<sm_DefNoCopy> m;
            int32_t get() const { return 71; }
        };
        struct sm_ConstRet { sm_DefU<int32_t> m; int32_t get() const { return m.value + 72; } };
        inline const sm_ConstRet sm_make_const() { return {}; }
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::sm_DefH::new().within_unique_ptr().get(), 71);
            static_assertions::assert_not_impl_any!(ffi::sm_DefH: autocxx::moveit::CopyNew, autocxx::moveit::MoveNew);
            assert_eq!(ffi::sm_make_const().within_unique_ptr().get(), 72);
        },
        &["sm_DefH", "sm_ConstRet", "sm_make_const"],
        &[],
    );
}

/// C++ checks a default member initializer which depends on no template
/// parameter where it reads the template, and `{}` is the member's default
/// constructor, so these keep the default constructor. One template derives
/// from another instantiation of itself.
#[test]
fn test_default_constructor_beside_a_checked_default_member_initializer() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <string>
        constexpr int32_t sm_kInit = 80;
        enum sm_Mode { sm_ModeA, sm_ModeB };
        template <typename T> struct sm_Init {
            int32_t n = sm_kInit;
            sm_Mode mode = sm_ModeB;
            std::string s = \"{a = b}\";
            T* p = nullptr;
            T value{};
        };
        struct sm_HInit {
            sm_Init<int32_t> m;
            int32_t get() const { return m.n + m.mode + static_cast<int32_t>(m.s.size()); }
        };
        template <int32_t N> struct sm_Chain : sm_Chain<N - 1> { void go() {} int32_t c = 0; };
        template <> struct sm_Chain<0> {};
        struct sm_HChain { sm_Chain<2> m; int32_t get() const { return 81; } };
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::sm_HInit::new().within_unique_ptr().get(), 88);
            static_assertions::assert_impl_all!(ffi::sm_HInit: autocxx::moveit::CopyNew, autocxx::moveit::MoveNew);
        },
        &["sm_HInit", "sm_HChain"],
        &[],
    );
}

/// A parameter a call leaves to its default argument may have a type which does
/// not exist, which takes a constructor template out of overload resolution. The
/// deleted one here then takes no `const` member, which its class's copy
/// constructor moves.
#[test]
fn test_moving_a_const_member_beside_a_constrained_deleted_constructor_template() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <memory>
        struct sm_Sfinae {
            sm_Sfinae() : v(91) {}
            sm_Sfinae(const sm_Sfinae& o) : v(o.v + 1) {}
            template <typename U> sm_Sfinae(U&&, typename U::missing* = nullptr) = delete;
            int32_t v;
        };
        struct sm_Plain {
            sm_Plain() {}
            sm_Plain(const sm_Plain&) {}
            template <typename U> sm_Plain(U&&, int32_t = 0) = delete;
        };
        struct sm_HSfinae {
            const sm_Sfinae m;
            std::unique_ptr<int32_t> p;
            int32_t get() const { return m.v; }
        };
        struct sm_HPlain { const sm_Plain m; std::unique_ptr<int32_t> p; };
    "};
    run_test(
        "",
        hdr,
        quote! {
            autocxx::prelude::moveit! {
                let mut held = ffi::sm_HSfinae::new();
                let moved = autocxx::moveit::new::mov(held);
            }
            assert_eq!(moved.get(), 92);
            static_assertions::assert_not_impl_any!(ffi::sm_HPlain: autocxx::moveit::MoveNew);
        },
        &["sm_HSfinae", "sm_HPlain"],
        &[],
    );
}

/// bindgen writes a `std::atomic` member as a blob of bytes with some
/// standard libraries, and the bytes are not the member: no specialization of
/// `std::atomic` is copied or moved ([atomics.types.generic.general] deletes
/// its copy constructor and declares no move constructor, so moving selects
/// the deleted copy, [class.copy.ctor]/8, /10). A class holding one, however
/// the header spells it, gets neither implicitly.
#[test]
fn test_special_members_of_an_atomic_member() {
    let hdr = indoc! {"
        #include <atomic>
        #include <cstdint>
        using sm_AtomicAlias = std::atomic<uint32_t>;
        struct sm_At { std::atomic<uint32_t> a{3}; uint32_t get() const { return a.load(); } };
        struct sm_AtT { std::atomic_uint32_t a{4}; uint32_t get() const { return a.load(); } };
        struct sm_AtA { sm_AtomicAlias a{5}; uint32_t get() const { return a.load(); } };
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::sm_At::new().within_unique_ptr().get(), 3);
            assert_eq!(ffi::sm_AtT::new().within_unique_ptr().get(), 4);
            assert_eq!(ffi::sm_AtA::new().within_unique_ptr().get(), 5);
            static_assertions::assert_not_impl_any!(ffi::sm_At: autocxx::moveit::CopyNew, autocxx::moveit::MoveNew);
            static_assertions::assert_not_impl_any!(ffi::sm_AtT: autocxx::moveit::CopyNew, autocxx::moveit::MoveNew);
            static_assertions::assert_not_impl_any!(ffi::sm_AtA: autocxx::moveit::CopyNew, autocxx::moveit::MoveNew);
        },
        &["sm_At", "sm_AtT", "sm_AtA"],
        &[],
    );
}

/// A `std::function` is copied, moved and destroyed by calls into the
/// library whatever its signature, so a class holding one, which bindgen
/// writes as a blob, is copyable and movable, and its destructor is not
/// trivial ([class.dtor]/8).
#[test]
fn test_special_members_of_a_function_member() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <functional>
        struct sm_Fn {
            sm_Fn() : f([] { return 10; }) {}
            int32_t call() const { return f(); }
            std::function<int32_t()> f;
        };
    "};
    run_test(
        "",
        hdr,
        quote! {
            let f = ffi::sm_Fn::new().within_unique_ptr();
            assert_eq!(f.call(), 10);
            autocxx::prelude::moveit! {
                let copied = autocxx::moveit::new::copy(unsafe { f.as_cpp_ref().as_ref() });
                let moved = autocxx::moveit::new::mov(copied);
            }
            assert_eq!(moved.call(), 10);
            assert_eq!(f.call(), 10);
            static_assertions::assert_impl_all!(ffi::sm_Fn: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
        },
        &["sm_Fn"],
        &[],
    );
}

/// A class declaring a destructor, or a copy constructor of its own, has no
/// move constructor, and moving it selects the copy constructor. So a class
/// holding one, or deriving from one, still has the move constructor C++
/// declares, which copies that member ([class.copy.ctor]/8, /10).
#[test]
fn test_implicit_move_with_a_copy_only_member() {
    let hdr = indoc! {"
        #include <cstdint>
        struct sm_CopyOnly {
            sm_CopyOnly() : v(11) {}
            sm_CopyOnly(const sm_CopyOnly& other) : v(other.v), copies(other.copies + 1) {}
            int32_t v;
            int32_t copies = 0;
        };
        struct sm_HoldsCopyOnly {
            sm_CopyOnly c;
            int32_t get() const { return c.v; }
            int32_t copies() const { return c.copies; }
        };
        struct sm_DtorOnly { sm_DtorOnly() {} ~sm_DtorOnly() {} };
        struct sm_DerivesDtorOnly : sm_DtorOnly { int32_t get() const { return 12; } };
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::sm_HoldsCopyOnly::new().within_unique_ptr().get(), 11);
            assert_eq!(ffi::sm_DerivesDtorOnly::new().within_unique_ptr().get(), 12);
            static_assertions::assert_impl_all!(ffi::sm_HoldsCopyOnly: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
            static_assertions::assert_impl_all!(ffi::sm_DerivesDtorOnly: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
            let source = ffi::sm_HoldsCopyOnly::new().within_box();
            moveit! { let moved = autocxx::moveit::new::mov(source); }
            assert_eq!(moved.get(), 11);
            assert_eq!(moved.copies(), 1);
        },
        &["sm_HoldsCopyOnly", "sm_DerivesDtorOnly"],
        &[],
    );
}

/// A class whose move constructor is declared deleted cannot be built from
/// an rvalue: overload resolution selects the deleted move. A class holding
/// or deriving from one, or from a member whose move constructor is private,
/// has a defaulted move constructor defined as deleted, which takes no part
/// in overload resolution ([over.match.funcs]/9), so moving it selects its
/// copy constructor and it moves where that is callable. The same holds
/// where the class writes `= default` out, here in a template, as clang warns
/// of a move defaulted and deleted at once in any other class.
#[test]
fn test_moving_past_a_subobject_with_a_deleted_move() {
    let hdr = indoc! {"
        #include <cstdint>
        struct sm_NoMove {
            sm_NoMove() {}
            sm_NoMove(const sm_NoMove&) {}
            sm_NoMove(sm_NoMove&&) = delete;
        };
        struct sm_HoldsNoMove { sm_NoMove m; int32_t get() const { return 13; } };
        struct sm_DerivesNoMove : sm_NoMove { int32_t get() const { return 15; } };
        template <typename T> struct sm_DefMove {
            sm_DefMove() = default;
            sm_DefMove(const sm_DefMove&) = default;
            sm_DefMove(sm_DefMove&&) = default;
            T m;
        };
        struct sm_DerivesDefMove : sm_DefMove<sm_NoMove> { int32_t get() const { return 14; } };
        struct sm_HoldsDefMove { sm_DefMove<sm_NoMove> m; int32_t get() const { return 21; } };
        struct sm_PrivMove {
            sm_PrivMove() {}
            sm_PrivMove(const sm_PrivMove&) {}
        private:
            sm_PrivMove(sm_PrivMove&&) {}
        };
        struct sm_HoldsPrivMove { sm_PrivMove m; int32_t get() const { return 16; } };
    "};
    run_test(
        "",
        hdr,
        quote! {
            static_assertions::assert_impl_all!(ffi::sm_NoMove: autocxx::moveit::CopyNew);
            static_assertions::assert_not_impl_any!(ffi::sm_NoMove: autocxx::moveit::MoveNew);
            static_assertions::assert_impl_all!(ffi::sm_HoldsNoMove: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
            static_assertions::assert_impl_all!(ffi::sm_DerivesNoMove: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
            static_assertions::assert_impl_all!(ffi::sm_DerivesDefMove: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
            static_assertions::assert_impl_all!(ffi::sm_HoldsDefMove: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
            static_assertions::assert_impl_all!(ffi::sm_HoldsPrivMove: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
            let source = ffi::sm_HoldsNoMove::new().within_box();
            moveit! { let moved = autocxx::moveit::new::mov(source); }
            assert_eq!(moved.get(), 13);
            let source = ffi::sm_DerivesNoMove::new().within_box();
            moveit! { let moved = autocxx::moveit::new::mov(source); }
            assert_eq!(moved.get(), 15);
            let source = ffi::sm_DerivesDefMove::new().within_box();
            moveit! { let moved = autocxx::moveit::new::mov(source); }
            assert_eq!(moved.get(), 14);
            let source = ffi::sm_HoldsDefMove::new().within_box();
            moveit! { let moved = autocxx::moveit::new::mov(source); }
            assert_eq!(moved.get(), 21);
            let source = ffi::sm_HoldsPrivMove::new().within_box();
            moveit! { let moved = autocxx::moveit::new::mov(source); }
            assert_eq!(moved.get(), 16);
        },
        &[
            "sm_NoMove",
            "sm_HoldsNoMove",
            "sm_DerivesNoMove",
            "sm_DerivesDefMove",
            "sm_HoldsDefMove",
            "sm_HoldsPrivMove",
        ],
        &[],
    );
}

/// A base which declares a copy constructor and no move constructor is moved
/// by its copy constructor where the derived class may call it: a protected
/// one or a public defaulted one. So a class deriving from such a base and
/// holding a `std::unique_ptr` is movable, though not copyable
/// ([class.copy.ctor]/10, /14). A member's protected copy constructor is no
/// use to the class holding it, and one taking `const volatile T&` is none to
/// any class, as it binds to no rvalue ([dcl.init.ref]/5).
#[test]
fn test_implicit_move_through_a_copy_only_base() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <memory>
        struct sm_ProtCopy {
            sm_ProtCopy() {}
        protected:
            sm_ProtCopy(const sm_ProtCopy&) {}
        };
        struct sm_DerivesProtCopy : sm_ProtCopy {
            std::unique_ptr<int32_t> p;
            int32_t get() const { return 17; }
        };
        struct sm_DefCopy {
            sm_DefCopy() {}
            sm_DefCopy(const sm_DefCopy&) = default;
        };
        struct sm_DerivesDefCopy : sm_DefCopy {
            std::unique_ptr<int32_t> p;
            int32_t get() const { return 18; }
        };
        struct sm_ProtDefCopy {
            sm_ProtDefCopy() {}
        protected:
            sm_ProtDefCopy(const sm_ProtDefCopy&) = default;
        };
        struct sm_DerivesProtDefCopy : sm_ProtDefCopy {
            std::unique_ptr<int32_t> p;
            int32_t get() const { return 19; }
        };
        struct sm_HoldsProtCopy { sm_ProtCopy m; };
        template <typename T> struct sm_VolCopy {
            sm_VolCopy() {}
            sm_VolCopy(const volatile sm_VolCopy&) {}
            T value{};
        };
        struct sm_DerivesVolCopy : sm_VolCopy<int32_t> { std::unique_ptr<int32_t> p; };
        struct sm_HoldsVolCopy { sm_VolCopy<int32_t> m; std::unique_ptr<int32_t> p; };
    "};
    run_test(
        "",
        hdr,
        quote! {
            static_assertions::assert_impl_all!(ffi::sm_DerivesProtCopy: autocxx::moveit::MoveNew);
            static_assertions::assert_impl_all!(ffi::sm_DerivesDefCopy: autocxx::moveit::MoveNew);
            static_assertions::assert_impl_all!(ffi::sm_DerivesProtDefCopy: autocxx::moveit::MoveNew);
            static_assertions::assert_not_impl_any!(ffi::sm_DerivesProtCopy: autocxx::moveit::CopyNew);
            static_assertions::assert_not_impl_any!(ffi::sm_DerivesDefCopy: autocxx::moveit::CopyNew);
            static_assertions::assert_not_impl_any!(ffi::sm_DerivesProtDefCopy: autocxx::moveit::CopyNew);
            static_assertions::assert_not_impl_any!(ffi::sm_HoldsProtCopy: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
            static_assertions::assert_not_impl_any!(ffi::sm_DerivesVolCopy: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
            static_assertions::assert_not_impl_any!(ffi::sm_HoldsVolCopy: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
            let source = ffi::sm_DerivesProtCopy::new().within_box();
            moveit! { let moved = autocxx::moveit::new::mov(source); }
            assert_eq!(moved.get(), 17);
            let source = ffi::sm_DerivesDefCopy::new().within_box();
            moveit! { let moved = autocxx::moveit::new::mov(source); }
            assert_eq!(moved.get(), 18);
            let source = ffi::sm_DerivesProtDefCopy::new().within_box();
            moveit! { let moved = autocxx::moveit::new::mov(source); }
            assert_eq!(moved.get(), 19);
        },
        &[
            "sm_DerivesProtCopy",
            "sm_DerivesDefCopy",
            "sm_DerivesProtDefCopy",
            "sm_HoldsProtCopy",
            "sm_DerivesVolCopy",
            "sm_HoldsVolCopy",
        ],
        &[],
    );
}

/// The copy constructor stands in for no move where a constructor template
/// may bind the rvalue more closely, as `T(U&&)` does ([over.ics.rank]/3.2.3),
/// or where a private defaulted move constructor may be there after all: the
/// `volatile` member of `sm_PrivDefMove` has a constructor which moves it.
#[test]
fn test_no_implicit_move_where_another_constructor_may_be_picked() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <memory>
        struct sm_TplMove {
            sm_TplMove() {}
            sm_TplMove(const sm_TplMove&) {}
            template <typename U> sm_TplMove(U&&) = delete;
        };
        struct sm_HoldsTplMove { sm_TplMove m; std::unique_ptr<int32_t> p; };
        struct sm_DerivesTplMove : sm_TplMove { std::unique_ptr<int32_t> p; };
        struct sm_TplMissing {
            sm_TplMissing() {}
            sm_TplMissing(const sm_TplMissing&) {}
            template <typename U> sm_TplMissing(U&& other) : v(other.missing()) {}
            int32_t v = 0;
        };
        struct sm_HoldsTplMissing { sm_TplMissing m; std::unique_ptr<int32_t> p; };
        struct sm_VolMove {
            sm_VolMove() {}
            sm_VolMove(const volatile sm_VolMove&) {}
            sm_VolMove(volatile sm_VolMove&&) {}
        };
        class sm_PrivDefMove {
        public:
            sm_PrivDefMove() {}
            sm_PrivDefMove(const sm_PrivDefMove&) = default;
            volatile sm_VolMove v;
        private:
            sm_PrivDefMove(sm_PrivDefMove&&) = default;
        };
        struct sm_HoldsPrivDefMove { sm_PrivDefMove m; std::unique_ptr<int32_t> p; };
    "};
    run_test(
        "",
        hdr,
        quote! {
            static_assertions::assert_not_impl_any!(ffi::sm_HoldsTplMove: autocxx::moveit::MoveNew);
            static_assertions::assert_not_impl_any!(ffi::sm_DerivesTplMove: autocxx::moveit::MoveNew);
            static_assertions::assert_not_impl_any!(ffi::sm_HoldsTplMissing: autocxx::moveit::MoveNew);
            static_assertions::assert_not_impl_any!(ffi::sm_PrivDefMove: autocxx::moveit::MoveNew);
            static_assertions::assert_not_impl_any!(ffi::sm_HoldsPrivDefMove: autocxx::moveit::MoveNew);
        },
        &[
            "sm_HoldsTplMove",
            "sm_DerivesTplMove",
            "sm_HoldsTplMissing",
            "sm_PrivDefMove",
            "sm_HoldsPrivDefMove",
        ],
        &[],
    );
}

/// Where a class has no move constructor, `template <class U> T(U&&)` takes an
/// rvalue of it ahead of the copy constructor, so C++ does not delete the move
/// constructor of a class holding one and compiles the template's body for it.
/// The copy constructor of the class holding it does not stand in then. One
/// which certainly takes the rvalue and is deleted or private does delete that
/// move constructor, and the copy constructor moves the class.
#[test]
fn test_no_move_by_the_copy_where_a_constructor_template_takes_the_member() {
    let hdr = indoc! {"
        #include <cstdint>
        struct sm_TakesAny {
            sm_TakesAny() {}
            sm_TakesAny(const sm_TakesAny&) {}
            sm_TakesAny(const volatile sm_TakesAny&) {}
            template <typename U> sm_TakesAny(U&& other) { other.missing(); }
        };
        struct sm_HoldsAny { sm_TakesAny m; };
        struct sm_DerivesAny : sm_TakesAny {};
        struct sm_HoldsHoldsAny { sm_HoldsAny m; };
        struct sm_HoldsVolAny { volatile sm_TakesAny m; };
        template <typename T> struct sm_TakesAnyT {
            sm_TakesAnyT() = default;
            sm_TakesAnyT(const sm_TakesAnyT&) = default;
            template <typename U> sm_TakesAnyT(U&& other) { other.missing(); }
            T v{};
        };
        struct sm_HoldsAnyT { sm_TakesAnyT<int32_t> m; };
        struct sm_DefaultsAny {
            sm_DefaultsAny() = default;
            sm_DefaultsAny(const sm_DefaultsAny&) = default;
            sm_DefaultsAny(sm_DefaultsAny&&) = default;
            sm_TakesAny m;
        };
        struct sm_Refuses {
            sm_Refuses() : v(95) {}
            sm_Refuses(const sm_Refuses& other) : v(other.v + 1) {}
            template <typename U> sm_Refuses(U&&) = delete;
            int32_t v;
        };
        struct sm_HoldsRefuses { sm_Refuses m; int32_t get() const { return m.v; } };
    "};
    run_test(
        "",
        hdr,
        quote! {
            static_assertions::assert_impl_all!(ffi::sm_HoldsAny: autocxx::moveit::CopyNew);
            static_assertions::assert_impl_all!(ffi::sm_DerivesAny: autocxx::moveit::CopyNew);
            static_assertions::assert_impl_all!(ffi::sm_HoldsHoldsAny: autocxx::moveit::CopyNew);
            static_assertions::assert_impl_all!(ffi::sm_HoldsVolAny: autocxx::moveit::CopyNew);
            static_assertions::assert_impl_all!(ffi::sm_HoldsAnyT: autocxx::moveit::CopyNew);
            static_assertions::assert_impl_all!(ffi::sm_DefaultsAny: autocxx::moveit::CopyNew);
            static_assertions::assert_not_impl_any!(ffi::sm_HoldsAny: autocxx::moveit::MoveNew);
            static_assertions::assert_not_impl_any!(ffi::sm_DerivesAny: autocxx::moveit::MoveNew);
            static_assertions::assert_not_impl_any!(ffi::sm_HoldsHoldsAny: autocxx::moveit::MoveNew);
            static_assertions::assert_not_impl_any!(ffi::sm_HoldsVolAny: autocxx::moveit::MoveNew);
            static_assertions::assert_not_impl_any!(ffi::sm_HoldsAnyT: autocxx::moveit::MoveNew);
            static_assertions::assert_not_impl_any!(ffi::sm_DefaultsAny: autocxx::moveit::MoveNew);
            autocxx::prelude::moveit! {
                let mut held = ffi::sm_HoldsRefuses::new();
                let moved = autocxx::moveit::new::mov(held);
            }
            assert_eq!(moved.get(), 96);
        },
        &[
            "sm_HoldsAny",
            "sm_DerivesAny",
            "sm_HoldsHoldsAny",
            "sm_HoldsVolAny",
            "sm_HoldsAnyT",
            "sm_DefaultsAny",
            "sm_HoldsRefuses",
        ],
        &[],
    );
}

/// C++ declares no move constructor for a class declaring a copy assignment
/// operator, but moving one selects its copy
/// constructor ([class.copy.ctor]/8), so it can still be moved, and so can a
/// class holding one or deriving from one. It moves exactly where that copy
/// constructor is callable: one holding a member whose move constructor is
/// deleted still moves, and one holding a `std::unique_ptr` neither moves nor
/// copies, though a move of each member would compile.
#[test]
fn test_copy_assignment_class_moves_by_copying_as_a_member_and_a_base() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <memory>
        struct sm_CA {
            sm_CA() {}
            sm_CA& operator=(const sm_CA&) { return *this; }
            int32_t get() const { return v; }
            void set(int32_t value) { v = value; }
            int32_t v = 14;
        };
        struct sm_HoldsCA {
            sm_CA c;
            void set(int32_t v) { c.v = v; }
            int32_t get() const { return c.v; }
        };
        struct sm_DerivesCA : sm_CA {
            void set(int32_t value) { v = value; }
            int32_t get() const { return v; }
        };
        struct sm_NM {
            sm_NM() {}
            sm_NM(const sm_NM& other) : v(other.v), copies(other.copies + 1) {}
            sm_NM(sm_NM&&) = delete;
            int32_t v = 0;
            int32_t copies = 0;
        };
        struct sm_CAN {
            sm_CAN() {}
            sm_CAN& operator=(const sm_CAN&) { return *this; }
            sm_NM m;
            void set(int32_t v) { m.v = v; }
            int32_t get() const { return m.v; }
            int32_t copies() const { return m.copies; }
        };
        struct sm_CAU {
            sm_CAU() {}
            sm_CAU& operator=(const sm_CAU&) { return *this; }
            std::unique_ptr<int32_t> p;
        };
    "};
    run_test(
        "",
        hdr,
        quote! {
            static_assertions::assert_impl_all!(ffi::sm_CA: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
            static_assertions::assert_impl_all!(ffi::sm_HoldsCA: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
            static_assertions::assert_impl_all!(ffi::sm_DerivesCA: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
            let mut source = ffi::sm_CA::new().within_box();
            source.as_mut().set(42);
            moveit! { let moved = autocxx::moveit::new::mov(source); }
            assert_eq!(moved.get(), 42);
            let mut source = ffi::sm_HoldsCA::new().within_box();
            source.as_mut().set(43);
            moveit! { let moved = autocxx::moveit::new::mov(source); }
            assert_eq!(moved.get(), 43);
            let mut source = ffi::sm_DerivesCA::new().within_box();
            source.as_mut().set(44);
            moveit! { let moved = autocxx::moveit::new::mov(source); }
            assert_eq!(moved.get(), 44);
            static_assertions::assert_impl_all!(ffi::sm_CAN: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
            static_assertions::assert_not_impl_any!(ffi::sm_CAU: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
            let mut source = ffi::sm_CAN::new().within_box();
            source.as_mut().set(45);
            moveit! { let moved = autocxx::moveit::new::mov(source); }
            assert_eq!(moved.get(), 45);
            assert_eq!(moved.copies(), 1);
        },
        &["sm_CA", "sm_HoldsCA", "sm_DerivesCA", "sm_CAN", "sm_CAU"],
        &[],
    );
}

/// With `using B::B;` a class which declares constructors of its own, and so
/// gets no implicit default constructor, is default-constructed by the one
/// it inherits ([namespace.udecl]/3, [class.inhctor.init]). That is C++17's
/// rule (P0136R1): clang and GCC apply it to C++14 as well, MSVC keeps
/// C++14's rule, which inherits no default constructor, so this compiles as
/// C++17.
#[test]
fn test_inherited_default_constructor() {
    let hdr = indoc! {"
        #include <cstdint>
        struct sm_B {
            sm_B() : v(16) {}
            explicit sm_B(uint32_t a) : v(a) {}
            uint32_t v;
        };
        struct sm_Hide : sm_B {
            using sm_B::sm_B;
            explicit sm_Hide(uint32_t a, bool) : sm_B(a * 10) {}
            uint32_t get() const { return v; }
        };
        struct sm_PB {
            explicit sm_PB(uint32_t a) : v(a) {}
            uint32_t v;
        protected:
            sm_PB() : v(0) {}
        };
        struct sm_HideP : sm_PB {
            using sm_PB::sm_PB;
            explicit sm_HideP(uint32_t a, bool) : sm_PB(a) {}
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::sm_Hide::new2().within_unique_ptr().get(), 16);
        },
        directives_from_lists(&["sm_Hide", "sm_HideP"], &[], None),
        make_cpp17_adder(),
        Some(make_checks(vec![make_string_absence_finder(vec![
            "sm_HideP_synthetic_inherited_ctor2".to_string(),
        ])])),
        None,
    );
}

/// A declared copy or move constructor keeps C++ from declaring a default
/// constructor as any other constructor does ([class.default.ctor]/1), deleted
/// or not, so a class declaring one alone inherits its base's.
#[test]
fn test_inherited_default_constructor_beside_a_copy_or_move_constructor() {
    let hdr = indoc! {"
        #include <cstdint>
        struct sm_BD { sm_BD() : v(24) {} uint32_t v; };
        struct sm_OnlyCopy : sm_BD { using sm_BD::sm_BD; sm_OnlyCopy(const sm_OnlyCopy&) = default; };
        struct sm_OnlyMove : sm_BD { using sm_BD::sm_BD; sm_OnlyMove(sm_OnlyMove&&) = default; };
        struct sm_NoCopy : sm_BD { using sm_BD::sm_BD; sm_NoCopy(const sm_NoCopy&) = delete; };
        inline uint32_t sm_read_copy(const sm_OnlyCopy& b) { return b.v; }
        inline uint32_t sm_read_move(const sm_OnlyMove& b) { return b.v; }
        inline uint32_t sm_read_none(const sm_NoCopy& b) { return b.v; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::sm_read_copy(&ffi::sm_OnlyCopy::new1().within_unique_ptr()), 24);
            assert_eq!(ffi::sm_read_move(&ffi::sm_OnlyMove::new1().within_unique_ptr()), 24);
            assert_eq!(ffi::sm_read_none(&ffi::sm_NoCopy::new1().within_unique_ptr()), 24);
        },
        directives_from_lists(
            &[
                "sm_OnlyCopy",
                "sm_OnlyMove",
                "sm_NoCopy",
                "sm_read_copy",
                "sm_read_move",
                "sm_read_none",
            ],
            &[],
            None,
        ),
        make_cpp17_adder(),
        None,
        None,
    );
}

/// A base's `= default` default constructor is deleted where it cannot give
/// a `const` member a value ([class.default.ctor]/2), and a class inherits
/// nothing it can call from one. clang rightly warns of that declaration
/// (`-Wdefaulted-function-deleted`), so the generated C++ is read and not
/// built.
#[test]
fn test_no_inherited_default_constructor_where_the_base_deletes_it() {
    let hdr = indoc! {"
        #include <cstdint>
        struct sm_DelDef {
            explicit sm_DelDef(uint32_t a) : value(a) {}
            sm_DelDef() = default;
            const uint32_t value;
        };
        struct sm_InhDelDef : sm_DelDef {
            using sm_DelDef::sm_DelDef;
            sm_InhDelDef(uint32_t a, bool) : sm_DelDef(a * 10) {}
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {},
        directives_from_lists(&["sm_InhDelDef"], &[], None),
        make_cpp17_adder(),
        Some(make_checks_without_building(vec![Box::new(
            CppMatcher::new(
                &["::sm_InhDelDef(arg1, arg2)", "::sm_InhDelDef(arg1)"],
                &["::sm_InhDelDef()"],
            ),
        )])),
        None,
    );
}

/// `instantiable!` claims a default constructor for the instantiation, which
/// the class template must declare or leave C++ to declare: one declaring
/// only other constructors, or a default constructor deleted or not public,
/// gets none ([class.default.ctor]/1). A template with an explicit
/// specialization is no guide to its instantiations, which may be that
/// specialization ([temp.expl.spec]/6), so the claim stands for them; and
/// two instantiations of one template each keep it. So does one of which the
/// analysis is unsure: of two constrained constructor templates C++ leaves one,
/// and an rvalue reference member has an initializer. Each is destroyed by its
/// destructor, whatever the template says of its constructors.
#[test]
fn test_instantiable_default_constructor_follows_the_template() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <type_traits>
        template <int N> class sm_Hook {
        public:
            sm_Hook() : v(N) {}
            int32_t get() const { return v; }
        private:
            int32_t v;
        };
        template <int N> class sm_NoDef {
        public:
            explicit sm_NoDef(int32_t x) : v(x) {}
            int32_t get() const { return v; }
        private:
            int32_t v;
        };
        template <int N> class sm_PrivDef {
        public:
            int32_t get() const { return N; }
        private:
            sm_PrivDef() {}
        };
        template <int N> class sm_DelDef {
        public:
            sm_DelDef() = delete;
            int32_t get() const { return N; }
        };
        template <int N> class sm_SpecDef {
        public:
            sm_SpecDef() = delete;
            int32_t get() const { return N; }
        };
        template <> class sm_SpecDef<1> {
        public:
            sm_SpecDef() {}
            int32_t get() const { return 1; }
        };
        template <int N> class sm_VarDef {
        public:
            template <typename... T> explicit sm_VarDef(T&&...) {}
            int32_t get() const { return N; }
        };
        template <int N> class sm_ConDef {
        public:
            template <typename... T, typename = typename std::enable_if<(sizeof...(T) < 2)>::type>
            sm_ConDef(T&&...) {}
            int32_t get() const { return N; }
        };
        template <int N> class sm_TwoDef {
        public:
            template <int M = N, typename std::enable_if<M == 7, int>::type = 0> sm_TwoDef() : v(70) {}
            template <int M = N, typename std::enable_if<M != 7, int>::type = 0> sm_TwoDef() : v(71) {}
            int32_t get() const { return v; }
        private:
            int32_t v;
        };
        static int32_t sm_backing = 8;
        template <typename T> class sm_RefDef {
        public:
            T value{};
            int32_t&& ref = static_cast<int32_t&&>(sm_backing);
        };
        struct sm_HoldsRefDef { sm_RefDef<int32_t> m; };
        template <typename T> class sm_CtorSpec {
        public:
            sm_CtorSpec() = delete;
            T v;
        };
        template <> inline sm_CtorSpec<int32_t>::sm_CtorSpec() : v(9) {}
        template <int N> class sm_OneDef {
        public:
            template <typename T> explicit sm_OneDef(T) {}
            int32_t get() const { return N; }
        };
        template <typename T> class sm_SpecType {
        public:
            sm_SpecType() = delete;
            T v;
        };
        template <> class sm_SpecType<int32_t> {
        public:
            sm_SpecType() : v(24) {}
            int32_t get() const { return v; }
            int32_t v;
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::Hook2::new().get(), 2);
            assert_eq!(ffi::Hook3::new().get(), 3);
            assert_eq!(ffi::SpecDef1::new().get(), 1);
            assert_eq!(ffi::VarDef4::new().get(), 4);
            assert_eq!(ffi::ConDef5::new().get(), 5);
            assert_eq!(ffi::TwoDef7::new().get(), 70);
            assert_eq!(ffi::TwoDef8::new().get(), 71);
            assert!(!ffi::RefDefInt::new().is_null());
            assert!(!ffi::CtorSpecInt::new().is_null());
            assert!(!ffi::SpecTypeInt::new().is_null());
            static_assertions::assert_impl_all!(ffi::VarDef4: Drop);
            static_assertions::assert_impl_all!(ffi::ConDef5: Drop);
            static_assertions::assert_impl_all!(ffi::OneDef6: Drop);
            static_assertions::assert_impl_all!(ffi::TwoDef7: Drop);
            static_assertions::assert_impl_all!(ffi::RefDefInt: Drop);
            static_assertions::assert_impl_all!(ffi::SpecTypeInt: Drop);
            static_assertions::assert_impl_all!(ffi::Hook2: Drop);
            static_assertions::assert_impl_all!(ffi::Hook3: Drop);
            static_assertions::assert_impl_all!(ffi::SpecDef1: Drop);
            static_assertions::assert_impl_all!(ffi::NoDef2: Drop);
            static_assertions::assert_impl_all!(ffi::PrivDef2: Drop);
            static_assertions::assert_impl_all!(ffi::DelDef2: Drop);
        },
        quote! {
            concrete!("sm_Hook<2>", Hook2)
            instantiable!("Hook2")
            concrete!("sm_Hook<3>", Hook3)
            instantiable!("Hook3")
            concrete!("sm_SpecDef<1>", SpecDef1)
            instantiable!("SpecDef1")
            concrete!("sm_SpecType<int32_t>", SpecTypeInt)
            instantiable!("SpecTypeInt")
            concrete!("sm_VarDef<4>", VarDef4)
            instantiable!("VarDef4")
            concrete!("sm_ConDef<5>", ConDef5)
            instantiable!("ConDef5")
            concrete!("sm_TwoDef<7>", TwoDef7)
            instantiable!("TwoDef7")
            concrete!("sm_TwoDef<8>", TwoDef8)
            instantiable!("TwoDef8")
            generate!("sm_HoldsRefDef")
            concrete!("sm_RefDef<int32_t>", RefDefInt)
            instantiable!("RefDefInt")
            concrete!("sm_CtorSpec<int32_t>", CtorSpecInt)
            instantiable!("CtorSpecInt")
            concrete!("sm_OneDef<6>", OneDef6)
            instantiable!("OneDef6")
            concrete!("sm_NoDef<2>", NoDef2)
            instantiable!("NoDef2")
            concrete!("sm_PrivDef<2>", PrivDef2)
            instantiable!("PrivDef2")
            concrete!("sm_DelDef<2>", DelDef2)
            instantiable!("DelDef2")
        },
        None,
        Some(make_checks(vec![make_string_absence_finder(vec![
            "OneDef6_new_autocxx".to_string(),
            "NoDef2_new_autocxx".to_string(),
            "PrivDef2_new_autocxx".to_string(),
            "DelDef2_new_autocxx".to_string(),
        ])])),
        None,
    );
}

/// The claim for a template with an explicit specialization is the user's, and
/// the C++ compiler checks it: a specialization deleting the default
/// constructor its template has fails the build, naming that constructor.
#[test]
fn test_instantiable_claim_for_a_specialization_is_checked_by_cpp() {
    let hdr = indoc! {"
        #include <cstdint>
        template <typename T> class sm_SpecDel {
        public:
            sm_SpecDel() {}
            T v{};
        };
        template <> class sm_SpecDel<int32_t> {
        public:
            sm_SpecDel() = delete;
            int32_t v;
        };
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! {
            concrete!("sm_SpecDel<int32_t>", SpecDelInt)
            instantiable!("SpecDelInt")
        },
        None,
        &["CppBuild", "sm_SpecDel", "deleted"],
    );
}

/// `rust::Str` is copied and moved by its defaulted copy constructor, and has
/// a default constructor, in an array as on its own. Default-initializing one
/// gives it a value, so a `const` one keeps its class's default constructor
/// ([class.default.ctor]/2.4).
#[test]
fn test_special_members_with_rust_str_members() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <cxx.h>
        struct sm_Strs {
            rust::Str m[3];
            void set() { m[0] = \"zero\"; m[1] = \"first\"; m[2] = \"second\"; }
            uint32_t lengths() const {
                return static_cast<uint32_t>(m[0].size() * 100 + m[1].size() * 10 + m[2].size());
            }
        };
        struct sm_Str1 {
            rust::Str m;
            void set() { m = \"single\"; }
            rust::Str get() const { return m; }
        };
        struct sm_ConstStr { const rust::Str m; bool empty() const { return m.empty(); } };
        struct sm_HoldsConstStr1 { const sm_Str1 m; bool empty() const { return m.m.empty(); } };
    "};
    run_test(
        "",
        hdr,
        quote! {
            let mut strs = ffi::sm_Strs::new().within_box();
            assert_eq!(strs.lengths(), 0);
            strs.as_mut().set();
            moveit! {
                let copied = autocxx::moveit::new::copy(strs.as_ref());
                let moved = autocxx::moveit::new::mov(strs);
            }
            assert_eq!(copied.lengths(), 456);
            assert_eq!(moved.lengths(), 456);
            let mut one = ffi::sm_Str1::new().within_box();
            assert_eq!(one.get(), "");
            one.as_mut().set();
            moveit! {
                let copied = autocxx::moveit::new::copy(one.as_ref());
                let moved = autocxx::moveit::new::mov(one);
            }
            assert_eq!(copied.get(), "single");
            assert_eq!(moved.get(), "single");
            assert!(ffi::sm_ConstStr::new().within_unique_ptr().empty());
            assert!(ffi::sm_HoldsConstStr1::new().within_unique_ptr().empty());
            static_assertions::assert_impl_all!(ffi::sm_ConstStr: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
            static_assertions::assert_impl_all!(ffi::sm_HoldsConstStr1: autocxx::moveit::MoveNew, autocxx::moveit::CopyNew);
        },
        &["sm_Strs", "sm_Str1", "sm_ConstStr", "sm_HoldsConstStr1"],
        &[],
    );
}

/// No type of the library copies or moves from a `volatile` object, so a class
/// with a `volatile` member of one, alone or in an array, keeps only its default
/// constructor ([class.copy.ctor]/10). `rust::Str` is held by value as the rest
/// are, though Rust spells it as a reference.
#[test]
fn test_no_copy_or_move_of_a_volatile_library_member() {
    let types = [
        ("Str", "rust::Str"),
        ("RustString", "rust::String"),
        ("String", "std::string"),
        ("Vector", "std::vector<int32_t>"),
        ("Unique", "std::unique_ptr<int32_t>"),
        ("Shared", "std::shared_ptr<int32_t>"),
    ];
    let mut hdr = indoc! {"
        #include <cstdint>
        #include <cxx.h>
        #include <memory>
        #include <string>
        #include <vector>
        struct sm_StrBesideVolatile { rust::Str values[3]; volatile rust::Str other; };
    "}
    .to_string();
    let mut classes = vec!["sm_StrBesideVolatile".to_string()];
    for (name, ty) in types {
        hdr.push_str(&format!(
            "struct sm_Vol{name} {{ volatile {ty} m; }};\nstruct sm_Vol{name}s {{ volatile {ty} m[2]; }};\n"
        ));
        classes.extend([format!("sm_Vol{name}"), format!("sm_Vol{name}s")]);
    }
    let checks: proc_macro2::TokenStream = classes
        .iter()
        .map(|class| {
            let class = quote::format_ident!("{class}");
            quote! {
                let _ = ffi::#class::new().within_unique_ptr();
                static_assertions::assert_not_impl_any!(ffi::#class: autocxx::moveit::CopyNew, autocxx::moveit::MoveNew);
            }
        })
        .collect();
    let classes: Vec<&str> = classes.iter().map(String::as_str).collect();
    run_test("", &hdr, checks, &classes, &[]);
}
