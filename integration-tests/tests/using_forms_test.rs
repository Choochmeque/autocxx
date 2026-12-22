// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! What each form of `using` declaration and directive gives the generated
//! bindings, for the forms other test files leave out.

use crate::builder_modifiers::make_cpp20_adder;
use crate::code_checkers::{make_checks, make_string_absence_finder, make_string_finder};
use autocxx_integration_tests::{
    directives_from_lists, run_test, run_test_ex, run_test_expect_fail_with_error,
};
use indoc::indoc;
use quote::quote;

/// Names brought into one namespace from another, by a using-declaration, a
/// chain of them or a using-directive.
const NAMESPACE_USING_HDR: &str = indoc! {"
    #include <cstdint>
    namespace uf_a {
        struct T { uint32_t x; };
        enum class E : uint32_t { One = 1 };
        template <class X> struct TT { X x; };
        extern uint32_t var;
        inline T make_t() { return T{7}; }
        inline TT<uint32_t> make_tt() { return TT<uint32_t>{9}; }
    }
    namespace uf_b {
        using uf_a::T;
        using uf_a::E;
        using uf_a::TT;
        using uf_a::var;
    }
    namespace uf_c {
        using uf_b::T;
    }
    namespace uf_d {
        using namespace uf_a;
    }
    inline uint32_t use_b(const uf_b::T& t) { return t.x; }
    inline uint32_t use_c(const uf_c::T& t) { return t.x + 1; }
    inline uint32_t use_d(const uf_d::T& t) { return t.x + 2; }
    inline uint32_t use_e(uf_b::E e) { return static_cast<uint32_t>(e); }
    inline uint32_t use_tt(const uf_b::TT<uint32_t>& t) { return t.x; }
"};

/// A type named in a signature through a using-declaration, a chain of them,
/// a using-directive, or a using-declaration of an enumeration or a class
/// template binds as the type it names.
#[test]
fn test_names_brought_in_by_namespace_scope_using_bind_in_signatures() {
    run_test(
        "",
        NAMESPACE_USING_HDR,
        quote! {
            let t = ffi::uf_a::make_t().within_unique_ptr();
            assert_eq!(ffi::use_b(&t), 7);
            assert_eq!(ffi::use_c(&t), 8);
            assert_eq!(ffi::use_d(&t), 9);
            assert_eq!(ffi::use_e(ffi::uf_a::E::One), 1);
            let tt = ffi::uf_a::make_tt();
            assert_eq!(ffi::use_tt(&tt), 9);
        },
        &[
            "uf_a::make_t",
            "uf_a::make_tt",
            "use_b",
            "use_c",
            "use_d",
            "use_e",
            "use_tt",
        ],
        &[],
    );
}

/// `generate!` of an enumeration, a class template, a variable or a chained
/// type a namespace-scope using-declaration brings in names the entity it
/// refers to: for a chain, the end of it.
#[test]
fn test_generate_of_other_using_declared_names_names_their_targets() {
    for (name, target) in [
        ("uf_b::E", "'uf_a::E'"),
        ("uf_b::TT", "'uf_a::TT'"),
        ("uf_b::var", "'uf_a::var'"),
        ("uf_c::T", "'uf_a::T'"),
    ] {
        run_test_expect_fail_with_error(
            "",
            NAMESPACE_USING_HDR,
            quote! {},
            &[name],
            &[],
            &format!(
                "directive for '{name}' did not result in any code being generated: a \
                 using-declaration brings that name into its namespace, and declares nothing \
                 autocxx generates. Name what it refers to instead: {target}."
            ),
        );
    }
}

const CLASS_USING_HDR: &str = indoc! {"
    #include <cstdint>
    struct uf_Base {
        uint32_t get() const { return 1; }
        uint32_t get2() const { return 2; }
        template <class X> X tf(X x) const { return x; }
        enum Plain { P1 };
        uint32_t data = 4;
    };
    struct uf_Prot : public uf_Base {
    protected:
        using uf_Base::get;
    };
    struct uf_Priv : public uf_Base {
    private:
        using uf_Base::get2;
    };
    struct uf_Members : public uf_Base {
        using uf_Base::tf;
        using uf_Base::P1;
        using uf_Base::data;
    };
"};

/// A using-declaration which gives a member function less access than the
/// base does leaves the note for that access in place of the member; one of a
/// member function template, an enumerator or a data member of a base which
/// is not generated leaves the note for a member which is no member function.
#[test]
fn test_class_scope_using_declarations_of_other_members() {
    run_test_ex(
        "",
        CLASS_USING_HDR,
        quote! {
            assert_eq!(ffi::uf_Prot::new().within_unique_ptr().get2(), 2);
            assert_eq!(ffi::uf_Priv::new().within_unique_ptr().get(), 1);
            assert_eq!(ffi::uf_Members::new().within_unique_ptr().get(), 1);
        },
        directives_from_lists(&["uf_Prot", "uf_Priv", "uf_Members"], &[], None),
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "fn get (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
            "This method is protected, so C++ lets only its class and classes derived from it \
             call it"
                .to_string(),
            "fn get2 (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
            "This method is private".to_string(),
            "fn tf (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
            "fn P1 (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
            "fn data (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
            "This class's using-declaration names a member of uf_Base which is no member \
             function autocxx binds on this class"
                .to_string(),
        ])])),
        None,
    );
}

