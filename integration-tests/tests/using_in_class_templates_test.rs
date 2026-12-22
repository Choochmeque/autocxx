// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Using-declarations naming a member of a class template instantiation, and
//! those a class template writes.

use crate::builder_modifiers::{make_cpp17_adder, make_cpp20_adder};
use crate::code_checkers::{make_checks, make_string_absence_finder, make_string_finder};
use autocxx_integration_tests::run_test_ex;
use indoc::indoc;
use quote::quote;

/// A class template whose instantiations classes below derive from.
const TEMPLATE_BASE_HDR: &str = indoc! {"
    #include <cstdint>
    template <typename T> class dt_TB {
    public:
        dt_TB() : v(0) {}
        explicit dt_TB(T a) : v(a) {}
        uint32_t plain() const { return 3u; }
        uint32_t ov(uint32_t a) const { return a; }
        uint32_t ov(uint32_t a, uint32_t b) const { return a + b; }
        static uint32_t smake() { return 2u; }
        T get() const { return v; }
        typedef uint32_t value_type;
        enum Kind : uint32_t { KA = 3u };
        static uint32_t count;
        T v;
    protected:
        uint32_t prot() const { return 4u; }
    };
    template <typename T> uint32_t dt_TB<T>::count = 5u;
"};

/// A public using-declaration naming a member function of an instantiation
/// an `instantiable!` directive names binds as the member the class inherits
/// from it: written with arguments, through the injected class name or
/// through a typedef. One whose signature mentions a template parameter keeps
/// the note an inherited one gets.
#[test]
fn test_using_declared_members_of_an_instantiable_base_bind_on_the_importer() {
    let hdr = format!(
        "{TEMPLATE_BASE_HDR}{}",
        indoc! {"
            class dt_D : public dt_TB<uint32_t> {
            public:
                using dt_TB<uint32_t>::plain;
                using dt_TB<uint32_t>::ov;
                using dt_TB<uint32_t>::smake;
                using dt_TB<uint32_t>::get;
            };
            class dt_Injected : public dt_TB<uint32_t> {
            public:
                using dt_TB::plain;
            };
        "}
    );
    run_test_ex(
        "",
        &hdr,
        quote! {
            let d = ffi::dt_D::new().within_unique_ptr();
            assert_eq!(d.plain(), 3);
            assert_eq!(d.ov(4), 4);
            assert_eq!(d.ov1(4, 5), 9);
            assert_eq!(ffi::dt_D::smake(), 2);
            assert_eq!(ffi::dt_Injected::new().within_unique_ptr().plain(), 3);
        },
        quote! {
            generate!("dt_D")
            generate!("dt_Injected")
            concrete!("dt_TB<uint32_t>", DtTB)
            instantiable!("DtTB")
        },
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "its signature mentions a parameter of the class template".to_string(),
            ]),
            make_string_absence_finder(vec!["unsigned int".to_string(), "fn plain1".to_string()]),
        ])),
        None,
    );
}

