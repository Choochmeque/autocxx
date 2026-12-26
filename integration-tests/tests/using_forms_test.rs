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
    run_test_expect_fail_with_error_ex,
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
/// type a namespace-scope using-declaration brings in re-exports the entity
/// it refers to: for a chain, the end of it.
#[test]
fn test_generate_of_other_using_declared_names_reexports_their_targets() {
    run_test(
        "uint32_t uf_a::var = 5;",
        NAMESPACE_USING_HDR,
        quote! {
            let _: ffi::uf_a::E = ffi::uf_b::E::One;
            fn same_template(t: &ffi::uf_a::TT<u32>) -> &ffi::uf_b::TT<u32> {
                t
            }
            fn same_chained(t: &ffi::uf_a::T) -> &ffi::uf_c::T {
                t
            }
            let _ = (same_template, same_chained);
            assert_eq!(unsafe { ffi::uf_b::var }, 5);
        },
        &["uf_b::E", "uf_b::TT", "uf_b::var", "uf_c::T"],
        &[],
    );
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
/// member function template or a data member of a base which is not generated
/// leaves the note for a member which is no member function. One of an
/// enumerator binds it as an associated constant of the class.
#[test]
fn test_class_scope_using_declarations_of_other_members() {
    run_test_ex(
        "",
        CLASS_USING_HDR,
        quote! {
            assert_eq!(ffi::uf_Prot::new().within_unique_ptr().get2(), 2);
            assert_eq!(ffi::uf_Priv::new().within_unique_ptr().get(), 1);
            assert_eq!(ffi::uf_Members::new().within_unique_ptr().get(), 1);
            assert!(ffi::uf_Members::P1 == ffi::uf_Base_Plain::P1);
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
            "fn data (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
            "This class's using-declaration names a member of uf_Base which is no member \
             function autocxx binds on this class"
                .to_string(),
        ])])),
        None,
    );
}

/// A using-enum-declaration in a class leaves the class bound and binds the
/// enumerators it brings in as associated constants of the class.
#[test]
fn test_class_scope_using_enum_binds_its_enumerators_on_the_class() {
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
            assert_eq!(ffi::uf_UsesEnum::Red.0, 3);
        },
        directives_from_lists(&["uf_UsesEnum"], &[], None),
        make_cpp20_adder(),
        Some(make_checks(vec![make_string_absence_finder(vec![
            "BindingGenerationFailure".to_string(),
        ])])),
        None,
    );
}

