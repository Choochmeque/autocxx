// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! What C++ access lets generated code name.

use crate::code_checkers::{make_checks, make_string_absence_finder, make_string_finder};
use autocxx_integration_tests::{run_test_ex, run_test_expect_fail};
use indoc::indoc;
use quote::quote;

/// A typedef declared private in a class is no name Rust may export either,
/// so a directive asking for one finds nothing to generate.
#[test]
fn test_private_typedef_named_by_directive_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <vector>
        class AgVec {
        public:
            AgVec() {}
            int32_t first() const { return 1; }
        private:
            using VecT = std::vector<int32_t>;
        };
    "};
    run_test_expect_fail("", hdr, quote! {}, &["AgVec", "AgVec_VecT"], &[]);
}

/// Public members using a private or protected typedef are bound through
/// what it names, and the typedef itself gets a note in place of a Rust alias.
#[test]
fn test_non_public_typedef_is_looked_through() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <memory>
        #include <vector>
        struct AgItem { int32_t v; };
        class AgSig {
            using VecT = std::vector<int32_t>;
        protected:
            using ItemT = AgItem;
        public:
            AgSig() {}
            VecT vec() const { return VecT{1, 2}; }
            size_t count(const VecT& v) const { return v.size(); }
            std::unique_ptr<ItemT> item() const { return std::make_unique<ItemT>(ItemT{7}); }
            int32_t read(const ItemT& i) const { return i.v; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let s = ffi::AgSig::new().within_unique_ptr();
            let v = s.vec();
            assert_eq!(s.count(&v), 2);
            let i = s.item();
            assert_eq!(s.read(&i), 7);
        },
        quote! { generate!("AgSig") generate!("AgItem") },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "This type is declared protected or private in a class".to_string(),
            "pub struct AgSig_VecT".to_string(),
        ])])),
        None,
    );
}

/// A public typedef naming a private nested class is refused for the class
/// being out of reach, not for being an opaque nested type.
#[test]
fn test_public_typedef_of_private_class_says_why() {
    let hdr = indoc! {"
        #include <cstdint>
        class AgPub {
            struct Hidden { int32_t v; };
        public:
            using Exposed = Hidden;
            AgPub() {}
            Exposed mk() const { return Exposed{4}; }
            int32_t plain() const { return 5; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::AgPub::new().within_unique_ptr().plain(), 5);
        },
        quote! { generate!("AgPub") },
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "AgPub_Exposed could not be generated because: This type is declared protected \
                 or private in a class"
                    .to_string(),
            ]),
            make_string_absence_finder(vec!["autocxx couldn't prove".to_string()]),
        ])),
        None,
    );
}
