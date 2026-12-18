// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Class template instantiations in the positions a signature can name them.

use crate::code_checkers::{make_checks, make_string_finder};
use autocxx_integration_tests::{run_test_ex, run_test_expect_fail_with_errors_ex};
use indoc::indoc;
use quote::quote;

const ALIAS_WITH_NON_TYPE_PARAMETER: &str = indoc! {"
    template <class T> struct AtW { T v; };
    template <int N> using AtIW = AtW<int>;
    inline const AtIW<7>& at_a7() { static AtW<int> w; return w; }
    inline int at_other() { return 3; }
"};

/// A function naming an instantiation through an alias template with a
/// non-type parameter is refused with a note; the rest of the block binds.
#[test]
fn test_function_through_alias_template_with_non_type_parameter_is_noted() {
    run_test_ex(
        "",
        ALIAS_WITH_NON_TYPE_PARAMETER,
        quote! { assert_eq!(ffi::at_other(), autocxx::c_int(3)); },
        quote! { generate_all!() },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "the class template AtW with no template arguments".to_string(),
        ])])),
        None,
    );
}

/// Asked for by name, the same function is an error saying why.
#[test]
fn test_function_through_alias_template_with_non_type_parameter_is_refused() {
    run_test_expect_fail_with_errors_ex(
        "",
        ALIAS_WITH_NON_TYPE_PARAMETER,
        quote! {},
        quote! { generate!("at_a7") generate!("at_other") },
        None,
        &["ClassTemplateWithoutArguments"],
    );
}

/// `instantiable!` naming an instantiation which first appears in a function
/// signature is an error which names the typedef that makes it work.
#[test]
fn test_instantiable_on_instantiation_first_in_a_signature_is_an_error() {
    let hdr = indoc! {"
        template <class T> struct TcW {
            TcW() : v(0) {}
            T get() const { return v; }
            T v;
        };
        inline TcW<int>& tc_r1() { static TcW<int> w; return w; }
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! {
            generate!("tc_r1")
            instantiable!("TcW<int>")
        },
        None,
        &[
            "first appears in a function signature",
            "typedef TcW<int> MyInstantiation;",
        ],
    );
}

/// The typedef that error names gives the instantiation its constructor and
/// members, the signature spelling it directly.
#[test]
fn test_instantiable_through_typedef_reaches_instantiation_in_a_signature() {
    let hdr = indoc! {"
        template <class T> struct TcV {
            TcV() : v(4) {}
            int value() const { return 4; }
            T v;
        };
        typedef TcV<int> TcVI;
        inline TcV<int>& tc_r2() { static TcV<int> w; return w; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let made = ffi::TcVI::new();
            assert_eq!(made.value(), autocxx::c_int(4));
            assert_eq!(unsafe { ffi::tc_r2() }.value(), autocxx::c_int(4));
        },
        quote! {
            generate!("TcVI")
            generate!("tc_r2")
            instantiable!("TcVI")
        },
        None,
        None,
        None,
    );
}

/// A `std::vector` of a `std::set` binds, as other holders of one do.
#[test]
fn test_vector_of_set_binds() {
    let hdr = indoc! {"
        #include <cstddef>
        #include <set>
        #include <vector>
        inline const std::vector<std::set<int>>& te_vs() {
            static std::vector<std::set<int>> v{{1, 2}, {3}};
            return v;
        }
        inline size_t te_len(const std::vector<std::set<int>>& v) { return v.size(); }
        inline const std::set<std::set<int>>& te_ss() {
            static std::set<std::set<int>> s{{1}};
            return s;
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let v = unsafe { ffi::te_vs() };
            assert_eq!(ffi::te_len(v), 2);
            assert_eq!(v.len(), 2);
            let _ = unsafe { ffi::te_ss() };
        },
        quote! {
            generate!("te_vs")
            generate!("te_len")
            generate!("te_ss")
        },
        None,
        None,
        None,
    );
}
