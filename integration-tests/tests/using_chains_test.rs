// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Using-declarations naming a class which took the name by a
//! using-declaration of its own.

use crate::code_checkers::{make_checks, make_string_absence_finder, make_string_finder};
use autocxx_integration_tests::run_test_ex;
use indoc::indoc;
use quote::quote;

const HDR: &str = indoc! {"
    #include <cstdint>
    class UcBase {
    public:
        UcBase() {}
        virtual ~UcBase() {}
        virtual int32_t pick() const { return 1; }
    };
    class UcMid : public UcBase {
    protected:
        using UcBase::pick;
    };
    class UcSink : public UcMid {
    public:
        using UcMid::pick;
    };
    class UcLast : public UcSink {
    public:
        using UcSink::pick;
    };
    class UcMerging : public UcBase {
    public:
        using UcBase::pick;
        int32_t pick(int32_t v) const { return v; }
    };
    class UcPastMerge : public UcMerging {
    public:
        using UcMerging::pick;
    };
    inline int32_t uc_call(const UcSink& s) { return s.pick(); }
"};

/// The member reaches each class down a chain, whatever access the classes
/// between give it. A class between which merges a member of its own into the
/// set passes on no single member, so nothing is imported past it.
#[test]
fn test_chained_using_declarations_are_followed() {
    run_test_ex(
        "",
        HDR,
        quote! {
            assert_eq!(ffi::UcSink::new().within_unique_ptr().pick(), 1);
            assert_eq!(ffi::UcLast::new().within_unique_ptr().pick(), 1);
            assert!(!ffi::UcPastMerge::new().within_unique_ptr().is_null());
        },
        quote! {
            generate!("UcSink")
            generate!("UcLast")
            generate!("UcPastMerge")
        },
        None,
        None,
        None,
    );
}

/// `override_inherited!` follows the chain to the base declaring the method.
#[test]
fn test_override_inherited_follows_chained_using_declarations() {
    run_test_ex(
        "",
        HDR,
        quote! {
            let sub = MySink::default_rust_owned();
            assert_eq!(ffi::uc_call(sub.borrow().as_ref()), 9);
        },
        quote! {
            generate!("uc_call")
            subclass!("UcSink", MySink)
            override_inherited!("UcSink", "pick")
        },
        None,
        None,
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            #[derive(Default)]
            pub struct MySink;
            impl ffi::UcSink_methods for MySink {
                fn pick(&self) -> i32 {
                    9
                }
            }
        }),
    );
}

/// A class between which brings in the name from two bases passes on no
/// single member either, and the class past it gets a note.
#[test]
fn test_chain_through_two_using_declarations_of_one_name_imports_nothing() {
    let hdr = indoc! {"
        #include <cstdint>
        struct UcLeft { int32_t f() const { return 1; } };
        struct UcRight { int32_t f(int32_t v) const { return v; } };
        struct UcBoth : UcLeft, UcRight {
            using UcLeft::f;
            using UcRight::f;
        };
        struct UcPastBoth : UcBoth {
            using UcBoth::f;
        };
        inline int32_t uc_both(const UcPastBoth& b) { return b.f() + b.f(2); }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let b = ffi::UcPastBoth::new().within_unique_ptr();
            assert_eq!(ffi::uc_both(&b), 3);
        },
        quote! {
            generate!("UcPastBoth")
            generate!("uc_both")
        },
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "fn f (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
                "for a name more than one using-declaration brings in, here or in UcBoth"
                    .to_string(),
            ]),
            make_string_absence_finder(vec!["fn f1 (".to_string()]),
        ])),
        None,
    );
}
