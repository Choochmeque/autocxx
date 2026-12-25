// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The enumerators a class-scope `using Base::E1;` or `using enum E;` brings
//! in.

use crate::builder_modifiers::make_cpp20_adder;
use crate::code_checkers::{make_checks, make_string_absence_finder, make_string_finder};
use autocxx_integration_tests::{directives_from_lists, run_test, run_test_ex};
use indoc::indoc;
use quote::quote;

/// An enumerator a public using-declaration names is an associated constant
/// of the class, typed by its enumeration: one of an enumeration `Base`
/// keeps protected too, a keyword escaped, through a chain, over a private
/// base and on a class in a namespace. One declared in a protected section
/// is not bound.
#[test]
fn test_using_declared_enumerators_bind_on_the_importer() {
    let hdr = indoc! {"
        #include <cstdint>
        class ue_B {
        public:
            enum Kind : uint32_t { KA = 3u, KB = 4u };
            enum Kw : uint32_t { match = 12u };
        protected:
            enum PKind : uint32_t { PA = 7u };
        };
        class ue_D : public ue_B {
        public:
            using ue_B::KA;
            using ue_B::PA;
            using ue_B::match;
        protected:
            using ue_B::KB;
        };
        class ue_M : public ue_B {
        public:
            using ue_B::KB;
        };
        class ue_D2 : public ue_M {
        public:
            using ue_M::KB;
        };
        class ue_DP : private ue_B {
        public:
            using ue_B::KA;
        };
        namespace ue_n {
        class ue_DN : public ::ue_B {
        public:
            using ::ue_B::KB;
        };
        }
        inline uint32_t ue_value(ue_B::Kind k) { return static_cast<uint32_t>(k); }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert!(ffi::ue_D::KA == ffi::ue_B_Kind::KA);
            assert_eq!(ffi::ue_value(ffi::ue_D::KA), 3);
            assert_eq!(ffi::ue_D::PA.0, 7);
            assert_eq!(ffi::ue_D::match_.0, 12);
            assert!(ffi::ue_D2::KB == ffi::ue_B_Kind::KB);
            assert!(ffi::ue_DP::KA == ffi::ue_B_Kind::KA);
            assert!(ffi::ue_n::ue_DN::KB == ffi::ue_B_Kind::KB);
        },
        directives_from_lists(
            &["ue_D", "ue_D2", "ue_DP", "ue_n::ue_DN", "ue_value"],
            &[],
            None,
        ),
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "The enumerator `ue_D::KA`, of `ue_B::Kind`".to_string(),
                "The enumerator `ue_D::match`, of `ue_B::Kw`".to_string(),
            ]),
            make_string_absence_finder(vec![
                "`ue_D::KB`".to_string(),
                "BindingGenerationFailure".to_string(),
            ]),
        ])),
        None,
    );
}

/// An enumerator named `_`, which bindgen escapes as `__`, binds on the class
/// a using-declaration brings it into, under the escape.
#[test]
fn test_using_declared_enumerator_named_underscore() {
    let hdr = indoc! {"
        #include <cstdint>
        class ue_UB {
        public:
            enum Us : uint32_t { _ = 13u };
        };
        class ue_UD : public ue_UB {
        public:
            using ue_UB::_;
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::ue_UD::__.0, 13);
        },
        directives_from_lists(&["ue_UD"], &[], None),
        None,
        Some(make_checks(vec![
            make_string_finder(vec!["The enumerator `ue_UD::_`, of `ue_UB::Us`".to_string()]),
            make_string_absence_finder(vec!["BindingGenerationFailure".to_string()]),
        ])),
        None,
    );
}

/// Each enumerator of the enumeration a public `using enum` names is an
/// associated constant of the class, the enumeration being found as C++
/// finds it: in the class's bases, in enclosing namespaces, through a
/// using-directive, an inline namespace or from the global namespace, one
/// `Base` keeps protected included. The enumeration is generated with the
/// class.
#[test]
fn test_using_enum_declarations_bind_on_the_importer() {
    let hdr = indoc! {"
        #include <cstdint>
        enum class ue_Top : uint32_t { T1 = 1u, T2 = 2u };
        namespace ue_a {
        enum class E2 : uint32_t { X1 = 11u };
        }
        namespace ue_b {
        using namespace ue_a;
        }
        namespace ue_o {
        inline namespace v1 {
        enum class E4 : uint32_t { Y1 = 21u };
        }
        }
        class ue_B {
        public:
            enum class Scoped : uint32_t { S1 = 5u, S2 = 6u };
        protected:
            enum class PScoped : uint32_t { P1 = 8u };
        };
        class ue_D : public ue_B {
        public:
            using enum ue_Top;
            using enum ue_b::E2;
            using enum ue_o::E4;
            using enum Scoped;
            using enum PScoped;
        };
        class ue_DG {
        public:
            using enum ::ue_Top;
        };
        namespace ue_c {
        enum class E5 : uint32_t { Z1 = 31u };
        class ue_DC {
        public:
            using enum E5;
        };
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert!(ffi::ue_D::T2 == ffi::ue_Top::T2);
            assert!(ffi::ue_D::X1 == ffi::ue_a::E2::X1);
            assert_eq!(ffi::ue_D::Y1.0, 21);
            assert!(ffi::ue_D::S2 == ffi::ue_B_Scoped::S2);
            assert_eq!(ffi::ue_D::P1.0, 8);
            assert!(ffi::ue_DG::T1 == ffi::ue_Top::T1);
            assert!(ffi::ue_c::ue_DC::Z1 == ffi::ue_c::E5::Z1);
        },
        directives_from_lists(&["ue_D", "ue_DG", "ue_c::ue_DC"], &[], None),
        make_cpp20_adder(),
        Some(make_checks(vec![make_string_absence_finder(vec![
            "BindingGenerationFailure".to_string(),
        ])])),
        None,
    );
}

