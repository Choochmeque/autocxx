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
