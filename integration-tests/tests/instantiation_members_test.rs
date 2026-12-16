// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Instantiations of class templates: their names and their members.

use autocxx_integration_tests::run_test;
use indoc::indoc;
use quote::quote;

/// A pointer among the arguments is part of the name, so an instantiation
/// over `int` keeps its name whether one over `int*` is used before it or not.
#[test]
fn test_pointer_arguments_are_spelled_into_concrete_names() {
    let hdr = indoc! {"
        #include <cstdint>
        template <typename T> struct Slot { T v; };
        inline Slot<int32_t*> make_pointer() { return Slot<int32_t*>{nullptr}; }
        inline Slot<int32_t**> make_pointer2() { return Slot<int32_t**>{nullptr}; }
        inline Slot<int32_t> make_value() { return Slot<int32_t>{3}; }
        inline int32_t value_of(const Slot<int32_t>& s) { return s.v; }
        inline bool is_null(const Slot<int32_t*>& s) { return s.v == nullptr; }
        inline bool is_null2(const Slot<int32_t**>& s) { return s.v == nullptr; }
    "};
    let rs = quote! {
        let p: cxx::UniquePtr<ffi::Slot_int32_t_ptr_AutocxxConcretePtr> = ffi::make_pointer();
        let p2: cxx::UniquePtr<ffi::Slot_int32_t_ptr_ptr_AutocxxConcretePtr> = ffi::make_pointer2();
        let v: cxx::UniquePtr<ffi::Slot_int32_t_AutocxxConcrete> = ffi::make_value();
        assert_eq!(ffi::value_of(&v), 3);
        assert!(ffi::is_null(&p));
        assert!(ffi::is_null2(&p2));
    };
    run_test(
        "",
        hdr,
        rs,
        &[
            "make_pointer",
            "make_pointer2",
            "make_value",
            "value_of",
            "is_null",
            "is_null2",
        ],
        &[],
    );
}
