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

/// The names autocxx's prelude gives the stand-ins it hands bindgen, under the
/// spellings both before and after bindgen moves one to the type it replaces.
const STAND_IN_NAMES: &[&str] = &[
    "Box",
    "String",
    "UniquePtr",
    "SharedPtr",
    "WeakPtr",
    "CxxString",
    "CxxVector",
    "CppStringView",
    "str",
    "Str",
    "string",
    "vector",
    "unique_ptr",
    "shared_ptr",
    "weak_ptr",
    "string_view",
];

/// Names in the Rust prelude, or in the paths the generated code writes.
const RUST_PRELUDE_NAMES: &[&str] = &[
    "Option",
    "Vec",
    "Result",
    "Some",
    "None",
    "Ok",
    "Err",
    "Send",
    "Sync",
    "Copy",
    "Clone",
    "Drop",
    "Default",
    "Sized",
    "Unpin",
    "Iterator",
    "IntoIterator",
    "Extend",
    "From",
    "Into",
    "TryFrom",
    "TryInto",
    "AsRef",
    "AsMut",
    "ToString",
    "ToOwned",
    "Fn",
    "FnMut",
    "FnOnce",
    "PartialEq",
    "Eq",
    "PartialOrd",
    "Ord",
    "PhantomData",
    "ManuallyDrop",
    "MaybeUninit",
];

/// Names of cxx's and autocxx's own vocabulary.
const BINDING_VOCABULARY_NAMES: &[&str] = &[
    "Pin",
    "ExternType",
    "Exception",
    "c_int",
    "CppRef",
    "CppPin",
    "New",
    "MoveRef",
    "WithinBox",
    "WithinUniquePtr",
    "Emplace",
];

/// The Rust name of a class named `name`: bindgen escapes a primitive's name.
fn rust_name_of(name: &str) -> proc_macro2::Ident {
    if name == "str" {
        format_ident!("str_")
    } else {
        format_ident!("{name}")
    }
}