/// A using-enum-declaration in a class leaves the class bound and generates
/// nothing for the enumerators it brings in.
#[test]
fn test_class_scope_using_enum_generates_nothing_for_its_enumerators() {
    let hdr = indoc! {"
        #include <cstdint>
        struct uf_Holder {
            enum class Col : uint32_t { Red = 3 };
        };
        struct uf_UsesEnum {
            using enum uf_Holder::Col;
            uint32_t k() const { return static_cast<uint32_t>(Red); }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::uf_UsesEnum::new().within_unique_ptr().k(), 3);
        },
        directives_from_lists(&["uf_UsesEnum"], &[], None),
        make_cpp20_adder(),
        Some(make_checks(vec![make_string_absence_finder(vec![
            "Red".to_string()
        ])])),
        None,
    );
}

/// The using-declarations a class template writes import nothing into an
/// instantiation of it, which keeps its own members.
#[test]
fn test_using_declarations_in_a_class_template_import_nothing_into_an_instantiation() {
    let hdr = indoc! {"
        #include <cstdint>
        struct uf_DBase {
            uint32_t get() const { return 1; }
            uint32_t two(uint32_t a) const { return a; }
            uint32_t two(uint32_t a, uint32_t b) const { return a + b; }
        };
        template <class B> struct uf_Dep : public B {
            using B::get;
            using B::two;
            uint32_t mine() const { return 5; }
        };
        typedef uf_Dep<uf_DBase> uf_DepI;
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::uf_DepI::new().mine(), 5);
        },
        quote! {
            generate!("uf_DepI")
            instantiable!("uf_DepI")
        },
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "fn mine (self : & output :: uf_Dep_uf_DBase_AutocxxConcrete".to_string(),
            ]),
            make_string_absence_finder(vec![
                "fn get (self : & output :: uf_Dep_uf_DBase_AutocxxConcrete".to_string(),
                "fn two (self : & output :: uf_Dep_uf_DBase_AutocxxConcrete".to_string(),
                "fn two1 (self : & output :: uf_Dep_uf_DBase_AutocxxConcrete".to_string(),
                "fn get (_uhoh".to_string(),
                "fn two (_uhoh".to_string(),
            ]),
        ])),
        None,
    );
}

/// Bases whose public data members classes bring in by using-declarations.
const DATA_MEMBER_USING_HDR: &str = indoc! {"
    #include <cstdint>
    struct ud_Base {
        uint32_t data = 4;
        const uint32_t fixed = 5;
    };
    struct ud_Public : public ud_Base {
        using ud_Base::data;
        using ud_Base::fixed;
    };
    struct ud_FromPrivate : private ud_Base {
    public:
        using ud_Base::data;
    };
    struct ud_Narrowed : public ud_Base {
    protected:
        using ud_Base::data;
    };
    struct ud_OwnSetter : public ud_Base {
        using ud_Base::data;
        uint32_t set_data(uint32_t a, uint32_t b) const { return a + b; }
    };
    struct ud_Between : public ud_Base {
        using ud_Base::data;
        uint32_t set_data(uint32_t a, uint32_t b) const { return a * b; }
    };
    struct ud_Chained : public ud_Between {
        using ud_Between::data;
    };
"};

/// A using-declaration of a public data member of a generated base gives the
/// class the base's accessors, which read and write the member through it:
/// a getter alone for a `const` member, both through a private base the
/// declaration re-exports from, protected notes for both where the
/// declaration narrows access, numbered names beside an own member function
/// of the setter's name and both again through a class between with such a
/// function.
#[test]
fn test_using_declaration_of_a_data_member_binds_its_accessors() {
    run_test_ex(
        "",
        DATA_MEMBER_USING_HDR,
        quote! {
            let mut d = ffi::ud_Public::new().within_unique_ptr();
            assert_eq!(d.data(), 4);
            assert_eq!(d.fixed(), 5);
            d.pin_mut().set_data(9);
            assert_eq!(d.data(), 9);
            let mut p = ffi::ud_FromPrivate::new().within_unique_ptr();
            assert_eq!(p.data(), 4);
            p.pin_mut().set_data(7);
            assert_eq!(p.data(), 7);
            let mut o = ffi::ud_OwnSetter::new().within_unique_ptr();
            assert_eq!(o.set_data(2, 3), 5);
            o.pin_mut().set_data1(6);
            assert_eq!(o.data(), 6);
            let mut c = ffi::ud_Chained::new().within_unique_ptr();
            c.pin_mut().set_data(8);
            assert_eq!(c.data(), 8);
        },
        directives_from_lists(
            &[
                "ud_Base",
                "ud_Public",
                "ud_FromPrivate",
                "ud_Narrowed",
                "ud_OwnSetter",
                "ud_Between",
                "ud_Chained",
            ],
            &[],
            None,
        ),
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "fn data (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
                "fn set_data (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
                "This method is protected".to_string(),
            ]),
            make_string_absence_finder(vec!["fn set_fixed".to_string()]),
        ])),
        None,
    );
}
