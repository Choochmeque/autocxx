// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Member functions a class inherits from its bases.

use crate::code_checkers::{make_checks, make_string_finder};
use autocxx_integration_tests::{run_test_ex, run_test_expect_fail_with_errors_ex};
use indoc::indoc;
use quote::quote;

const BORROW_HDR: &str = indoc! {"
    #include <cstdint>
    #include <string>
    struct BwBase {
        std::string k;
        BwBase& set(const std::string& key, const std::string& value) { k = key + value; return *this; }
    };
    struct BwFamily {
        std::string k;
        BwFamily& put(const std::string& key, const std::string& value) { k = key + value; return *this; }
        BwFamily& put(const std::string& key, int32_t value) { k = key + std::to_string(value); return *this; }
    };
    struct BwDerived : BwBase {};
    struct BwDerived2 : BwDerived {};
    struct BwFamilyDerived : BwFamily {};
    struct BwUsing : private BwBase {
        using BwBase::set;
        const std::string& key() const { return k; }
    };
"};

/// A `returns_borrow_from!` directive written for a base's member applies to
/// the member a deriving class inherits, which is the same C++ function: one
/// member, one of an overload set, one brought in by a using-declaration and
/// one inherited over two levels.
#[test]
fn test_returns_borrow_from_reaches_inherited_members() {
    let rs = quote! {
        cxx::let_cxx_string!(key = "a");
        cxx::let_cxx_string!(value = "b");
        let mut d = ffi::BwDerived::new().within_unique_ptr();
        let base: std::pin::Pin<&mut ffi::BwBase> = d.pin_mut().set(&key, &value);
        assert_eq!(base.k().to_str().expect("utf-8"), "ab");
        let mut d2 = ffi::BwDerived2::new().within_unique_ptr();
        d2.pin_mut().set(&key, &value);
        let mut f = ffi::BwFamilyDerived::new().within_unique_ptr();
        let family: std::pin::Pin<&mut ffi::BwFamily> = f.pin_mut().put(&key, &value);
        assert_eq!(family.k().to_str().expect("utf-8"), "ab");
        f.pin_mut().put1(&key, 3i32);
        let mut u = ffi::BwUsing::new().within_unique_ptr();
        u.pin_mut().set(&key, &value);
        assert_eq!(u.key().to_str().expect("utf-8"), "ab");
    };
    run_test_ex(
        "",
        BORROW_HDR,
        rs,
        quote! {
            generate!("BwBase")
            generate!("BwFamily")
            generate!("BwDerived")
            generate!("BwDerived2")
            generate!("BwFamilyDerived")
            generate!("BwUsing")
            returns_borrow_from!("BwBase::set", "self")
            returns_borrow_from!("BwFamily::put", "self")
        },
        None,
        None,
        None,
    );
}

/// A directive naming the deriving class which disagrees with the base's is
/// a conflict on the inherited member; one which agrees is not.
#[test]
fn test_returns_borrow_from_on_base_and_derived_conflict() {
    let rs = quote! {
        cxx::let_cxx_string!(key = "a");
        cxx::let_cxx_string!(value = "b");
        let mut d = ffi::BwDerived2::new().within_unique_ptr();
        d.pin_mut().set(&key, &value);
    };
    run_test_ex(
        "",
        BORROW_HDR,
        rs,
        quote! {
            generate!("BwBase")
            generate!("BwDerived")
            generate!("BwDerived2")
            returns_borrow_from!("BwBase::set", "self")
            returns_borrow_from!("BwDerived::set", "key")
            returns_borrow_from!("BwDerived2::set", "self")
        },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "Two 'returns_borrow_from' directives reach BwDerived::set and disagree".to_string(),
        ])])),
        None,
    );
}