/// A global class of each name, held by value, by reference and mutated
/// through `Pin<&mut Self>`, in a header which also uses the standard types
/// the prelude replaces.
fn run_classes_named(names: &[&str], pod: bool) {
    let mut hdr = String::from(indoc! {"
        #include <cstdint>
        #include <memory>
        #include <string>
        #include <vector>
        #include <cxx.h>
        inline uint32_t text_len(const std::string& s) { return static_cast<uint32_t>(s.size()); }
        inline uint32_t items(const std::vector<int32_t>& v) { return static_cast<uint32_t>(v.size()); }
        inline std::unique_ptr<std::string> owned_text() { return std::unique_ptr<std::string>(new std::string(\"abc\")); }
        inline uint32_t rust_text_len(const rust::String& s) { return static_cast<uint32_t>(s.size()); }
    "});
    for name in names {
        hdr.push_str(&format!(
            "struct {name} {{\n\
             \x20   {name}() : v(7) {{}}\n\
             \x20   int32_t get() const {{ return v; }}\n\
             \x20   void set(int32_t x) {{ v = x; }}\n\
             \x20   int32_t v;\n\
             }};\n\
             inline {name} create_{name}() {{ return {name}(); }}\n\
             inline int32_t read_{name}(const {name}& n) {{ return n.v; }}\n"
        ));
    }
    let checks = names.iter().map(|name| {
        let ty = rust_name_of(name);
        let create = format_ident!("create_{name}");
        let read = format_ident!("read_{name}");
        if pod {
            quote! {
                let mut n = ffi::#create();
                assert_eq!(ffi::#read(&n), 7);
                ::core::pin::Pin::new(&mut n).set(9);
                assert_eq!(n.get(), 9);
                assert_eq!(ffi::#ty { v: 3 }.get(), 3);
            }
        } else {
            quote! {
                let mut n = ffi::#create().within_unique_ptr();
                assert_eq!(ffi::#read(&n), 7);
                n.pin_mut().set(9);
                assert_eq!(n.get(), 9);
                assert_eq!(ffi::#ty::new().within_unique_ptr().get(), 7);
            }
        }
    });
    let rs = quote! {
        assert_eq!(ffi::text_len(&ffi::owned_text()), 3);
        let mut v = ::cxx::CxxVector::<i32>::new();
        v.pin_mut().push(1);
        assert_eq!(ffi::items(&v), 1);
        assert_eq!(ffi::rust_text_len(&"hello".to_string()), 5);
        #(#checks)*
    };
    let classes: Vec<String> = names
        .iter()
        .map(|name| rust_name_of(name).to_string())
        .collect();
    let classes: Vec<&str> = classes.iter().map(String::as_str).collect();
    let mut functions = vec!["text_len", "items", "owned_text", "rust_text_len"];
    let named: Vec<String> = names
        .iter()
        .flat_map(|name| [format!("create_{name}"), format!("read_{name}")])
        .collect();
    functions.extend(named.iter().map(String::as_str));
    if pod {
        run_test("", &hdr, rs, &functions, &classes);
    } else {
        functions.extend(classes);
        run_test("", &hdr, rs, &functions, &[]);
    }
}

#[test]
fn test_classes_named_like_prelude_stand_ins() {
    run_classes_named(STAND_IN_NAMES, false);
}

#[test]
fn test_pod_classes_named_like_prelude_stand_ins() {
    run_classes_named(STAND_IN_NAMES, true);
}

#[test]
fn test_classes_named_like_rust_prelude_items() {
    run_classes_named(RUST_PRELUDE_NAMES, false);
}

#[test]
fn test_pod_classes_named_like_rust_prelude_items() {
    run_classes_named(RUST_PRELUDE_NAMES, true);
}

#[test]
fn test_classes_named_like_binding_vocabulary() {
    run_classes_named(BINDING_VOCABULARY_NAMES, false);
}

#[test]
fn test_pod_classes_named_like_binding_vocabulary() {
    run_classes_named(BINDING_VOCABULARY_NAMES, true);
}

/// The `AsRef` an upcast writes, beside a class of the user's of that name.
#[test]
fn test_upcast_beside_a_class_named_as_ref() {
    let hdr = indoc! {"
        #include <cstdint>
        struct AsRef { int32_t v; };
        struct Base {
            Base() : b(5) {}
            int32_t base_value() const { return b; }
            int32_t b;
        };
        struct Derived : public Base {
            Derived() {}
        };
        inline AsRef make_as_ref() { return AsRef{4}; }
    "};
    let rs = quote! {
        let d = ffi::Derived::new().within_unique_ptr();
        let derived: &ffi::Derived = &d;
        let b: &ffi::Base = derived.as_ref();
        assert_eq!(b.base_value(), 5);
        assert_eq!(ffi::make_as_ref().v, 4);
    };
    run_test("", hdr, rs, &["Base", "Derived", "make_as_ref"], &["AsRef"]);
}

/// A bitfield, whose storage helper bindgen writes beside the bindings, in a
/// header with classes named after the traits the helper uses and a
/// namespace named `core`.
#[test]
fn test_bitfield_beside_classes_named_like_its_traits() {
    let hdr = indoc! {"
        #include <cstdint>
        struct AsRef { int32_t v; };
        struct AsMut { int32_t v; };
        namespace core {
        struct Flags {
            uint32_t a : 3;
            uint32_t b : 5;
        };
        inline Flags make_flags() { Flags f; f.a = 5; f.b = 9; return f; }
        inline uint32_t flag_b(const Flags& f) { return f.b; }
        } // namespace core
        inline AsRef make_as_ref() { return AsRef{1}; }
        inline AsMut make_as_mut() { return AsMut{2}; }
    "};
    let rs = quote! {
        let f = ffi::core::make_flags().within_unique_ptr();
        assert_eq!(ffi::core::flag_b(&f), 9);
        assert_eq!(ffi::make_as_ref().v + ffi::make_as_mut().v, 3);
    };
    run_test(
        "",
        hdr,
        rs,
        &[
            "core::make_flags",
            "core::flag_b",
            "make_as_ref",
            "make_as_mut",
        ],
        &["AsRef", "AsMut"],
    );
}

/// A class template whose field names an inner type of its parameter, which
/// bindgen reaches through a trait bounded by the traits the field derives,
/// beside classes named after those traits.
#[test]
fn test_dependent_inner_type_beside_classes_named_like_its_traits() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Default { int32_t v; };
        struct Copy { int32_t v; };
        struct Clone { int32_t v; };
        struct PartialEq { int32_t v; };
        struct Eq { int32_t v; };
        struct PartialOrd { int32_t v; };
        struct Ord { int32_t v; };
        struct Traits { typedef int32_t value_type; };
        template <typename T> struct Holder { typename T::value_type value; };
        inline Holder<Traits> make_held() { Holder<Traits> h; h.value = 5; return h; }
        inline int32_t held(const Holder<Traits>& h) { return h.value; }
        inline int32_t sum(Default a, Copy b, Clone c, PartialEq d, Eq e, PartialOrd f, Ord g) {
            return a.v + b.v + c.v + d.v + e.v + f.v + g.v;
        }
    "};
    let rs = quote! {
        let h = ffi::make_held();
        assert_eq!(ffi::held(&h), 5);
        let total = ffi::sum(
            ffi::Default { v: 1 },
            ffi::Copy { v: 2 },
            ffi::Clone { v: 3 },
            ffi::PartialEq { v: 4 },
            ffi::Eq { v: 5 },
            ffi::PartialOrd { v: 6 },
            ffi::Ord { v: 7 },
        );
        assert_eq!(total, 28);
    };
    run_test(
        "",
        hdr,
        rs,
        &["make_held", "held", "sum"],
        &[
            "Default",
            "Copy",
            "Clone",
            "PartialEq",
            "Eq",
            "PartialOrd",
            "Ord",
        ],
    );
}
