// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Names the generated C++ writes from the global namespace.

use autocxx_integration_tests::{run_test, run_test_ex};
use indoc::indoc;
use quote::quote;

/// A global class beside a same-named class which a `using namespace` at the
/// end of the header makes visible at global scope: the plain name is
/// ambiguous there, the qualified one is not.
#[test]
fn test_global_class_beside_one_a_using_directive_brings_in() {
    let hdr = indoc! {"
        #include <cstdint>
        struct qn_Gadget {
            qn_Gadget() : v(7) {}
            uint32_t v;
        };
        inline qn_Gadget qn_make_gadget() { return qn_Gadget(); }
        inline uint32_t qn_gadget_value(const qn_Gadget& g) { return g.v; }
        namespace qn_lib {
            struct qn_Gadget { uint32_t w; };
        }
        using namespace qn_lib;
    "};
    let rs = quote! {
        let g = ffi::qn_make_gadget().within_box();
        assert_eq!(ffi::qn_gadget_value(&g), 7);
    };
    run_test("", hdr, rs, &["qn_make_gadget", "qn_gadget_value"], &[]);
}

/// A `std::function` autocxx makes for a closure, written after a
/// `using namespace` brings in a second class of its parameter's name: the
/// parameter stays the global one.
#[test]
fn test_closure_type_beside_a_class_a_using_directive_brings_in() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <functional>
        struct qn_Gizmo {
            qn_Gizmo() : v(11) {}
            uint32_t v;
        };
        inline uint32_t qn_gizmo_value(const qn_Gizmo& g) { return g.v; }
        inline uint32_t qn_visit(std::function<uint32_t(const qn_Gizmo&)> f) {
            qn_Gizmo g;
            return f(g) + 1;
        }
        namespace qn_cb {
            struct qn_Gizmo { uint32_t w; };
        }
        using namespace qn_cb;
    "};
    let rs = quote! {
        assert_eq!(ffi::qn_visit(|g| ffi::qn_gizmo_value(g)), 12);
    };
    run_test("", hdr, rs, &["qn_visit", "qn_gizmo_value"], &[]);
}

/// A user namespace holding a namespace named `std`: the standard library is
/// still the one the generated C++ means.
#[test]
fn test_user_namespace_holding_a_namespace_named_std() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <string>
        namespace qn_user {
            namespace std {
                struct string { int unused; };
                template <typename T> struct unique_ptr { T* unused; };
            }
            struct Item {
                Item() : v(3) {}
                uint32_t v;
                ::std::string name;
            };
            inline Item make_item() { return Item(); }
            inline uint32_t item_value(const Item& i) { return i.v; }
            inline ::std::string item_text() { return \"hi\"; }
        }
    "};
    let rs = quote! {
        let i = ffi::qn_user::make_item().within_box();
        assert_eq!(ffi::qn_user::item_value(&i), 3);
        assert_eq!(ffi::qn_user::item_text().to_str().expect("utf-8"), "hi");
    };
    run_test(
        "",
        hdr,
        rs,
        &[
            "qn_user::make_item",
            "qn_user::item_value",
            "qn_user::item_text",
        ],
        &[],
    );
}

/// Classes nested once and twice, constructed in place, passed, returned and
/// destroyed.
#[test]
fn test_nested_and_doubly_nested_classes() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace qn_nest {
            struct Outer {
                struct Inner {
                    struct Deep {
                        explicit Deep(uint32_t value) : v(value) {}
                        ~Deep() {}
                        uint32_t v;
                    };
                    Inner() : w(5) {}
                    ~Inner() {}
                    uint32_t w;
                };
            };
            inline Outer::Inner::Deep make_deep(uint32_t value) { return Outer::Inner::Deep(value); }
            inline uint32_t deep_value(const Outer::Inner::Deep& d) { return d.v; }
            inline uint32_t inner_value(const Outer::Inner& i) { return i.w; }
        }
    "};
    let rs = quote! {
        let d = ffi::qn_nest::Outer_Inner_Deep::new(9u32).within_box();
        assert_eq!(ffi::qn_nest::deep_value(&d), 9);
        let made = ffi::qn_nest::make_deep(4u32).within_box();
        assert_eq!(ffi::qn_nest::deep_value(&made), 4);
        let i = ffi::qn_nest::Outer_Inner::new().within_box();
        assert_eq!(ffi::qn_nest::inner_value(&i), 5);
    };
    run_test(
        "",
        hdr,
        rs,
        &[
            "qn_nest::Outer::Inner",
            "qn_nest::Outer::Inner::Deep",
            "qn_nest::make_deep",
            "qn_nest::deep_value",
            "qn_nest::inner_value",
        ],
        &[],
    );
}

