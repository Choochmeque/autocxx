// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Classes whose ancestry passes through a class autocxx cannot see into: a
//! base it has no class for, such as one a `block!` directive removes, or a
//! base bindgen does not name, such as a class template instantiation. What
//! C++ finds past such a class is unknown to autocxx, and what depends on it
//! is refused with a note saying so.

use crate::code_checkers::{make_checks, make_string_absence_finder, make_string_finder};
use autocxx_integration_tests::{run_test_ex, run_test_expect_fail_with_errors_ex};
use indoc::indoc;
use quote::quote;

/// A base which is only not generated is still seen: its members are bound
/// on the class, and nothing says they may be missing.
#[test]
fn test_class_through_a_base_not_generated_notes_nothing() {
    let hdr = indoc! {"
        #include <cstdint>
        struct ug_A { int32_t geta() const { return 7; } };
        struct ug_B : ug_A {};
        struct ug_D : ug_B { ug_D() {} };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::ug_D::new().within_unique_ptr().geta(), 7);
        },
        quote! { generate!("ug_D") },
        None,
        Some(make_checks(vec![make_string_absence_finder(vec![
            "These bindings may leave out members this class inherits".to_string(),
        ])])),
        None,
    );
}

/// An instantiation `instantiable!` binds is seen past: a class reaching it
/// through a named base binds what it inherits from it without a note.
#[test]
fn test_class_through_an_instantiable_base_notes_nothing() {
    let hdr = indoc! {"
        #include <cstdint>
        template <typename T> struct ui_S {
            uint32_t ui_get() const { return v; }
            T* ui_dep() const { return ui_t; }
            uint32_t v = 7;
            T* ui_t = nullptr;
        };
        struct ui_A {};
        class ui_B : public ui_S<ui_A> { public: uint32_t ui_bar() const { return 2; } };
        class ui_L : public ui_B { public: uint32_t ui_baz() const { return 3; } };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let l = ffi::ui_L::new().within_unique_ptr();
            assert_eq!(l.ui_get(), 7);
            assert_eq!(l.ui_baz(), 3);
        },
        quote! {
            generate!("ui_B")
            generate!("ui_L")
            concrete!("ui_S<ui_A>", UiSA)
            instantiable!("UiSA")
        },
        None,
        Some(make_checks(vec![make_string_absence_finder(vec![
            "These bindings may leave out members this class inherits".to_string(),
        ])])),
        None,
    );
}

/// A class whose base is blocked keeps its own members, and its
/// documentation says that inherited ones may be missing and why.
#[test]
fn test_class_through_a_blocked_base_notes_what_it_may_leave_out() {
    let hdr = indoc! {"
        #include <cstdint>
        struct ub_A { void f() {} int32_t geta() const { return 7; } };
        struct ub_B : ub_A {};
        struct ub_D : ub_B { ub_D() {} int32_t own() const { return 2; } };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::ub_D::new().within_unique_ptr().own(), 2);
        },
        quote! { generate!("ub_D") block!("ub_B") },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "These bindings may leave out members this class inherits: its bases reach `ub_B`, which autocxx does not bind".to_string(),
        ])])),
        None,
    );
}

/// A member the class itself declares hides whatever its bases declare, seen
/// or not, so it keeps the form which leaves out a defaulted argument.
#[test]
fn test_own_member_keeps_its_omitted_argument_form_past_unseen_bases() {
    let hdr = indoc! {"
        #include <cstdint>
        struct uo_Empty {};
        using uo_Alias = uo_Empty;
        template <typename T> struct uo_Mixin : T {};
        struct uo_ThroughAlias : uo_Alias {
            uo_ThroughAlias() {}
            int32_t f(int32_t x = 7) const { return x; }
        };
        struct uo_Blocked {};
        struct uo_ThroughBlocked : uo_Blocked {
            uo_ThroughBlocked() {}
            int32_t f(int32_t x = 8) const { return x; }
        };
        struct uo_ThroughInstantiation : uo_Mixin<uo_Empty> {
            uo_ThroughInstantiation() {}
            int32_t f(int32_t x = 9) const { return x; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::uo_ThroughAlias::new().within_unique_ptr().f_omit1(), 7);
            assert_eq!(ffi::uo_ThroughBlocked::new().within_unique_ptr().f_omit1(), 8);
            assert_eq!(ffi::uo_ThroughInstantiation::new().within_unique_ptr().f_omit1(), 9);
        },
        quote! {
            generate!("uo_ThroughAlias")
            generate!("uo_ThroughBlocked")
            generate!("uo_ThroughInstantiation")
            block!("uo_Blocked")
        },
        None,
        None,
        None,
    );
}

