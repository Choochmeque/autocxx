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

/// A protected method, static method or constructor gets a note saying why it
/// has no binding, beside the class's public members.
#[test]
fn test_protected_methods_are_noted() {
    let hdr = indoc! {"
        #include <cstdint>
        class AgProt {
        public:
            AgProt() {}
            int32_t plain() const { return prot() + sprot(); }
        protected:
            explicit AgProt(int32_t) {}
            int32_t prot() const { return 6; }
            static int32_t sprot() { return 7; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::AgProt::new().within_unique_ptr().plain(), 13);
        },
        quote! { generate!("AgProt") },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "This method is protected".to_string(),
            "fn prot (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
            "fn sprot (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
            "fn new1 (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
        ])])),
        None,
    );
}

/// Overloads of one name at different access: the public ones are bound under
/// the names they had, and the others are noted under names of their own.
#[test]
fn test_overloads_of_mixed_access() {
    let hdr = indoc! {"
        #include <cstdint>
        class AgMixed {
        public:
            AgMixed() {}
            int32_t f(int32_t a) const { return a; }
        protected:
            int32_t f(double) const { return 2; }
        public:
            int32_t f(int32_t a, int32_t b) const { return a + b; }
        private:
            int32_t f(char) const { return 4; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let m = ffi::AgMixed::new().within_unique_ptr();
            assert_eq!(m.f(1), 1);
            assert_eq!(m.f2(1, 2), 3);
        },
        quote! { generate!("AgMixed") },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "This method is protected".to_string(),
            "This method is private".to_string(),
        ])])),
        None,
    );
}

/// Operators which are not public are noted, saying which operator each is.
#[test]
fn test_non_public_operators_are_noted() {
    let hdr = indoc! {"
        #include <cstdint>
        class AgOps {
        public:
            AgOps() {}
            int32_t plain() const { return 5; }
        protected:
            bool operator==(const AgOps&) const { return true; }
            operator int32_t() const { return 8; }
        private:
            bool operator<(const AgOps&) const { return true; }
            operator double() const { return 1.5; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::AgOps::new().within_unique_ptr().plain(), 5);
        },
        quote! { generate!("AgOps") },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "C++ declares a conversion operator to int32_t".to_string(),
            "C++ declares a conversion operator to double".to_string(),
            "This method is protected".to_string(),
            "This method is private".to_string(),
        ])])),
        None,
    );
}

/// Data members which are not public, of either kind, get no accessor and no
/// note: a class with a private field is no failure. The public members beside
/// them are bound as before.
#[test]
fn test_non_public_data_members_get_no_accessor_and_no_note() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <string>
        class AgData {
        public:
            AgData() : prot_field(3), priv_field(4) {}
            int32_t pub_field = 1;
            static int32_t s_pub;
            int32_t sum() const { return prot_field + priv_field + s_prot + s_priv; }
            std::string name;
        protected:
            int32_t prot_field;
            static int32_t s_prot;
        private:
            int32_t priv_field;
            static int32_t s_priv;
        };
    "};
    let cxx = indoc! {"
        int32_t AgData::s_pub = 10;
        int32_t AgData::s_prot = 20;
        int32_t AgData::s_priv = 30;
    "};
    run_test_ex(
        cxx,
        hdr,
        quote! {
            let d = ffi::AgData::new().within_unique_ptr();
            assert_eq!(d.pub_field(), 1);
            assert_eq!(unsafe { ffi::AgData::s_pub() }, 10);
            assert_eq!(d.sum(), 57);
        },
        quote! { generate!("AgData") },
        None,
        Some(make_string_absence_finder(vec![
            "BindingGenerationFailure".to_string(),
            "This data member".to_string(),
            "fn prot_field".to_string(),
            "fn priv_field".to_string(),
            "fn s_prot".to_string(),
            "fn s_priv".to_string(),
        ])),
        None,
    );
}

/// A static data member of a class template which is not public gets no
/// accessor and no note on an instantiation, where a public one is presented.
#[test]
fn test_non_public_template_static_member_gets_no_accessor_and_no_note() {
    let hdr = indoc! {"
        #include <cstdint>
        template <typename T> class AgTmpl {
        public:
            T v{};
            static int32_t s_pub;
            static int32_t total() { return s_pub + s_priv; }
        private:
            static int32_t s_priv;
        };
        template <typename T> int32_t AgTmpl<T>::s_pub = 2;
        template <typename T> int32_t AgTmpl<T>::s_priv = 3;
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(unsafe { ffi::AgTmplI::s_pub() }, 2);
            assert_eq!(ffi::AgTmplI::total(), 5);
        },
        quote! {
            concrete!("AgTmpl<int32_t>", AgTmplI)
            instantiable!("AgTmplI")
        },
        None,
        Some(make_string_absence_finder(vec![
            "BindingGenerationFailure".to_string(),
            "This data member".to_string(),
            "fn s_priv".to_string(),
        ])),
        None,
    );
}