/// A typedef naming the instantiation serves for the directive and for the
/// using-declaration alike. A base written through the typedef is reported
/// as the typedef, and a note says that nothing is bound through it.
#[test]
fn test_using_declared_members_through_an_instantiation_typedef() {
    let hdr = format!(
        "{TEMPLATE_BASE_HDR}{}",
        indoc! {"
            typedef dt_TB<uint32_t> dt_TBAlias;
            class dt_Aliased : public dt_TB<uint32_t> {
            public:
                using dt_TBAlias::ov;
            };
            class dt_TypedefBase : public dt_TBAlias {
            public:
                using dt_TBAlias::plain;
            };
        "}
    );
    run_test_ex(
        "",
        &hdr,
        quote! {
            let a = ffi::dt_Aliased::new().within_unique_ptr();
            assert_eq!(a.ov(6), 6);
            assert_eq!(a.ov1(1, 2), 3);
        },
        quote! {
            generate!("dt_Aliased")
            generate!("dt_TypedefBase")
            generate!("dt_TBAlias")
            instantiable!("dt_TBAlias")
        },
        None,
        Some(make_string_finder(vec![
            "`using dt_TBAlias::plain;` names a member of dt_TBAlias, a class template \
             instantiation, and autocxx binds nothing for it on this class: this class writes \
             that base through a typedef"
                .to_string(),
        ])),
        None,
    );
}

/// A using-declaration in a protected section gives an instantiation's
/// member that access on the class, so it is not bound there. One naming
/// another base's member hides the instantiation's. That one is not bound
/// either, the instantiation being a base autocxx does not see into.
#[test]
fn test_using_declarations_narrowing_or_hiding_an_instantiation_member() {
    let hdr = format!(
        "{TEMPLATE_BASE_HDR}{}",
        indoc! {"
            class dt_N {
            public:
                uint32_t plain() const { return 7u; }
            };
            class dt_Narrow : public dt_TB<uint32_t> {
            protected:
                using dt_TB<uint32_t>::plain;
            };
            class dt_Hide : public dt_TB<uint32_t>, public dt_N {
            public:
                using dt_N::plain;
            };
        "}
    );
    run_test_ex(
        "",
        &hdr,
        quote! {
            assert_eq!(ffi::dt_Hide::new().within_unique_ptr().ov(1), 1);
            assert_eq!(ffi::dt_Narrow::new().within_unique_ptr().ov(2), 2);
        },
        quote! {
            generate!("dt_Narrow")
            generate!("dt_Hide")
            concrete!("dt_TB<uint32_t>", DtTB)
            instantiable!("DtTB")
        },
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "a using-declaration in a protected or private section of this class, or of \
                 a class it derives from on the way, gives it that access"
                    .to_string(),
                "this class declares a member of the same name, which hides it in C++.".to_string(),
            ]),
            make_string_absence_finder(vec![
                "fn plain (self : & output :: dt_Narrow".to_string(),
                "fn plain (self : & output :: dt_Hide".to_string(),
            ]),
        ])),
        None,
    );
}

/// What a public using-declaration naming a member of an instantiation
/// brings in which autocxx does not bind leaves a note naming the
/// instantiation as the header writes it, saying why: a member which is no
/// public member function, an instantiation over a private base, one no
/// `instantiable!` directive names and inherited constructors. The
/// enumeration of an enumerator such a declaration names is not generated.
#[test]
fn test_using_declared_instantiation_members_left_out_say_why() {
    let hdr = format!(
        "{TEMPLATE_BASE_HDR}{}",
        indoc! {"
            class dt_Members : public dt_TB<uint32_t> {
            public:
                using dt_TB<uint32_t>::v;
                using dt_TB<uint32_t>::count;
                using dt_TB<uint32_t>::value_type;
                using dt_TB<uint32_t>::KA;
                using dt_TB<uint32_t>::prot;
            };
            class dt_Private : private dt_TB<uint32_t> {
            public:
                using dt_TB<uint32_t>::plain;
            };
            class dt_Unnamed : public dt_TB<uint16_t> {
            public:
                using dt_TB<uint16_t>::plain;
                using dt_TB<uint16_t>::dt_TB;
            };
            class dt_InjectedCtor : public dt_TB<uint16_t> {
            public:
                using dt_TB::dt_TB;
            };
        "}
    );
    let not_a_function = "names a member of dt_TB<uint32_t>, a class template instantiation, \
                          and autocxx binds nothing for it on this class: it names no public \
                          member function the class template declares";
    run_test_ex(
        "",
        &hdr,
        quote! {
            assert_eq!(ffi::dt_Members::new().within_unique_ptr().plain(), 3);
        },
        quote! {
            generate!("dt_Members")
            generate!("dt_Private")
            generate!("dt_Unnamed")
            generate!("dt_InjectedCtor")
            concrete!("dt_TB<uint32_t>", DtTB)
            instantiable!("DtTB")
        },
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                format!("`using dt_TB<uint32_t>::v;` {not_a_function}"),
                format!("`using dt_TB<uint32_t>::count;` {not_a_function}"),
                format!("`using dt_TB<uint32_t>::value_type;` {not_a_function}"),
                format!("`using dt_TB<uint32_t>::KA;` {not_a_function}"),
                format!("`using dt_TB<uint32_t>::prot;` {not_a_function}"),
                "`using dt_TB<uint32_t>::plain;` names a member of dt_TB<uint32_t>, a class \
                 template instantiation, and autocxx binds nothing for it on this class: it is \
                 not a public base of this class"
                    .to_string(),
                "`using dt_TB<uint16_t>::plain;` names a member of dt_TB<uint16_t>, a class \
                 template instantiation, and autocxx binds nothing for it on this class: autocxx \
                 binds the members of an instantiation on a class deriving from it only where \
                 an `instantiable!` directive names the instantiation"
                    .to_string(),
                "This class inherits dt_TB<uint16_t>'s constructors through a \
                 using-declaration, and autocxx binds none of them: autocxx knows no \
                 constructors of dt_TB<uint16_t>: it binds none of a class template \
                 instantiation's"
                    .to_string(),
                "This class inherits dt_TB's constructors through a using-declaration, and \
                 autocxx binds none of them: autocxx knows no constructors of dt_TB: it binds \
                 none of a class template instantiation's"
                    .to_string(),
            ]),
            make_string_absence_finder(vec![
                "unsigned int".to_string(),
                "unsigned short".to_string(),
                "impl Kind".to_string(),
                "The enumerator `dt_Members::KA`".to_string(),
            ]),
        ])),
        None,
    );
}