/// Methods called through member pointers and a function taking a function
/// pointer, every type in a namespace.
#[test]
fn test_member_and_function_pointers_naming_namespaced_classes() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace qn_ptr {
            struct R {
                explicit R(uint32_t value) : v(value) {}
                uint32_t v;
            };
            struct C {
                C() : base(10) {}
                R plus(const C& other) const { return R(base + other.base); }
                R plus(uint32_t extra) const { return R(base + extra); }
                uint32_t base;
            };
            inline R qn_twice(const C& c) { return R(2 * c.base); }
            inline uint32_t apply(R (*f)(const C&), const C& c) { return f(c).v; }
            inline uint32_t apply_twice(const C& c) { return apply(&qn_twice, c); }
            inline uint32_t r_value(const R& r) { return r.v; }
        }
    "};
    let rs = quote! {
        let c = ffi::qn_ptr::C::new().within_box();
        let other = ffi::qn_ptr::C::new().within_box();
        assert_eq!(ffi::qn_ptr::r_value(&c.plus(&other).within_box()), 20);
        assert_eq!(ffi::qn_ptr::r_value(&c.plus1(5u32).within_box()), 15);
        assert_eq!(ffi::qn_ptr::apply_twice(&c), 20);
    };
    run_test(
        "",
        hdr,
        rs,
        &[
            "qn_ptr::C",
            "qn_ptr::R",
            "qn_ptr::apply_twice",
            "qn_ptr::r_value",
        ],
        &[],
    );
}

/// Enumerators of a scoped and an unscoped enum in a namespace, nested in a
/// class too.
#[test]
fn test_enumerators_in_namespaces() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace qn_en {
            enum class Scoped { First = 1, Second = 2 };
            enum Unscoped { UFirst = 3, USecond = 4 };
            struct Holder {
                enum Inner { IFirst = 5, ISecond = 6 };
            };
            inline Scoped next(Scoped s) { return s == Scoped::First ? Scoped::Second : Scoped::First; }
            inline Unscoped unext(Unscoped u) { return u == UFirst ? USecond : UFirst; }
            inline Holder::Inner inext(Holder::Inner i) { return i == Holder::IFirst ? Holder::ISecond : Holder::IFirst; }
        }
    "};
    let rs = quote! {
        assert!(ffi::qn_en::next(ffi::qn_en::Scoped::First) == ffi::qn_en::Scoped::Second);
        assert!(ffi::qn_en::unext(ffi::qn_en::Unscoped::UFirst) == ffi::qn_en::Unscoped::USecond);
        assert!(ffi::qn_en::inext(ffi::qn_en::Holder_Inner::IFirst) == ffi::qn_en::Holder_Inner::ISecond);
    };
    run_test(
        "",
        hdr,
        rs,
        &["qn_en::next", "qn_en::unext", "qn_en::inext"],
        &[],
    );
}

/// A class named like the namespace it is in.
#[test]
fn test_class_named_like_its_namespace() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace qn_Same {
            struct qn_Same {
                qn_Same() : v(11) {}
                uint32_t get() const { return v; }
                uint32_t v;
            };
            inline uint32_t read(const qn_Same& s) { return s.v; }
        }
    "};
    let rs = quote! {
        let s = ffi::qn_Same::qn_Same::new().within_box();
        assert_eq!(s.get(), 11);
        assert_eq!(ffi::qn_Same::read(&s), 11);
    };
    run_test("", hdr, rs, &["qn_Same::qn_Same", "qn_Same::read"], &[]);
}

/// A Rust subclass of a nested class: the peer derives from the class C++
/// names, not from the name bindgen flattened it to.
#[test]
fn test_subclass_of_nested_class() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace qn_sub {
            struct Outer {
                class Base {
                public:
                    Base() {}
                    virtual ~Base() {}
                    virtual uint32_t value() const { return 1; }
                };
            };
            inline uint32_t call_value(const Outer::Base& b) { return b.value(); }
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let o = MySub::new_rust_owned(MySub { cpp_peer: Default::default() });
            assert_eq!(ffi::qn_sub::call_value(o.borrow().as_ref()), 42);
        },
        quote! {
            generate!("qn_sub::call_value")
            subclass!("qn_sub::Outer_Base", MySub)
        },
        None,
        None,
        Some(quote! {
            use autocxx::subclass::CppSubclass;
            #[autocxx::subclass::subclass]
            pub struct MySub {}
            impl ffi::qn_sub::Outer_Base_methods for MySub {
                fn value(&self) -> u32 {
                    42
                }
            }
        }),
    );
}

/// A superclass declaring a nested class named like the holder autocxx
/// generates for its subclass: inside the subclass the holder is still the
/// generated one.
#[test]
fn test_subclass_of_a_class_naming_a_member_like_its_holder() {
    let hdr = indoc! {"
        #include <cstdint>
        class qn_HBase {
        public:
            struct HSubHolder { int unused; };
            qn_HBase() {}
            virtual ~qn_HBase() {}
            virtual uint32_t value() const { return 1; }
        };
        inline uint32_t qn_call_value(const qn_HBase& b) { return b.value(); }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let o = HSub::new_rust_owned(HSub { cpp_peer: Default::default() });
            assert_eq!(ffi::qn_call_value(o.borrow().as_ref()), 43);
        },
        quote! {
            generate!("qn_call_value")
            subclass!("qn_HBase", HSub)
        },
        None,
        None,
        Some(quote! {
            use autocxx::subclass::CppSubclass;
            #[autocxx::subclass::subclass]
            pub struct HSub {}
            impl ffi::qn_HBase_methods for HSub {
                fn value(&self) -> u32 {
                    43
                }
            }
        }),
    );
}
