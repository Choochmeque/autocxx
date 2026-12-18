// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Items whose names coincide with names bindgen or autocxx use for something
//! else: helper methods, base-class fields, flattened nested types and
//! operators.

use crate::code_checkers::{make_checks, CppMatcher};
use autocxx_integration_tests::{
    directives_from_lists, make_msvc_warning_scope, run_test, run_test_ex, BuilderModifier,
};
use indoc::indoc;
use quote::{format_ident, quote};

/// A class with a bitfield, which brings bindgen's `__BindgenBitfieldUnit`
/// and its `get`/`set` methods, and the class's own `new_bitfield_1` and
/// accessors.
const BITFIELD: &str = indoc! {"
    struct Bits {
        unsigned a : 3;
        unsigned b : 4;
    };
"};

/// Two runs of bitfields, which bindgen gives a storage unit each, and so a
/// `new_bitfield_2`.
const SPLIT_BITFIELD: &str = indoc! {"
    struct Split {
        unsigned a : 3;
        int x;
        unsigned b : 2;
    };
"};

/// A union as a member, which brings bindgen's `__BindgenUnionField` and the
/// traits it implements.
const UNION: &str = indoc! {"
    union U { int a; float b; };
    struct W { U u; };
"};

/// A flexible array member, which brings bindgen's `__IncompleteArrayField`.
/// cl.exe warns of it as an extension, C4200, which is what the fixture is.
const FLEXIBLE_ARRAY: &str = indoc! {"
    struct F { int n; int data[]; };
"};

/// A global function `name` beside `types`, which bindgen gives `ty`'s
/// helper `impl` blocks: the function is still a free function.
fn run_free_function_beside(types: &str, ty: &str, name: &str) {
    run_free_function_beside_ex(types, ty, name, None);
}

/// [`run_free_function_beside`] for [`FLEXIBLE_ARRAY`].
fn run_free_function_beside_flexible_array(name: &str) {
    run_free_function_beside_ex(FLEXIBLE_ARRAY, "F", name, make_msvc_warning_scope(&[4200]));
}

fn run_free_function_beside_ex(
    types: &str,
    ty: &str,
    name: &str,
    builder_modifier: Option<BuilderModifier>,
) {
    let hdr = format!("{types}inline int {name}() {{ return 7; }}\n");
    let ident = format_ident!("{name}");
    run_test_ex(
        "",
        &hdr,
        quote! { assert_eq!(ffi::#ident(), autocxx::c_int(7)); },
        directives_from_lists(&[name, ty], &[], None),
        builder_modifier,
        None,
        None,
    );
}

#[test]
fn test_free_function_get_beside_bitfield() {
    run_free_function_beside(BITFIELD, "Bits", "get");
}

#[test]
fn test_free_function_set_beside_bitfield() {
    run_free_function_beside(BITFIELD, "Bits", "set");
}

#[test]
fn test_free_function_get_bit_beside_bitfield() {
    run_free_function_beside(BITFIELD, "Bits", "get_bit");
}

#[test]
fn test_free_function_set_bit_beside_bitfield() {
    run_free_function_beside(BITFIELD, "Bits", "set_bit");
}

#[test]
fn test_free_function_new_bitfield_1_beside_bitfield() {
    run_free_function_beside(BITFIELD, "Bits", "new_bitfield_1");
}

/// Named as bindgen names the getter of the bitfield `a`.
#[test]
fn test_free_function_named_like_a_bitfield_getter() {
    run_free_function_beside(BITFIELD, "Bits", "a");
}

/// Named as bindgen names the setter of the bitfield `b`.
#[test]
fn test_free_function_named_like_a_bitfield_setter() {
    run_free_function_beside(BITFIELD, "Bits", "set_b");
}

#[test]
fn test_free_functions_new_bitfield_beside_split_bitfields() {
    let hdr = format!(
        "{SPLIT_BITFIELD}inline int new_bitfield_1() {{ return 1; }}\n\
         inline int new_bitfield_2() {{ return 2; }}\n"
    );
    run_test(
        "",
        &hdr,
        quote! {
            assert_eq!(ffi::new_bitfield_1(), autocxx::c_int(1));
            assert_eq!(ffi::new_bitfield_2(), autocxx::c_int(2));
        },
        &["new_bitfield_1", "new_bitfield_2", "Split"],
        &[],
    );
}

#[test]
fn test_free_function_clone_beside_union_field() {
    run_free_function_beside(UNION, "W", "clone");
}

#[test]
fn test_free_function_as_ref_beside_union_field() {
    run_free_function_beside(UNION, "W", "as_ref");
}

#[test]
fn test_free_function_as_mut_beside_union_field() {
    run_free_function_beside(UNION, "W", "as_mut");
}

#[test]
fn test_free_function_set_beside_union() {
    run_free_function_beside(UNION, "U", "set");
}

#[test]
fn test_free_function_as_ptr_beside_flexible_array() {
    run_free_function_beside_flexible_array("as_ptr");
}

#[test]
fn test_free_function_as_mut_ptr_beside_flexible_array() {
    run_free_function_beside_flexible_array("as_mut_ptr");
}

#[test]
fn test_free_function_as_slice_beside_flexible_array() {
    run_free_function_beside_flexible_array("as_slice");
}

/// Every one of them at once, found by `generate_all!`.
#[test]
fn test_free_functions_named_like_helpers_in_generate_all() {
    let hdr = format!(
        "{BITFIELD}{UNION}{FLEXIBLE_ARRAY}\
         inline int get() {{ return 1; }}\n\
         inline int set() {{ return 2; }}\n\
         inline int clone() {{ return 3; }}\n\
         inline int as_ptr() {{ return 4; }}\n\
         inline int new_bitfield_1() {{ return 5; }}\n"
    );
    run_test_ex(
        "",
        &hdr,
        quote! {
            assert_eq!(ffi::get(), autocxx::c_int(1));
            assert_eq!(ffi::set(), autocxx::c_int(2));
            assert_eq!(ffi::clone(), autocxx::c_int(3));
            assert_eq!(ffi::as_ptr(), autocxx::c_int(4));
            assert_eq!(ffi::new_bitfield_1(), autocxx::c_int(5));
        },
        quote! { generate_all!() },
        make_msvc_warning_scope(&[4200]),
        None,
        None,
    );
}

/// A method of the class with the bitfield keeps being one.
#[test]
fn test_method_beside_bitfield_helpers_stays_a_method() {
    let hdr = indoc! {"
        struct Bits {
            unsigned a : 3;
            int get() const { return 9; }
        };
        inline int get() { return 7; }
    "};
    run_test(
        "",
        hdr,
        quote! {
            let b = ffi::Bits::new().within_unique_ptr();
            assert_eq!(b.get(), autocxx::c_int(9));
            assert_eq!(ffi::get(), autocxx::c_int(7));
        },
        &["get", "Bits"],
        &[],
    );
}

const INNER: &str = indoc! {"
    struct Inner { int a; };
"};

/// A member whose name only starts like bindgen's base-class fields.
#[test]
fn test_member_named_like_a_base_field_keeps_its_type() {
    let hdr = format!(
        "{INNER}struct S {{ Inner _baseline; int y; }};\n\
         inline int read(const S& s) {{ return s._baseline.a + s.y; }}\n"
    );
    run_test(
        "",
        &hdr,
        quote! {
            let s = ffi::S { _baseline: ffi::Inner { a: 1 }, y: 2 };
            assert_eq!(ffi::read(&s), autocxx::c_int(3));
        },
        &["read"],
        &["S"],
    );
}

/// Members C++ itself names exactly as bindgen names base-class fields, in a
/// class with no bases.
#[test]
fn test_members_named_as_base_fields_keep_their_type() {
    let hdr = format!(
        "{INNER}struct S {{ Inner _base; Inner _base_1; int y; }};\n\
         inline int read(const S& s) {{ return s._base.a + s._base_1.a + s.y; }}\n"
    );
    run_test(
        "",
        &hdr,
        quote! {
            let s = ffi::S { _base: ffi::Inner { a: 1 }, _base_1: ffi::Inner { a: 2 }, y: 4 };
            assert_eq!(ffi::read(&s), autocxx::c_int(7));
        },
        &["read"],
        &["S"],
    );
}

/// A real base beside a member named like a later base's field.
#[test]
fn test_base_and_member_named_as_base_field() {
    let hdr = format!(
        "{INNER}struct B {{ int b; }};\n\
         struct D : B {{ Inner _base_1; int y; }};\n\
         inline int read(const D& d) {{ return d.b + d._base_1.a + d.y; }}\n"
    );
    run_test(
        "",
        &hdr,
        quote! {
            let d = ffi::D { _base: ffi::B { b: 1 }, _base_1: ffi::Inner { a: 2 }, y: 4 };
            assert_eq!(ffi::read(&d), autocxx::c_int(7));
        },
        &["read"],
        &["D", "B"],
    );
}

/// `Outer::Inner` is flattened to `Outer_Inner`, which a function also has.
/// The type keeps its C++ name; the function yields the Rust name to it, as
/// any function sharing a type's name does.
fn run_nested_type_and_function(hdr: &str) {
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::take(ffi::Outer_Inner { a: 3 }), autocxx::c_int(3));
        },
        &["take", "Outer_Inner"],
        &["Outer_Inner"],
    );
}

#[test]
fn test_nested_type_then_function_of_its_flattened_name() {
    run_nested_type_and_function(indoc! {"
        struct Outer { struct Inner { int a; }; };
        inline int Outer_Inner(int x) { return x + 1; }
        inline int take(Outer::Inner i) { return i.a; }
    "});
}

#[test]
fn test_function_then_nested_type_of_its_name() {
    run_nested_type_and_function(indoc! {"
        inline int Outer_Inner(int x) { return x + 1; }
        struct Outer { struct Inner { int a; }; };
        inline int take(Outer::Inner i) { return i.a; }
    "});
}

#[test]
fn test_nested_type_and_function_in_a_namespace() {
    let hdr = indoc! {"
        namespace n {
        struct Outer { struct Inner { int a; }; };
        inline int Outer_Inner(int x) { return x + 1; }
        inline int take(Outer::Inner i) { return i.a; }
        }
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::n::take(ffi::n::Outer_Inner { a: 3 }), autocxx::c_int(3));
        },
        &["n::take", "n::Outer_Inner"],
        &["n::Outer_Inner"],
    );
}

#[test]
fn test_nested_enum_and_function_of_its_flattened_name() {
    let hdr = indoc! {"
        struct Outer { enum class Inner { A, B }; };
        inline int Outer_Inner(int x) { return x + 1; }
        inline int take(Outer::Inner i) { return i == Outer::Inner::B ? 2 : 1; }
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::take(ffi::Outer_Inner::B), autocxx::c_int(2));
        },
        &["take", "Outer_Inner"],
        &[],
    );
}

/// A class whose name ends as autocxx's rename of every function does.
#[test]
fn test_class_named_with_the_function_rename_suffix() {
    let hdr = indoc! {"
        struct Widget_bindgen_original { int a; };
        inline int take(Widget_bindgen_original w) { return w.a; }
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::take(ffi::Widget_bindgen_original { a: 6 }), autocxx::c_int(6));
        },
        &["take"],
        &["Widget_bindgen_original"],
    );
}

const MAP_HDR: &str = indoc! {"
    #include <cstdint>
    #include <map>
    #include <memory>
    inline std::unique_ptr<std::map<int, int>> make_map() {
        return std::make_unique<std::map<int, int>>();
    }
"};

/// A function whose name only starts like an operator's is checked as any
/// other function is.
#[test]
fn test_function_named_like_an_operator_is_signature_checked() {
    let hdr = format!(
        "{MAP_HDR}inline uint32_t operatorCount(const std::map<int, int>& m) \
         {{ return static_cast<uint32_t>(m.size()); }}\n"
    );
    run_test_ex(
        "",
        &hdr,
        quote! {
            let m = ffi::make_map();
            assert_eq!(ffi::operatorCount(&m), 0);
        },
        directives_from_lists(&["make_map", "operatorCount"], &[], None),
        None,
        Some(make_checks(vec![Box::new(CppMatcher::new(
            &["decltype(&::operatorCount)"],
            &[],
        ))])),
        None,
    );
}

#[test]
fn test_method_named_like_an_operator_is_signature_checked() {
    let hdr = format!(
        "{MAP_HDR}class Shelf {{\n\
         public:\n\
             uint32_t operatorCount(const std::map<int, int>& m) const \
         {{ return static_cast<uint32_t>(m.size()); }}\n\
         }};\n"
    );
    run_test_ex(
        "",
        &hdr,
        quote! {
            let m = ffi::make_map();
            let s = ffi::Shelf::new().within_unique_ptr();
            assert_eq!(s.operatorCount(&m), 0);
        },
        directives_from_lists(&["make_map", "Shelf"], &[], None),
        None,
        Some(make_checks(vec![Box::new(CppMatcher::new(
            &["decltype(&C::operatorCount)"],
            &[],
        ))])),
        None,
    );
}