/// A using-declaration naming an enumerator of a scoped enumeration, which
/// C++20 allows in a class, binds as the enumerators a `using enum` brings in
/// do. The enumeration is generated with the class.
// cl.exe rejects such a declaration in a class (C2868, at every standard it
// offers), so the header does not compile there.
#[cfg(not(target_env = "msvc"))]
#[test]
fn test_using_declaration_of_a_scoped_enumerator_binds_on_the_importer() {
    let hdr = indoc! {"
        #include <cstdint>
        class ue_B {
        public:
            enum class Scoped : uint32_t { S1 = 5u, S2 = 6u };
        };
        class ue_DS : public ue_B {
        public:
            using Scoped::S1;
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert!(ffi::ue_DS::S1 == ffi::ue_B_Scoped::S1);
        },
        directives_from_lists(&["ue_DS"], &[], None),
        make_cpp20_adder(),
        Some(make_checks(vec![make_string_absence_finder(vec![
            "BindingGenerationFailure".to_string(),
        ])])),
        None,
    );
}

/// An enumerator of an unnamed enumeration, of one autocxx did not generate,
/// a `block!` naming it or its name being a Rust keyword, and of one a
/// `using enum` names through a template specialization gets a note on the
/// class instead.
#[test]
fn test_using_declared_enumerators_left_out_with_a_note() {
    let hdr = indoc! {"
        #include <cstdint>
        class ue_B {
        public:
            enum { ANON = 9u };
            enum Blk : uint32_t { BB = 2u };
        };
        class ue_D : public ue_B {
        public:
            using ue_B::ANON;
            using ue_B::BB;
        };
        template <typename T> class ue_H {
        public:
            enum class E : uint32_t { H1 = 1u };
        };
        class ue_DH {
        public:
            using enum ue_H<int>::E;
        };
        enum class type : uint32_t { TA = 1u };
        class ue_DT {
        public:
            using enum type;
        };
    "};
    let directives = quote! {
        generate!("ue_D")
        generate!("ue_DH")
        generate!("ue_DT")
        block!("ue_B_Blk")
    };
    run_test_ex(
        "",
        hdr,
        quote! {},
        directives,
        make_cpp20_adder(),
        Some(make_checks(vec![make_string_finder(vec![
            "fn ANON (_uhoh".to_string(),
            "their enumeration has no name, and autocxx binds an unnamed enumeration's \
             enumerators only as the constants a `generate!` directive names, here `ue_B_ANON`"
                .to_string(),
            "fn BB (_uhoh".to_string(),
            "autocxx did not generate their enumeration".to_string(),
            "fn E (_uhoh".to_string(),
            "lookup of `ue_H<int>::E` found no enumeration autocxx follows".to_string(),
            "fn type_ (_uhoh".to_string(),
        ])])),
        None,
    );
}

/// A class's own enumerators and a using-declaration of a member function
/// beside a using-declaration of an enumerator are unaffected.
#[test]
fn test_using_declared_enumerator_beside_a_member_function() {
    let hdr = indoc! {"
        #include <cstdint>
        class ue_B {
        public:
            enum Kind : uint32_t { KA = 3u };
            uint32_t get() const { return 5u; }
        };
        class ue_D : public ue_B {
        public:
            using ue_B::KA;
            using ue_B::get;
            enum Own : uint32_t { OA = 1u };
        };
    "};
    let rs = quote! {
        let d = ffi::ue_D::new().within_unique_ptr();
        assert_eq!(d.get(), 5);
        assert!(ffi::ue_D::KA == ffi::ue_B_Kind::KA);
        assert_eq!(ffi::ue_D_Own::OA.0, 1);
    };
    run_test("", hdr, rs, &["ue_D", "ue_D_Own"], &[]);
}

/// Where the class's public using-declaration of a protected enumeration also
/// makes the type public, the constant has the type the class exposes.
#[test]
fn test_using_declared_enumerator_of_an_exposed_enumeration() {
    let hdr = indoc! {"
        #include <cstdint>
        class ue_B {
        protected:
            enum PKind : uint32_t { PA = 7u, PB = 8u };
        };
        class ue_D : public ue_B {
        public:
            using ue_B::PKind;
            using ue_B::PA;
        };
    "};
    let rs = quote! {
        assert!(ffi::ue_D::PA == ffi::ue_D_PKind::PA);
        assert_eq!(ffi::ue_D::PA.0, 7);
    };
    run_test("", hdr, rs, &["ue_D"], &[]);
}

/// A using-declaration of a base's enumeration declares no new type
/// ([namespace.udecl]/1): `ue_DU::UKind` is `ue_BU::UKind`. Two bases declare
/// a `UKind`, so the name is ambiguous in `ue_DU` without the
/// using-declaration ([class.member.lookup]) and it is what picks
/// `ue_BU`'s. Where both are public both spellings are one Rust type: a
/// value of one passes where the other is taken.
#[test]
fn test_enumeration_named_through_a_using_declaration_is_the_bases() {
    let hdr = indoc! {"
        #include <cstdint>
        class ue_BU { public: enum UKind : uint32_t { UA = 7u, UB = 8u }; };
        class ue_CU { public: enum UKind : uint32_t { UC = 9u }; };
        class ue_DU : public ue_BU, public ue_CU { public: using ue_BU::UKind; };
        inline ue_BU::UKind ue_fb() { return ue_BU::UA; }
        inline ue_DU::UKind ue_fd() { return ue_DU::UB; }
        inline uint32_t ue_take_b(ue_BU::UKind k) { return k; }
        inline uint32_t ue_take_d(ue_DU::UKind k) { return k; }
    "};
    let rs = quote! {
        let b: ffi::ue_BU_UKind = ffi::ue_fd();
        assert!(b == ffi::ue_BU_UKind::UB);
        assert_eq!(ffi::ue_take_b(ffi::ue_fd()), 8);
        assert_eq!(ffi::ue_take_d(ffi::ue_fb()), 7);
    };
    run_test(
        "",
        hdr,
        rs,
        &["ue_fb", "ue_fd", "ue_take_b", "ue_take_d"],
        &[],
    );
}

/// `using enum` finds what C++ finds: a member of a class derived from
/// another base's class hides that base's, a using-directive's namespace is
/// searched in the nearest namespace enclosing both, an unnamed namespace's
/// members are its enclosing namespace's, and a namespace's members declared
/// after the class are not found. Beside a static data member of the
/// constant's name, the constant is numbered.
#[test]
fn test_using_enum_declarations_follow_cpp_lookup() {
    let hdr = indoc! {"
        #include <cstdint>
        class ue_VA {
        public:
            enum class E : uint32_t { A1 = 1u };
        };
        class ue_VB : public virtual ue_VA {
        public:
            enum class E : uint32_t { B1 = 2u };
        };
        class ue_VC : public virtual ue_VA {};
        class ue_DV : public ue_VC, public ue_VB {
        public:
            using enum E;
        };
        namespace ue_x {
        enum class E : uint32_t { X1 = 3u };
        }
        namespace ue_n {
        enum class E : uint32_t { N1 = 4u };
        namespace ue_inner {
        using namespace ue_x;
        class ue_DI {
        public:
            using enum E;
        };
        }
        }
        namespace {
        enum class ue_Anon : uint32_t { U1 = 5u };
        }
        class ue_DU {
        public:
            using enum ue_Anon;
        };
        enum class ue_Late : uint32_t { G1 = 6u };
        namespace ue_q {
        class ue_DQ {
        public:
            using enum ue_Late;
        };
        enum class ue_Late : uint32_t { L1 = 7u };
        }
        enum class ue_Kw : uint32_t { match = 8u };
        class ue_DK {
        public:
            static constexpr uint32_t match_ = 9u;
            using enum ue_Kw;
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::ue_DV::B1.0, 2);
            assert_eq!(ffi::ue_n::ue_inner::ue_DI::N1.0, 4);
            assert_eq!(ffi::ue_DU::U1.0, 5);
            assert_eq!(ffi::ue_q::ue_DQ::G1.0, 6);
            assert_eq!(ffi::ue_DK::match_, 9);
            assert_eq!(ffi::ue_DK::match_1.0, 8);
        },
        directives_from_lists(
            &[
                "ue_DV",
                "ue_n::ue_inner::ue_DI",
                "ue_DU",
                "ue_q::ue_DQ",
                "ue_DK",
            ],
            &[],
            None,
        ),
        make_cpp20_adder(),
        Some(make_checks(vec![make_string_absence_finder(vec![
            "BindingGenerationFailure".to_string(),
        ])])),
        None,
    );
}