/// The using-declarations a class template writes import nothing into an
/// instantiation of it, which keeps its own members and gets a note for each.
#[test]
fn test_using_declarations_in_a_class_template_leave_notes_on_an_instantiation() {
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
                "This instantiation's class template writes `using B::get;`, which brings \
                 nothing autocxx binds into the instantiation"
                    .to_string(),
                "This instantiation's class template writes `using B::two;`, which brings \
                 nothing autocxx binds into the instantiation"
                    .to_string(),
            ]),
            make_string_absence_finder(vec![
                "fn get (self : & output :: uf_Dep_uf_DBase_AutocxxConcrete".to_string(),
                "fn two (self : & output :: uf_Dep_uf_DBase_AutocxxConcrete".to_string(),
                "fn two1 (self : & output :: uf_Dep_uf_DBase_AutocxxConcrete".to_string(),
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

/// Every kind of item a namespace-scope using-declaration can name.
const REEXPORT_HDR: &str = indoc! {"
    #include <cstdint>
    namespace ur_a {
        struct T { uint32_t x; };
        enum class E : uint32_t { One = 1 };
        template <class X> struct TT { X x; };
        extern uint32_t var;
        inline uint32_t f() { return 1; }
        inline uint32_t f(uint32_t x) { return x; }
        typedef T Alias;
        inline namespace v1 { struct I { uint32_t y; }; }
        inline T make_t() { return T{7}; }
        template <class X> X ft(X x) { return x; }
    }
    namespace ur_b {
        using ur_a::T;
        using ur_a::E;
        using ur_a::TT;
        using ur_a::var;
        using ur_a::f;
        using ur_a::Alias;
        using ur_a::I;
        using ur_a::ft;
    }
    namespace ur_c {
        using ur_b::T;
        using ur_b::f;
    }
    namespace ur_d {
        inline uint32_t f(uint32_t a, uint32_t b) { return a + b; }
        using ur_a::f;
    }
    namespace ur_h {
        inline uint32_t f(uint32_t a, uint32_t b, uint32_t c) { return a + b + c; }
    }
    namespace ur_m {
        using ur_a::f;
        using ur_h::f;
    }
    namespace ur_p {
        struct P { uint32_t x; };
        template <class X> struct Abs { X x; virtual void v() = 0; virtual ~Abs() {} };
        inline uint32_t type() { return 8; }
    }
    namespace type {
        struct K { uint32_t k; };
    }
    namespace ur_k {
        using ur_p::P;
        using ur_p::Abs;
        using ur_p::type;
        using type::K;
    }
    namespace loop {
        using ur_a::E;
    }
    namespace u8 {
        using ur_a::T;
    }
"};

/// `generate!` of a name a namespace-scope using-declaration makes visible
/// generates what it names and re-exports it under that name: a type, an
/// enumeration, a class template, a variable, each function of an overload
/// set, a typedef, a type in an inline namespace and, through a chain of
/// using-declarations, the end of it. Overloads the namespace declares itself
/// keep their names and the re-exported ones are numbered after them.
#[test]
fn test_generate_of_a_using_declared_name_reexports_its_target() {
    run_test(
        "uint32_t ur_a::var = 3;",
        REEXPORT_HDR,
        quote! {
            let t: cxx::UniquePtr<ffi::ur_b::T> = ffi::ur_a::make_t().within_unique_ptr();
            let c: &ffi::ur_c::T = &t;
            assert_eq!(c.x(), 7);
            let _: ffi::ur_a::E = ffi::ur_b::E::One;
            fn same_alias(a: &ffi::ur_a::Alias) -> &ffi::ur_b::Alias {
                a
            }
            fn same_template(a: &ffi::ur_a::TT<u32>) -> &ffi::ur_b::TT<u32> {
                a
            }
            fn same_inline(a: &ffi::ur_a::I) -> &ffi::ur_b::I {
                a
            }
            let _ = (same_alias, same_template, same_inline);
            assert_eq!(unsafe { ffi::ur_b::var }, 3);
            assert_eq!(ffi::ur_b::f(), 1);
            assert_eq!(ffi::ur_b::f1(5), 5);
            assert_eq!(ffi::ur_c::f(), 1);
            assert_eq!(ffi::ur_c::f1(6), 6);
            assert_eq!(ffi::ur_d::f(2, 3), 5);
            assert_eq!(ffi::ur_d::f1(), 1);
            assert_eq!(ffi::ur_d::f2(4), 4);
            assert_eq!(ffi::ur_m::f(), 1);
            assert_eq!(ffi::ur_m::f1(2), 2);
            assert_eq!(ffi::ur_m::f2(1, 2, 3), 6);
        },
        &[
            "ur_a::make_t",
            "ur_b::T",
            "ur_b::E",
            "ur_b::TT",
            "ur_b::var",
            "ur_b::f",
            "ur_b::Alias",
            "ur_b::I",
            "ur_c::T",
            "ur_c::f",
            "ur_d::f",
            "ur_m::f",
        ],
        &[],
    );
}

/// A re-export under a name or from a namespace which is a Rust keyword, into
/// a namespace which is one, of a POD type and of an abstract class template.
#[test]
fn test_generate_of_using_declared_names_reexports_pods_and_keyword_names() {
    run_test_ex(
        "",
        REEXPORT_HDR,
        quote! {
            let p = ffi::ur_k::P { x: 4 };
            assert_eq!(p.x, 4);
            assert_eq!(ffi::ur_k::type_(), 8);
            fn same_keyword_namespace(k: &ffi::type_::K) -> &ffi::ur_k::K {
                k
            }
            fn same_primitive_namespace(t: &ffi::ur_a::T) -> &ffi::u8_::T {
                t
            }
            let _ = (same_keyword_namespace, same_primitive_namespace);
            let _: ffi::ur_a::E = ffi::loop_::E::One;
        },
        directives_from_lists(
            &["ur_k::type", "ur_k::K", "ur_k::Abs", "loop::E", "u8::T"],
            &["ur_k::P"],
            None,
        ),
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "ur_p :: Abs as Abs".to_string(),
        ])])),
        None,
    );
}

