// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Enumerations declared in class templates and their specializations.

use crate::code_checkers::{make_checks, make_string_absence_finder, make_string_finder};
use autocxx_integration_tests::{run_test_ex, run_test_expect_fail_with_errors_ex};
use indoc::indoc;
use quote::quote;

const ENUM_OF_INSTANTIATION: &str = indoc! {"
    template <class T> struct ci_W {
        enum E { A, B = sizeof(T) };
        enum class K : short { KA = 2 };
        T t;
    };
    typedef ci_W<int>::E ci_WE;
    inline ci_W<int>::E ci_b() { return ci_W<int>::B; }
    inline ci_WE ci_we() { return ci_W<int>::A; }
    inline ci_W<int>::K ci_k() { return ci_W<int>::K::KA; }
    inline int ci_other() { return 3; }
"};

/// A function naming an enum of a class template instantiation, directly or
/// through a typedef, is refused with a note; the rest of the block binds.
#[test]
fn test_enum_of_instantiation_is_noted() {
    run_test_ex(
        "",
        ENUM_OF_INSTANTIATION,
        quote! { assert_eq!(ffi::ci_other(), autocxx::c_int(3)); },
        quote! { generate_all!() },
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "E could not be generated because: This enum is declared in a class template instantiation".to_string(),
                "K could not be generated because: This enum is declared in a class template instantiation".to_string(),
            ]),
            make_string_absence_finder(vec![
                "type_id ! (\"E\")".to_string(),
                "type_id ! (\"K\")".to_string(),
                "pub fn ci_b".to_string(),
                "pub fn ci_we".to_string(),
                "pub fn ci_k".to_string(),
            ]),
        ])),
        None,
    );
}

/// Enums of two instantiations of one class template, which bindgen writes
/// under the same name, are refused as well; the rest of the block binds.
#[test]
fn test_enums_of_two_instantiations_are_refused() {
    let hdr = indoc! {"
        template <class T> struct cj_W { enum E { A, B = sizeof(T) }; T t; };
        typedef cj_W<int>::E cj_WI;
        typedef cj_W<char>::E cj_WC;
        inline cj_WI cj_i() { return cj_W<int>::B; }
        inline cj_WC cj_c() { return cj_W<char>::B; }
        inline int cj_other() { return 3; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! { assert_eq!(ffi::cj_other(), autocxx::c_int(3)); },
        quote! { generate_all!() },
        None,
        Some(make_checks(vec![make_string_absence_finder(vec![
            "type_id ! (\"E\")".to_string(),
            "pub fn cj_i".to_string(),
            "pub fn cj_c".to_string(),
        ])])),
        None,
    );
}

/// Asked for by name, a function naming one is an error saying why.
#[test]
fn test_enum_of_instantiation_is_refused() {
    run_test_expect_fail_with_errors_ex(
        "",
        ENUM_OF_INSTANTIATION,
        quote! {},
        quote! { generate!("ci_b") generate!("ci_other") },
        None,
        &["EnumInInstantiation"],
    );
}

const ENUM_OF_CLASS_TEMPLATE: &str = indoc! {"
    template <class T> struct ct_W {
        enum E { A, B };
        E e;
        T t;
    };
    typedef ct_W<int> ct_Wi;
    inline const ct_Wi& ct_global() { static ct_Wi w{ct_Wi::B, 4}; return w; }
    inline int ct_read(const ct_Wi& w) { return w.t + static_cast<int>(w.e); }
"};

/// The enum of a class template names no type in C++: asked for by name it
/// is an error saying why.
#[test]
fn test_enum_of_class_template_is_refused() {
    run_test_expect_fail_with_errors_ex(
        "",
        ENUM_OF_CLASS_TEMPLATE,
        quote! {},
        quote! { generate!("ct_W::E") },
        None,
        &["EnumInClassTemplate"],
    );
}

/// An instantiation of a class template with an enum member still binds, and
/// the template's enum is not bound under the template's name.
#[test]
fn test_instantiation_of_class_template_with_an_enum_binds() {
    run_test_ex(
        "",
        ENUM_OF_CLASS_TEMPLATE,
        quote! { assert_eq!(ffi::ct_read(unsafe { ffi::ct_global() }), autocxx::c_int(5)); },
        quote! { generate!("ct_global") generate!("ct_read") generate!("ct_Wi") },
        None,
        Some(make_checks(vec![make_string_absence_finder(vec![
            "type_id ! (\"ct_W::E\")".to_string(),
        ])])),
        None,
    );
}

/// The same with every item generated: the template's enum is noted.
#[test]
fn test_enum_of_class_template_is_noted() {
    run_test_ex(
        "",
        ENUM_OF_CLASS_TEMPLATE,
        quote! { assert_eq!(ffi::ct_read(unsafe { ffi::ct_global() }), autocxx::c_int(5)); },
        quote! { generate_all!() },
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "This enum is declared in a class template,".to_string()
            ]),
            make_string_absence_finder(vec!["type_id ! (\"ct_W::E\")".to_string()]),
        ])),
        None,
    );
}