/// The using-declarations and using-enum-declarations a class template
/// writes leave a note on each `instantiable!` instantiation of it, naming the
/// declaration as the header writes it: dependent ones, ones naming a class
/// which is no template and ones naming an instantiation which depends on a
/// parameter, inherited constructors included.
#[test]
fn test_using_declarations_in_class_templates_leave_notes_on_instantiations() {
    let hdr = indoc! {"
        #include <cstdint>
        enum class dt_Top : uint32_t { T1 = 1u };
        struct dt_Base {
            dt_Base() : m(0) {}
            explicit dt_Base(uint32_t a) : m(a) {}
            uint32_t get() const { return m; }
            static uint32_t make() { return 4u; }
            typedef uint32_t value_type;
            enum K : uint32_t { KB = 6u };
            uint32_t m;
        };
        template <class T> struct dt_TI : dt_Base {
            using dt_Base::get;
            using dt_Base::KB;
            using dt_Base::dt_Base;
            using enum dt_Top;
            T own() const { return t; }
            T t;
        };
        struct dt_Other {
            uint32_t get(uint32_t a) const { return a; }
        };
        template <class B> struct dt_Dep : B, dt_Other {
            using B::get;
            using dt_Other::get;
            using typename B::value_type;
            using B::B;
            using B::make;
            using B::m;
            uint32_t mine() const { return 5u; }
        };
        template <class T> struct dt_TBase {
            uint32_t tb() const { return 1u; }
            T x;
        };
        template <class T> struct dt_DepT : dt_TBase<T> {
            using dt_TBase<T>::tb;
            T y;
        };
    "};
    let brings_nothing = "which brings nothing autocxx binds into the instantiation";
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::DtDep::new().mine(), 5);
        },
        quote! {
            concrete!("dt_TI<uint32_t>", DtTI)
            instantiable!("DtTI")
            concrete!("dt_Dep<dt_Base>", DtDep)
            instantiable!("DtDep")
            concrete!("dt_DepT<uint32_t>", DtDepT)
            instantiable!("DtDepT")
        },
        make_cpp20_adder(),
        Some(make_checks(vec![make_string_finder(vec![
            format!("`using dt_Base::get;`, {brings_nothing}"),
            format!("`using dt_Base::KB;`, {brings_nothing}"),
            format!("`using dt_Base::dt_Base;`, {brings_nothing}"),
            format!("`using enum dt_Top;`, {brings_nothing}"),
            format!("`using B::get;`, {brings_nothing}"),
            format!("`using dt_Other::get;`, {brings_nothing}"),
            format!("`using B::value_type;`, {brings_nothing}"),
            format!("`using B::B;`, {brings_nothing}"),
            format!("`using B::make;`, {brings_nothing}"),
            format!("`using B::m;`, {brings_nothing}"),
            format!("`using dt_TBase<T>::tb;`, {brings_nothing}"),
        ])])),
        None,
    );
}