/// A re-export of items named `_`, which bindgen escapes as `__`, through a
/// namespace-scope using-declaration and into a namespace of that name.
#[test]
fn test_generate_of_using_declared_names_reexports_underscore_names() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace uu_a {
            constexpr int32_t _ = 3;
            struct T { uint32_t x; };
        }
        namespace uu_b {
            using uu_a::_;
        }
        namespace uu_c {
            namespace _ {
                using uu_a::T;
            }
        }
        namespace uu_d {
            inline uint32_t _(uint32_t x) { return x + 1; }
        }
        namespace uu_e {
            using uu_d::_;
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::uu_b::__, 3);
            fn same_underscore_namespace(t: &ffi::uu_a::T) -> &ffi::uu_c::__::T {
                t
            }
            let _ = same_underscore_namespace;
            assert_eq!(ffi::uu_e::__(1), 2);
        },
        directives_from_lists(&["uu_b::_", "uu_c::_::T", "uu_e::_"], &[], None),
        None,
        Some(make_checks(vec![make_string_absence_finder(vec![
            "BindingGenerationFailure".to_string(),
        ])])),
        None,
    );
}

/// Where what a using-declaration names cannot be bound, as a function
/// template cannot, the error says why.
#[test]
fn test_generate_of_a_using_declared_function_template_says_why_it_is_not_bound() {
    run_test_expect_fail_with_error(
        "",
        REEXPORT_HDR,
        quote! {},
        &["ur_b::ft"],
        &[],
        "directive for 'ur_b::ft' did not result in any usable code being generated, because \
         autocxx couldn't generate bindings for it: This is a function template.",
    );
}

/// Where nothing at all is generated for what a using-declaration names, as
/// where a `block!` directive names it, the error says which declaration that
/// is.
#[test]
fn test_generate_of_a_using_declared_name_whose_target_is_blocked_names_it() {
    run_test_expect_fail_with_error_ex(
        "",
        REEXPORT_HDR,
        quote! {},
        quote! {
            generate!("ur_b::T")
            block!("ur_a::T")
        },
        "directive for 'ur_b::T' did not result in any code being generated: a \
         using-declaration brings that name into its namespace from 'ur_a::T', and nothing was \
         generated for that.",
    );
}

/// An enumerator both a using-enum-declaration and a using-declaration bring
/// in is one constant.
#[test]
fn test_generate_of_an_enumerator_brought_in_twice_is_one_constant() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace ue_a {
            enum class E : uint32_t { One };
        }
        namespace ue_b {
            using enum ue_a::E;
            using ue_a::E::One;
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert!(ffi::ue_b::One == ffi::ue_a::E::One);
        },
        directives_from_lists(&["ue_b::One"], &[], None),
        make_cpp20_adder(),
        Some(make_checks(vec![make_string_absence_finder(vec![
            "One1".to_string()
        ])])),
        None,
    );
}

