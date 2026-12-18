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