/// A directive naming an instantiation's static member, under the concrete
/// type's name, applies to the static a deriving class inherits and to its
/// forms leaving out default arguments.
#[test]
fn test_returns_borrow_from_reaches_inherited_instantiation_statics() {
    let hdr = indoc! {"
        #include <cstdint>
        template <typename T> struct BwT {
            T v{};
            static const int32_t& pick(const int32_t& a, const int32_t& b, int32_t c = 0) { (void)b; (void)c; return a; }
        };
        struct BwTDerived : BwT<int32_t> {};
    "};
    let rs = quote! {
        let a = 3i32;
        let b = 2i32;
        let picked: &i32 = ffi::BwTDerived::pick(&a, &b, 0);
        assert_eq!(*picked, 3);
        let picked: &i32 = ffi::BwTDerived::pick_omit1(&a, &b);
        assert_eq!(*picked, 3);
        let picked: &i32 = ffi::BwTInt::pick_omit1(&a, &b);
        assert_eq!(*picked, 3);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            concrete!("BwT<int32_t>", BwTInt)
            instantiable!("BwTInt")
            generate!("BwTDerived")
            returns_borrow_from!("BwTInt::pick", "a")
        },
        None,
        None,
        None,
    );
}

const CALLBACK_HDR: &str = indoc! {"
    #include <cstdint>
    struct CbBase {
        int32_t n = 3;
        int32_t each(void (*f)(int32_t, void*), void* user) const {
            for (int32_t i = 0; i < n; ++i) { f(i, user); }
            return n;
        }
    };
    struct CbDerived : CbBase {};
    struct CbDerived2 : CbDerived {};
    struct CbUsing : private CbBase {
        using CbBase::each;
    };
    struct CbSplit : CbBase {
        using CbBase::each;
        int32_t each(void (*f)(int32_t, void*), void* user, int32_t times) const {
            for (int32_t i = 0; i < times; ++i) { f(i, user); }
            return times;
        }
    };
"};

/// A `callback!` directive written for a base's member applies to the member
/// a deriving class inherits: one member, one brought in by a
/// using-declaration and one inherited over two levels.
#[test]
fn test_callback_reaches_inherited_members() {
    let rs = quote! {
        let visited = ::std::cell::Cell::new(0);
        let d = ffi::CbDerived::new().within_unique_ptr();
        assert_eq!(d.each(|i| visited.set(visited.get() + i + 1)), 3);
        assert_eq!(visited.get(), 6);
        let d2 = ffi::CbDerived2::new().within_unique_ptr();
        assert_eq!(d2.each(|i| visited.set(visited.get() + i)), 3);
        assert_eq!(visited.get(), 9);
        let u = ffi::CbUsing::new().within_unique_ptr();
        assert_eq!(u.each(|_| visited.set(visited.get() + 1)), 3);
        assert_eq!(visited.get(), 12);
    };
    run_test_ex(
        "",
        CALLBACK_HDR,
        rs,
        quote! {
            generate!("CbBase")
            generate!("CbDerived")
            generate!("CbDerived2")
            generate!("CbUsing")
            callback!("CbBase::each", scope = call)
        },
        None,
        None,
        None,
    );
}

/// A directive naming the deriving class covers its overload set, its own
/// member beside one a using-declaration brings in, as one function.
#[test]
fn test_callback_covers_an_overload_set_beside_an_inherited_member() {
    let rs = quote! {
        let visited = ::std::cell::Cell::new(0);
        let s = ffi::CbSplit::new().within_unique_ptr();
        assert_eq!(s.each(|_| visited.set(visited.get() + 1), 2), 2);
        assert_eq!(s.each1(|_| visited.set(visited.get() + 1)), 3);
        assert_eq!(visited.get(), 5);
    };
    run_test_ex(
        "",
        CALLBACK_HDR,
        rs,
        quote! {
            generate!("CbSplit")
            callback!("CbSplit::each", scope = call)
        },
        None,
        None,
        None,
    );
}

/// A directive naming the deriving class which disagrees with the base's is
/// a conflict on the inherited member.
#[test]
fn test_callback_on_base_and_derived_conflict() {
    run_test_expect_fail_with_errors_ex(
        "",
        CALLBACK_HDR,
        quote! {},
        quote! {
            generate!("CbBase")
            generate!("CbDerived")
            callback!("CbBase::each", scope = call)
            callback!("CbDerived::each", scope = forever)
        },
        None,
        &["Two 'callback' directives reach CbDerived::each and say different things"],
    );
}