/// Namespaces whose using-directives and using-enum-declarations make names
/// of others visible.
const LOOKUP_HDR: &str = indoc! {"
    #include <cstdint>
    #include <memory>
    namespace ul_a {
        struct T {
            uint32_t get() const { return 7; }
        };
        inline std::unique_ptr<T> make_t() { return std::make_unique<T>(); }
        struct P { uint32_t x; };
        inline uint32_t f() { return 1; }
        inline uint32_t g(uint32_t v) { return v; }
        enum class EC : uint32_t { One, Two };
        extern uint32_t var;
    }
    namespace ul_b {
        inline uint32_t g(uint32_t v, uint32_t w) { return v + w; }
    }
    namespace ul_d {
        using namespace ul_a;
    }
    namespace ul_x {
        using namespace ul_d;
    }
    namespace ul_own {
        struct T {
            uint32_t get() const { return 9; }
        };
        inline std::unique_ptr<T> make_t() { return std::make_unique<T>(); }
        using namespace ul_a;
    }
    namespace ul_q {
        using namespace ul_own;
    }
    namespace ul_m {
        using namespace ul_a;
        using namespace ul_b;
    }
    namespace ul_e {
        using enum ul_a::EC;
    }
    namespace ul_ed {
        using namespace ul_e;
    }
    namespace ul_c2 {}
    namespace ul_c1 {
        using namespace ul_c2;
    }
    namespace ul_c2 {
        using namespace ul_c1;
        using namespace ul_a;
    }
    namespace ul_amb {
        using namespace ul_a;
        using namespace ul_own;
    }
    namespace type {
        struct K { uint32_t z; };
    }
    namespace ul_kw {
        using namespace type;
    }
    namespace ul_in {
        inline namespace v1 {
            struct V { uint32_t x; };
        }
    }
    namespace ul_inv {
        using namespace ul_in::v1;
    }
    namespace ul_an {
        namespace {
            inline uint32_t h(uint32_t v) { return v; }
        }
        inline uint32_t h() { return 2; }
    }
    namespace ul_and {
        using namespace ul_an;
    }
    namespace ul_ub {
        inline uint32_t Five() { return 5; }
    }
    namespace ul_ua {
        enum UE : uint32_t { Five = 1 };
        using namespace ul_ub;
    }
    namespace ul_ud {
        using namespace ul_ua;
    }
    namespace ul_ns {
        namespace T {}
        using namespace ul_a;
    }
    namespace ul_tb {
        using T = ul_a::T;
    }
    namespace ul_te {
        using namespace ul_a;
        using namespace ul_tb;
    }
    namespace ul_fa {
        inline uint32_t k() { return 1; }
    }
    namespace ul_fb {
        struct k { uint32_t z; };
    }
    namespace ul_fk {
        using namespace ul_fa;
        using namespace ul_fb;
    }
    namespace ul_r {
        enum class Tone : uint32_t { Low = 1, Deep = 1 };
        enum class KE : uint32_t { type_ = 3 };
        enum class KW : uint32_t { type = 4 };
    }
    namespace ul_re {
        using enum ul_r::Tone;
    }
    namespace ul_k1 {
        using enum ul_r::KE;
    }
    namespace ul_k2 {
        using enum ul_r::KW;
    }
    namespace ul_h {
        struct X { uint32_t x; };
        inline uint32_t X() { return 6; }
    }
    namespace ul_hd {
        using namespace ul_h;
    }
    namespace ul_na {
        namespace W {}
    }
    namespace ul_nb {
        struct W { uint32_t w; };
    }
    namespace ul_nd {
        using namespace ul_na;
        using namespace ul_nb;
    }
    namespace ul_cb {
        using T = const ul_a::T;
    }
    namespace ul_cd {
        using namespace ul_a;
        using namespace ul_cb;
    }
    namespace ul_iv {
        inline namespace v2 {
            using namespace ul_ub;
        }
    }
    namespace ul_ue {
        using ul_a::EC;
        using enum EC;
    }
    namespace ul_ue2 {
        using namespace ul_a;
        using enum EC;
    }
"};

/// `generate!` of a name a using-directive makes visible re-exports what
/// qualified lookup finds: a type, a function, a variable and a POD type in
/// the nominated namespace, on through a chain of directives and around a
/// cycle of them, an enumerator a using-enum-declaration there makes visible
/// and a type in a namespace named after a Rust keyword. Lookup stops at a
/// namespace which declares the name itself.
#[test]
fn test_generate_through_using_directives_reexports_what_lookup_finds() {
    run_test_ex(
        "uint32_t ul_a::var = 3;",
        LOOKUP_HDR,
        quote! {
            let t: cxx::UniquePtr<ffi::ul_d::T> = ffi::ul_a::make_t();
            let x: &ffi::ul_x::T = &t;
            assert_eq!(x.get(), 7);
            let own: cxx::UniquePtr<ffi::ul_q::T> = ffi::ul_own::make_t();
            assert_eq!(own.get(), 9);
            assert_eq!(ffi::ul_d::f(), 1);
            assert_eq!(ffi::ul_c1::f(), 1);
            assert_eq!(unsafe { ffi::ul_d::var }, 3);
            let p = ffi::ul_d::P { x: 4 };
            assert_eq!(p.x, 4);
            assert!(ffi::ul_ed::Two == ffi::ul_a::EC::Two);
            fn same_keyword_namespace(k: &ffi::type_::K) -> &ffi::ul_kw::K {
                k
            }
            let _ = same_keyword_namespace;
        },
        directives_from_lists(
            &[
                "ul_a::make_t",
                "ul_own::make_t",
                "ul_d::T",
                "ul_x::T",
                "ul_q::T",
                "ul_d::f",
                "ul_c1::f",
                "ul_d::var",
                "ul_ed::Two",
                "ul_kw::K",
            ],
            &["ul_d::P"],
            None,
        ),
        make_cpp20_adder(),
        Some(make_checks(vec![make_string_absence_finder(vec![
            "as T1".to_string()
        ])])),
        None,
    );
}

/// The functions two namespaces a using-directive nominates declare under one
/// name are one overload set, numbered in the order the directives are
/// written.
#[test]
fn test_generate_through_using_directives_merges_overloads() {
    run_test_ex(
        "",
        LOOKUP_HDR,
        quote! {
            assert_eq!(ffi::ul_m::g(5), 5);
            assert_eq!(ffi::ul_m::g1(2, 3), 5);
        },
        directives_from_lists(&["ul_m::g"], &[], None),
        make_cpp20_adder(),
        None,
        None,
    );
}

/// A name two namespaces a using-directive nominates each declare a type of
/// is one C++ does not let be used, and `generate!` of it says so.
#[test]
fn test_generate_through_using_directives_of_an_ambiguous_name_names_each() {
    run_test_expect_fail_with_error_ex(
        "",
        LOOKUP_HDR,
        quote! {},
        quote! {
            generate!("ul_amb::T")
        },
        "The 'generate' or 'generate_pod' directive for 'ul_amb::T' finds 'ul_a::T' and \
         'ul_own::T' through the using-directives in its namespace, which C++ does not let that \
         name be used for.",
    );
}

/// Lookup follows C++ through namespaces: into an inline namespace a
/// using-directive nominates, not past what a namespace declares itself into
/// its unnamed namespace, and not past an unscoped enumeration's enumerator
/// or a nested namespace of the name. A type and a typedef of it found in two
/// namespaces are one type.
#[test]
fn test_generate_through_using_directives_follows_namespace_lookup() {
    run_test_ex(
        "",
        LOOKUP_HDR,
        quote! {
            let v = ffi::ul_inv::V { x: 1 };
            assert_eq!(v.x, 1);
            assert_eq!(ffi::ul_and::h(), 2);
            assert!(ffi::ul_ud::Five == ffi::ul_ua::UE::Five);
            fn same(t: &ffi::ul_a::T) -> &ffi::ul_te::T {
                t
            }
            let _ = same;
        },
        directives_from_lists(
            &["ul_and::h", "ul_ud::Five", "ul_te::T"],
            &["ul_inv::V"],
            None,
        ),
        make_cpp20_adder(),
        Some(make_checks(vec![make_string_absence_finder(vec![
            "as h1".to_string(),
            "as Five1".to_string(),
            "as T1".to_string(),
        ])])),
        None,
    );
}

/// A namespace declaring the name stops lookup, so nothing is found.
#[test]
fn test_generate_through_using_directives_stops_at_a_namespace_of_the_name() {
    run_test_expect_fail_with_error_ex(
        "",
        LOOKUP_HDR,
        quote! {},
        quote! {
            generate!("ul_ns::T")
        },
        "The 'generate' or 'generate_pod' directive for 'ul_ns::T' did not result in any code \
         being generated: lookup of that name in its namespace",
    );
}

/// A function and a type found in two namespaces are ambiguous whether or not
/// the type is generated.
#[test]
fn test_generate_through_using_directives_of_a_function_and_a_blocked_type_is_ambiguous() {
    run_test_expect_fail_with_error_ex(
        "",
        LOOKUP_HDR,
        quote! {},
        quote! {
            generate!("ul_fk::k")
            block!("ul_fb::k")
        },
        "finds 'ul_fa::k' and 'ul_fb::k' through the using-directives in its namespace",
    );
}

/// An enumerator a using-enum-declaration brings in is a constant whichever
/// form bindgen gives it: an associated constant of a Rust enum for one which
/// repeats a value, and a name ending in an underscore of its own or the
/// escape of a keyword.
#[test]
fn test_generate_of_enumerators_brought_in_by_using_enum_of_every_form() {
    run_test_ex(
        "",
        LOOKUP_HDR,
        quote! {
            assert!(ffi::ul_re::Deep == ffi::ul_r::Tone::Deep);
            assert!(ffi::ul_k1::type_ == ffi::ul_r::KE::type_);
            assert!(ffi::ul_k2::type_ == ffi::ul_r::KW::type_);
        },
        directives_from_lists(
            &["ul_re::Deep", "ul_k1::type_", "ul_k2::type"],
            &[],
            Some(quote! { enum_style!(RustifiedEnum, "ul_r::Tone") }),
        ),
        make_cpp20_adder(),
        None,
        None,
    );
}

/// In one namespace a function hides a class of its name, and lookup names
/// a namespace written with its inline namespaces as well as without. A
/// using-enum-declaration names an enumeration a using-declaration or a
/// using-directive makes visible.
#[test]
fn test_generate_through_usings_follows_hiding_inline_names_and_using_enum_lookup() {
    run_test_ex(
        "",
        LOOKUP_HDR,
        quote! {
            assert_eq!(ffi::ul_hd::X(), 6);
            assert_eq!(ffi::ul_iv::v2::Five(), 5);
            assert!(ffi::ul_ue::Two == ffi::ul_a::EC::Two);
            assert!(ffi::ul_ue2::One == ffi::ul_a::EC::One);
        },
        directives_from_lists(
            &["ul_hd::X", "ul_iv::v2::Five", "ul_ue::Two", "ul_ue2::One"],
            &[],
            None,
        ),
        make_cpp20_adder(),
        None,
        None,
    );
}

/// A namespace and a type, or a type and a typedef of it with a qualifier,
/// found in two namespaces are ambiguous.
#[test]
fn test_generate_through_using_directives_of_a_namespace_or_a_qualified_typedef_is_ambiguous() {
    for (name, found) in [
        ("ul_nd::W", "'ul_na::W' and 'ul_nb::W'"),
        ("ul_cd::T", "'ul_a::T' and 'ul_cb::T'"),
    ] {
        run_test_expect_fail_with_error(
            "",
            LOOKUP_HDR,
            quote! {},
            &[name],
            &[],
            &format!("finds {found} through the using-directives in its namespace"),
        );
    }
}

/// A using-declaration may name the base through an alias, for a member as
/// for the constructors, and brings in what naming the base itself does.
#[test]
fn test_using_declaration_naming_the_base_through_an_alias() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace ua_n {
            struct B {
                uint32_t get() const { return 3; }
            };
        }
        class ua_D : private ua_n::B {
            using Base = ua_n::B;
            typedef ua_n::B Other;
        public:
            using Base::get;
        };
        class ua_E : private ua_n::B {
            typedef ua_n::B Other;
        public:
            using Other::get;
        };
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::ua_D::new().within_unique_ptr().get(), 3);
            assert_eq!(ffi::ua_E::new().within_unique_ptr().get(), 3);
        },
        &["ua_D", "ua_E"],
        &[],
    );
}