/// A base written through a typedef takes no inherited member away from the
/// class: what another base declares stays bound.
#[test]
fn test_typedef_base_leaves_the_members_of_another_base_bound() {
    let hdr = indoc! {"
        #include <cstdint>
        struct ua_Empty {};
        using ua_Alias = ua_Empty;
        struct ua_A { int32_t f() const { return 7; } };
        struct ua_D : ua_A, ua_Alias { ua_D() {} };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::ua_D::new().within_unique_ptr().f(), 7);
        },
        quote! { generate!("ua_A") generate!("ua_Empty") generate!("ua_D") },
        None,
        Some(make_string_absence_finder(vec![
            "These bindings may leave out members this class inherits".to_string(),
        ])),
        None,
    );
}

/// A pure virtual method behind a blocked base still makes the class
/// abstract: autocxx gives it no constructor and no by-value use.
#[test]
fn test_abstract_class_through_a_blocked_base_gets_no_constructor() {
    let hdr = indoc! {"
        struct ub_PA { virtual ~ub_PA() {} virtual void f() = 0; };
        struct ub_PB : ub_PA {};
        struct ub_PD : ub_PB { ub_PD() {} };
        struct ub_PE : ub_PB { ub_PE() {} void f() override {} };
        inline void ub_take(const ub_PD&) {}
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let _ = ffi::ub_PE::new().within_unique_ptr();
            // The abstract class is still bound, as a type used in place.
            let _: fn(&ffi::ub_PD) = |class| ffi::ub_take(class);
            static_assertions::assert_not_impl_any!(
                ffi::ub_PD: autocxx::moveit::CopyNew,
                autocxx::moveit::MoveNew
            );
        },
        quote! { generate!("ub_PD") generate!("ub_PE") generate!("ub_take") block!("ub_PB") },
        None,
        None,
        None,
    );
}

/// A class with a virtual base beside a base which writes its own copy and
/// move constructors, whose own base bindgen does not name and which holds
/// `ut_Top` a second time. And a class with the virtual base alone.
const MAYBE_HELD_TWICE: &str = indoc! {"
    #include <cstdint>
    struct ut_Top { int32_t t = 1; };
    struct ut_Shared : virtual ut_Top { int32_t s = 2; };
    template <typename T> struct ut_Again : ut_Top { T a = 3; };
    struct ut_Mid : ut_Again<int32_t> {
        ut_Mid() {}
        ut_Mid(const ut_Mid& other) : ut_Again<int32_t>(other) {}
        ut_Mid(ut_Mid&& other) : ut_Again<int32_t>(static_cast<ut_Again<int32_t>&&>(other)) {}
    };
    struct ut_D : ut_Shared, ut_Mid {
        ut_D() {}
        int32_t d_value() const { return d; }
        int32_t d = 4;
    };
    struct ut_Once : ut_Shared {
        int32_t o_value() const { return o; }
        int32_t o = 5;
    };
"};

/// The note on a copy or move constructor the MSVC compiler may reject.
const MAYBE_HELD_TWICE_NOTE: &str = "the class may hold `ut_Top` both as a virtual base and as a base subobject of its own: the bases of this class reach `ut_Mid`, which has a base bindgen does not name";

/// The MSVC compiler rejects the copy and move constructors it writes for a
/// class holding a base both as a virtual base and otherwise (C2594). Where
/// autocxx cannot see whether a class does, the class has none there and says
/// why. It is still built and used in place.
#[cfg(target_env = "msvc")]
#[test]
fn test_base_which_may_be_held_twice_is_not_copied_on_msvc() {
    run_test_ex(
        "",
        MAYBE_HELD_TWICE,
        quote! {
            assert_eq!(ffi::ut_D::new().within_unique_ptr().d_value(), 4);
            static_assertions::assert_not_impl_any!(
                ffi::ut_D: autocxx::moveit::CopyNew,
                autocxx::moveit::MoveNew
            );
            static_assertions::assert_impl_all!(
                ffi::ut_Once: autocxx::moveit::CopyNew,
                autocxx::moveit::MoveNew
            );
        },
        quote! { generate!("ut_D") generate!("ut_Once") },
        None,
        Some(make_string_finder(vec![MAYBE_HELD_TWICE_NOTE.to_string()])),
        None,
    );
}

/// A typedef base hides nothing. Nor does an instantiation of a class template
/// without bases. A class with one is copied and moved beside an unrelated
/// virtual base, on MSVC too.
#[test]
fn test_base_hiding_nothing_beside_a_virtual_base_keeps_copy_and_move() {
    let hdr = indoc! {"
        #include <cstdint>
        struct uc_V {};
        struct uc_A : virtual uc_V {};
        struct uc_Empty {};
        using uc_Alias = uc_Empty;
        struct uc_D : uc_Alias { uc_D() {} int32_t d() const { return v; } int32_t v = 4; };
        template <class T> struct uc_W { T w{}; };
        struct uc_I : uc_W<int32_t> { uc_I() {} int32_t i() const { return v; } int32_t v = 5; };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let d = ffi::uc_D::new().within_unique_ptr();
            moveit! { let copied = autocxx::moveit::new::copy(&*d); }
            moveit! { let moved = autocxx::moveit::new::mov(copied); }
            assert_eq!(moved.d(), 4);
            let i = ffi::uc_I::new().within_unique_ptr();
            moveit! { let copied = autocxx::moveit::new::copy(&*i); }
            moveit! { let moved = autocxx::moveit::new::mov(copied); }
            assert_eq!(moved.i(), 5);
        },
        quote! { generate!("uc_V") generate!("uc_A") generate!("uc_Empty") generate!("uc_D") generate!("uc_I") },
        None,
        None,
        None,
    );
}