const PARTIAL_SPECIALIZATION: &str = indoc! {"
    template <class T, class U> struct ps_P { enum E { x = 1 }; T t; };
    template <class T> struct ps_P<T, int> {
        enum E { y = 7, z };
        enum F { f = 3 };
        T t;
        double extra;
    };
    typedef ps_P<char, int> ps_Pi;
    inline ps_P<char, int>::F ps_f() { return ps_P<char, int>::f; }
    inline const ps_Pi& ps_get() { static ps_Pi p{'a', 2.0}; return p; }
    inline int ps_read(const ps_Pi& p) { return static_cast<int>(p.extra); }
"};

/// An instantiation made from a partial specialization is a class of its own
/// size, passed by reference; an enum only its partial specialization declares
/// is an enum of that instantiation and refused as one; the primary
/// template's enum, which is not the instantiation's, keeps its own
/// enumerators only.
#[test]
fn test_enums_of_an_instantiation_of_a_partial_specialization_are_noted() {
    run_test_ex(
        "",
        PARTIAL_SPECIALIZATION,
        quote! { assert_eq!(ffi::ps_read(unsafe { ffi::ps_get() }), autocxx::c_int(2)); },
        quote! { generate_all!() },
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "F could not be generated because: This enum is declared in a class template instantiation".to_string(),
                "pub const x : Self = root :: ps_P_E (1)".to_string(),
            ]),
            make_string_absence_finder(vec![
                "root :: ps_P_E (7)".to_string(),
                "root :: ps_P_E (8)".to_string(),
                "type_id ! (\"F\")".to_string(),
                "type_id ! (\"ps_P::E\")".to_string(),
                "pub fn ps_f".to_string(),
            ]),
        ])),
        None,
    );
}

/// Asked for by name, a function naming such an enum is an error saying why.
#[test]
fn test_enum_of_an_instantiation_of_a_partial_specialization_is_refused() {
    run_test_expect_fail_with_errors_ex(
        "",
        PARTIAL_SPECIALIZATION,
        quote! {},
        quote! { generate!("ps_f") generate!("ps_read") },
        None,
        &["EnumInInstantiation"],
    );
}

/// GCC's `-Wpedantic` calls both member enum declarations not ISO C++, which
/// [temp.expl.spec]/1 and [temp.mem.enum] allow, so it is off for them.
const EXPLICITLY_SPECIALIZED_MEMBER_ENUM: &str = indoc! {"
    #if defined(__GNUC__) && !defined(__clang__)
    #pragma GCC diagnostic push
    #pragma GCC diagnostic ignored \"-Wpedantic\"
    #endif
    template <class T> struct es_S { enum E : int; T t; };
    template <> enum es_S<int>::E : int { c = 5, d = 6 };
    template <class T> enum es_S<T>::E : int { a = 1, b = 2 };
    #if defined(__GNUC__) && !defined(__clang__)
    #pragma GCC diagnostic pop
    #endif
    inline es_S<int>::E es_i() { return es_S<int>::c; }
    inline int es_other() { return 3; }
"};

/// An explicitly specialized member enum is the specialization's own enum,
/// with its own enumerators, and refused as an enum of a specialization is.
/// The class template's enum, written once outside the class, keeps the
/// template's enumerators only.
#[test]
fn test_explicitly_specialized_member_enum_is_noted() {
    run_test_ex(
        "",
        EXPLICITLY_SPECIALIZED_MEMBER_ENUM,
        quote! { assert_eq!(ffi::es_other(), autocxx::c_int(3)); },
        quote! { generate_all!() },
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "E could not be generated because: This enum is declared in a class template instantiation".to_string(),
                "pub const a : Self = root :: es_S_E (1)".to_string(),
                "pub const b : Self = root :: es_S_E (2)".to_string(),
            ]),
            make_string_absence_finder(vec![
                "root :: es_S_E (5)".to_string(),
                "root :: es_S_E (6)".to_string(),
                "type_id ! (\"E\")".to_string(),
                "pub fn es_i".to_string(),
            ]),
        ])),
        None,
    );
}

/// Asked for by name, a function naming it is an error saying why.
#[test]
fn test_explicitly_specialized_member_enum_is_refused() {
    run_test_expect_fail_with_errors_ex(
        "",
        EXPLICITLY_SPECIALIZED_MEMBER_ENUM,
        quote! {},
        quote! { generate!("es_i") generate!("es_other") },
        None,
        &["EnumInInstantiation"],
    );
}