/// Each declarator of a declaration listing several binds as one declaration
/// of its own, after an operator name too, and one naming one of two
/// instantiations of a template the class derives from binds. A public
/// using-declaration in a
/// class derived from one which narrows or hides the member makes it callable
/// again. A member reached only through a virtual base, one of an
/// instantiation no `instantiable!` names beside one it does and the
/// constructors two instantiations would give each say why nothing is bound.
#[test]
fn test_using_declarations_naming_instantiations_in_lists_chains_and_virtual_bases() {
    let hdr = format!(
        "{TEMPLATE_BASE_HDR}{}",
        indoc! {"
            class dt_List : public dt_TB<uint32_t> {
            public:
                using dt_TB<uint32_t>::plain, dt_TB<uint32_t>::smake;
            };
            class dt_Mid : public dt_TB<uint32_t> {
            protected:
                using dt_TB<uint32_t>::plain;
            };
            class dt_Reopen : public dt_Mid {
            public:
                using dt_TB<uint32_t>::plain;
            };
            class dt_VMid : public dt_TB<uint32_t> {};
            class dt_Virtual : public virtual dt_VMid {
            public:
                using dt_TB<uint32_t>::ov;
            };
            class dt_TwoCtors : public dt_TB<uint32_t>, public dt_TB<uint16_t> {
            public:
                using dt_TB<uint32_t>::dt_TB;
                using dt_TB<uint16_t>::dt_TB;
            };
            class dt_MidOwn : public dt_TB<uint32_t> {
            public:
                uint32_t plain(uint32_t a) const { return a; }
            };
            class dt_Rehide : public dt_MidOwn {
            public:
                using dt_TB<uint32_t>::plain;
            };
            class dt_TwoBases : public dt_TB<uint32_t>, public dt_TB<uint16_t> {
            public:
                using dt_TB<uint16_t>::plain;
            };
            class dt_PickOne : public dt_TB<uint32_t>, public dt_TB<uint16_t> {
            public:
                dt_PickOne() {}
                using dt_TB<uint32_t>::ov;
            };
            struct dt_Ops {
                bool operator<(const dt_Ops&) const { return false; }
            };
            class dt_OpList : public dt_Ops, public dt_TB<uint16_t> {
            public:
                using dt_Ops::operator<, dt_TB<uint16_t>::smake;
            };
        "}
    );
    run_test_ex(
        "",
        &hdr,
        quote! {
            assert_eq!(ffi::dt_List::new().within_unique_ptr().plain(), 3);
            assert_eq!(ffi::dt_List::smake(), 2);
            assert_eq!(ffi::dt_Reopen::new().within_unique_ptr().plain(), 3);
            assert_eq!(ffi::dt_Rehide::new().within_unique_ptr().plain(), 3);
            assert_eq!(ffi::dt_PickOne::new().within_unique_ptr().ov(6), 6);
        },
        quote! {
            generate!("dt_List")
            generate!("dt_Mid")
            generate!("dt_Reopen")
            generate!("dt_Virtual")
            generate!("dt_TwoCtors")
            generate!("dt_MidOwn")
            generate!("dt_Rehide")
            generate!("dt_TwoBases")
            generate!("dt_PickOne")
            generate!("dt_OpList")
            concrete!("dt_TB<uint32_t>", DtTB)
            instantiable!("DtTB")
        },
        make_cpp17_adder(),
        Some(make_checks(vec![
            make_string_finder(vec![
                "`using dt_TB<uint32_t>::ov;` names a member of dt_TB<uint32_t>, a class \
                 template instantiation, and autocxx binds nothing for it on this class: this \
                 class reaches it through a virtual base"
                    .to_string(),
                "This class inherits dt_TB<uint32_t>'s constructors".to_string(),
                "This class inherits dt_TB<uint16_t>'s constructors".to_string(),
                "`using dt_TB<uint16_t>::plain;` names a member of dt_TB<uint16_t>, a class \
                 template instantiation, and autocxx binds nothing for it on this class: \
                 autocxx binds the members of an instantiation on a class deriving from it \
                 only where an `instantiable!` directive names the instantiation"
                    .to_string(),
                "`using dt_TB<uint16_t>::smake;` names a member of dt_TB<uint16_t>".to_string(),
            ]),
            make_string_absence_finder(vec!["unsigned".to_string()]),
        ])),
        None,
    );
}