/// Elsewhere the compiler takes such a class, so it is copied and moved.
#[cfg(not(target_env = "msvc"))]
#[test]
fn test_base_which_may_be_held_twice_is_copied_off_msvc() {
    run_test_ex(
        "",
        MAYBE_HELD_TWICE,
        quote! {
            let d = ffi::ut_D::new().within_unique_ptr();
            moveit! { let copied = autocxx::moveit::new::copy(&*d); }
            moveit! { let moved = autocxx::moveit::new::mov(copied); }
            assert_eq!(moved.d_value(), 4);
            let once = ffi::ut_Once::new().within_unique_ptr();
            moveit! { let copied = autocxx::moveit::new::copy(&*once); }
            moveit! { let moved = autocxx::moveit::new::mov(copied); }
            assert_eq!(moved.o_value(), 5);
        },
        quote! { generate!("ut_D") generate!("ut_Once") },
        None,
        Some(make_string_absence_finder(vec![
            MAYBE_HELD_TWICE_NOTE.to_string()
        ])),
        None,
    );
}

/// `override_inherited!` for a method declared beside a base bindgen does not
/// name is refused because autocxx cannot see whether that base declares the
/// name too, not because two bases do.
#[test]
fn test_override_inherited_beside_an_unnamed_base_is_refused_as_unknown() {
    let hdr = indoc! {"
        #include <cstdint>
        template <class T> struct ub_W {};
        struct ub_VA { ub_VA() {} virtual ~ub_VA() {} virtual int32_t f() { return 1; } };
        struct ub_VB : ub_VA, ub_W<int> { ub_VB() {} };
        struct ub_VD : ub_VB { ub_VD() {} };
    "};
    for superclass in ["ub_VB", "ub_VD"] {
        let subclass = quote::format_ident!("Rust{}", superclass);
        let methods = quote::format_ident!("{}_methods", superclass);
        run_test_expect_fail_with_errors_ex(
            "",
            hdr,
            quote! {},
            quote! {
                subclass!(#superclass, #subclass)
                override_inherited!(#superclass, "f")
            },
            Some(quote! {
                use autocxx::subclass::prelude::*;
                #[subclass]
                pub struct #subclass;
                impl ffi::#methods for #subclass {}
            }),
            &[
                &format!("override_inherited!(\"{superclass}\", \"f\") cannot be obeyed"),
                "pass through `ub_VB`, which has a base bindgen does not name",
            ],
        );
    }
}

/// The same where the base declaring the method is reached through a class
/// template instantiation.
#[test]
fn test_override_inherited_through_an_instantiation_is_refused_as_unknown() {
    let hdr = indoc! {"
        #include <cstdint>
        template <class T> struct ub_IW : T {};
        struct ub_IA { ub_IA() {} virtual ~ub_IA() {} virtual int32_t f() { return 1; } };
        struct ub_ID : ub_IW<ub_IA> { ub_ID() {} };
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! {
            generate!("ub_IA")
            subclass!("ub_ID", RustId)
            override_inherited!("ub_ID", "f")
        },
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            pub struct RustId;
            impl ffi::ub_ID_methods for RustId {}
        }),
        &[
            "override_inherited!(\"ub_ID\", \"f\") cannot be obeyed",
            "pass through `ub_ID`, which has a base bindgen does not name",
        ],
    );
}

/// The same where the class between is blocked.
#[test]
fn test_override_inherited_through_a_blocked_base_is_refused_as_unknown() {
    let hdr = indoc! {"
        #include <cstdint>
        struct ub_XA { virtual ~ub_XA() {} virtual int32_t f() { return 1; } };
        struct ub_XB : ub_XA { ub_XB() {} };
        struct ub_XD : ub_XB { ub_XD() {} };
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! {
            block!("ub_XB")
            subclass!("ub_XD", RustXd)
            override_inherited!("ub_XD", "f")
        },
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            pub struct RustXd;
            impl ffi::ub_XD_methods for RustXd {}
        }),
        &[
            "override_inherited!(\"ub_XD\", \"f\") cannot be obeyed",
            "pass through `ub_XB`, which autocxx does not bind",
        ],
    );
}

/// A Rust subclass must override every pure virtual method it inherits. One
/// declared beside a base bindgen does not name may be hidden by a
/// declaration in that base, so the subclass is refused with that reason.
#[test]
fn test_subclass_with_a_pure_virtual_beside_an_unnamed_base_is_refused_as_unknown() {
    let hdr = indoc! {"
        #include <cstdint>
        template <class T> struct ub_SW {};
        struct ub_SA { ub_SA() {} virtual ~ub_SA() {} virtual int32_t f() = 0; };
        struct ub_SC : ub_SA, ub_SW<int> { ub_SC() {} };
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! { subclass!("ub_SC", RustSc) },
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            pub struct RustSc;
            impl ffi::ub_SC_methods for RustSc {}
        }),
        &[
            "It is declared by ub_SA, a base of the superclass",
            "pass through `ub_SC`, which has a base bindgen does not name",
        ],
    );
}

/// A using-declaration naming a member of a class reached through a class
/// template instantiation is refused because autocxx cannot count the base
/// subobjects, not because the base is repeated.
#[test]
fn test_using_declaration_through_an_instantiation_names_the_unseen_class() {
    let hdr = indoc! {"
        #include <cstdint>
        template <class T> struct ub_UW : T {};
        struct ub_UA { int32_t g() const { return 2; } };
        struct ub_UD : private ub_UW<ub_UA> { ub_UD() {} using ub_UA::g; };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let _ = ffi::ub_UD::new().within_unique_ptr();
        },
        quote! { generate!("ub_UD") },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "this class has a base bindgen does not name, such as a class template instantiation, so autocxx cannot count its ub_UA base subobjects".to_string(),
        ])])),
        None,
    );
}

/// A using-declaration making a protected data member public in a class with
/// a base bindgen does not name gets no accessor, and the note says that
/// autocxx cannot count the subobjects holding the member.
#[test]
fn test_using_declared_data_member_beside_an_unnamed_base_names_the_unseen_class() {
    let hdr = indoc! {"
        #include <cstdint>
        template <class T> struct ub_MW {};
        struct ub_MA { protected: int32_t m = 3; };
        struct ub_MD : ub_MA, ub_MW<int> { ub_MD() {} using ub_MA::m; };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let _ = ffi::ub_MD::new().within_unique_ptr();
        },
        quote! { generate!("ub_MD") },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "this class has a base bindgen does not name, such as a class template instantiation, so autocxx cannot count its ub_MA base subobjects".to_string(),
        ])])),
        None,
    );
}

/// A Rust subclass of a class abstract through a blocked base is refused:
/// autocxx cannot see which pure virtual method it would have to override.
#[test]
fn test_subclass_abstract_through_a_blocked_base_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        struct ub_KA { virtual ~ub_KA() {} virtual int32_t v() = 0; };
        struct ub_KB : ub_KA {};
        struct ub_KE : ub_KB { ub_KE() {} };
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! { block!("ub_KB") subclass!("ub_KE", RustKe) },
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            pub struct RustKe;
            impl ffi::ub_KE_methods for RustKe {}
        }),
        &[
            "The 'subclass' directive for 'RustKe' cannot be obeyed",
            "C++ takes its superclass ub_KE to be abstract through `ub_KB`",
        ],
    );
}

/// An explicit instantiation of a class template has the members the template
/// declares, so a class deriving from one or holding one gets the constructors
/// C++ declares for it implicitly, and one inheriting a pure virtual function
/// from one is abstract by that name.
#[test]
fn test_explicit_instantiation_is_seen_as_an_implicit_one_is() {
    let hdr = indoc! {"
        #include <cstdint>
        template <class T> struct uc_XT { T held{}; };
        template struct uc_XT<int32_t>;
        struct uc_XD : uc_XT<int32_t> { int32_t n = 1; };
        struct uc_XH { uc_XT<int32_t> f; int32_t n = 2; };
        template <class T> struct uc_XP {
            virtual ~uc_XP() {}
            virtual void pure() = 0;
            T held{};
        };
        template struct uc_XP<int32_t>;
        struct uc_XA : uc_XP<int32_t> {};
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let d = ffi::uc_XD::new().within_unique_ptr();
            moveit! { let copy = autocxx::moveit::new::copy(&*d); }
            assert_eq!(copy.n(), 1);
            let h = ffi::uc_XH::new().within_unique_ptr();
            moveit! { let copy = autocxx::moveit::new::copy(&*h); }
            assert_eq!(copy.n(), 2);
        },
        quote! { generate!("uc_XD") generate!("uc_XH") generate!("uc_XA") },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "It inherits the pure virtual function `pure` from `uc_XP<".to_string(),
        ])])),
        None,
    );
}
