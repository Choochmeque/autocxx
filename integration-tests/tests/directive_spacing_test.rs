// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Directives name C++ items whatever the spacing of the name.

use autocxx_integration_tests::{
    do_run_test_manual, run_test_ex, run_test_expect_fail_with_error_ex,
};
use indoc::indoc;
use proc_macro2::Span;
use quote::quote;
use syn::Token;

/// Each way of spacing a name these tests write every directive with: around
/// each `::`, with tabs and at both ends, and with no space beside
/// punctuation.
const SPACINGS: &[fn(&str) -> String] = &[
    |name| {
        name.replace("::", " :: ")
            .replace(',', " , ")
            .replace('<', " < ")
    },
    |name| format!(" {}\t", name.replace("::", "\t::").replace(' ', "\t")),
    |name| {
        name.replace(" &", "&")
            .replace(", ", ",")
            .replace("< ", "<")
            .replace(" >", ">")
    },
];

const TYPES_HDR: &str = indoc! {"
    #include <cstdint>
    struct sp_Global {
        int32_t v;
    };
    inline int32_t sp_global_value(const sp_Global& g) { return g.v; }
    namespace sp_ns {
    struct Widget {
        int32_t v;
        int32_t get() const { return v; }
    };
    struct Outer {
        struct Inner {
            int32_t v;
        };
    };
    enum class Color : int32_t { Red = 1, Green = 2 };
    inline int32_t twice(int32_t x) { return x * 2; }
    inline Outer::Inner make_inner() {
        Outer::Inner i;
        i.v = 9;
        return i;
    }
    inline int32_t color_value(Color c) { return static_cast<int32_t>(c); }
    }
"};

/// `generate!`, `generate_pod!`, `pod!`, `enum_style!` and `derive!` take a
/// type or a function however its name is spaced, and a name written twice
/// with different spacing is one request.
#[test]
fn test_spacing_names_types_and_functions() {
    for spaced in SPACINGS {
        let [global_value, global, widget, inner, make_inner, twice, color_value, color] = [
            "sp_global_value",
            "sp_Global",
            "sp_ns::Widget",
            "sp_ns::Outer::Inner",
            "sp_ns::make_inner",
            "sp_ns::twice",
            "sp_ns::color_value",
            "sp_ns::Color",
        ]
        .map(spaced);
        run_test_ex(
            "",
            TYPES_HDR,
            quote! {
                let g = ffi::sp_Global { v: 7 };
                assert_eq!(ffi::sp_global_value(&g), 7);
                let w = ffi::sp_ns::Widget { v: 3 };
                assert_eq!(w.get(), 3);
                assert_eq!(ffi::sp_ns::make_inner().v, 9);
                assert_eq!(ffi::sp_ns::twice(4), 8);
                assert_eq!(ffi::sp_ns::color_value(ffi::sp_ns::Color::Green), 2);
                assert_eq!(format!("{:?}", ffi::sp_ns::Color::Red), "Red");
            },
            quote! {
                generate!(#global_value)
                generate_pod!(#global)
                generate!("sp_ns::Widget")
                generate!(#widget)
                pod!(#widget)
                generate_pod!(#inner)
                generate!(#make_inner)
                generate!(#twice)
                generate!(#color_value)
                enum_style!(RustifiedEnum, #color)
                derive!(#color, "Debug")
            },
            None,
            None,
            None,
        );
    }
}

const BLOCKS_HDR: &str = indoc! {"
    #include <cstdint>
    namespace sp_n {
    struct Widget {
        int32_t v;
        int32_t get() const { return v; }
        int32_t hidden() const { return v + 1; }
    };
    struct Blocked {
        int32_t v;
    };
    struct NoCtors {
        int32_t v;
    };
    inline int32_t value_of(const Widget& w) { return w.get(); }
    }
"};

/// `generate_ns!` takes a namespace, and the directives which withhold items
/// take their names, however they are spaced.
#[test]
fn test_spacing_namespace_and_blocks() {
    for spaced in SPACINGS {
        let [namespace, blocked, no_ctors, hidden] = [
            "sp_n",
            "sp_n::Blocked",
            "sp_n::NoCtors",
            "sp_n::Widget::hidden",
        ]
        .map(spaced);
        run_test_ex(
            "",
            BLOCKS_HDR,
            quote! {
                let w = ffi::sp_n::Widget::new().within_unique_ptr();
                assert_eq!(ffi::sp_n::value_of(&w), 0);
            },
            quote! {
                generate_ns!(#namespace)
                block!(#blocked)
                block_constructors!(#no_ctors)
                block_functions!(#hidden)
            },
            None,
            None,
            None,
        );
    }
}

/// A directive naming nothing is reported with the name as written, and a
/// name which differs by more than spacing names nothing.
#[test]
fn test_spacing_quoted_as_written_and_other_names_stay_apart() {
    run_test_expect_fail_with_error_ex(
        "",
        BLOCKS_HDR,
        quote! {},
        quote! {
            generate!("sp_n::value_of")
            block!(" sp_n :: Missing ")
        },
        "The 'block' directive for ' sp_n :: Missing ' matched nothing",
    );
    run_test_expect_fail_with_error_ex(
        "",
        BLOCKS_HDR,
        quote! {},
        quote! {
            generate!("sp_n::value_of")
            block!("sp_n::No Ctors")
        },
        "The 'block' directive for 'sp_n::No Ctors' matched nothing",
    );
}

const FUNCTIONS_HDR: &str = indoc! {"
    #include <cstdint>
    namespace spf {
    class Failure {
    public:
        explicit Failure(int32_t c) : c_(c) {}
        int32_t code() const { return c_; }
    private:
        int32_t c_;
    };
    inline int32_t fail(int32_t c) {
        if (c != 0) {
            throw Failure(c);
        }
        return 0;
    }
    inline int32_t each(void (*f)(int32_t, void*), void* context) {
        f(4, context);
        return 1;
    }
    struct Unit {
        int32_t id;
    };
    class Holder {
    public:
        Holder() : unit_{3} {}
        const Unit& unit() const { return unit_; }
        operator const ::spf::Unit &() const { return unit_; }
    private:
        Unit unit_;
    };
    }
"};

/// The directives naming a function take it however it is spaced, a
/// conversion operator's name included.
#[test]
fn test_spacing_function_directives() {
    for spaced in SPACINGS {
        let [fail, failure, each, unit, conversion] = [
            "spf::fail",
            "spf::Failure",
            "spf::each",
            "spf::Holder::unit",
            "spf::Holder::operator const spf::Unit &",
        ]
        .map(spaced);
        run_test_ex(
            "",
            FUNCTIONS_HDR,
            quote! {
                let mut e = ffi::spf::fail(3).expect_err("fail(3) throws");
                let f = e.take_as::<ffi::spf::Failure>().expect("a copy of the thrown object");
                assert_eq!(f.code(), 3);
                assert_eq!(ffi::spf::fail(0).ok(), Some(0));
                let seen = ::std::cell::Cell::new(0);
                assert_eq!(ffi::spf::each(|v| seen.set(v)), 1);
                assert_eq!(seen.get(), 4);
                let h = ffi::spf::Holder::new().within_unique_ptr();
                assert_eq!(h.unit().id, 3);
                assert_eq!(h.to_Unit().id, 3);
            },
            quote! {
                generate!("spf::fail")
                generate!("spf::Failure")
                throws!(#fail)
                exception!(#failure)
                generate!("spf::each")
                callback!(#each, scope = call)
                generate_pod!("spf::Unit")
                generate!("spf::Holder")
                returns_borrow_from!(#unit, "self")
                returns_borrow_from!(#conversion, "self")
            },
            None,
            None,
            None,
        );
    }
}

const SUBCLASS_HDR: &str = indoc! {"
    #include <cstdint>
    namespace sps {
    class Base {
    public:
        Base() {}
        virtual ~Base() {}
        virtual int32_t value() const { return 1; }
        int32_t call() const { return value(); }
    };
    class Derived : public Base {
    public:
        Derived() {}
    };
    inline int32_t call_it(const Base& b) { return b.call(); }
    }
"};

/// `subclass!` and `override_inherited!` take the superclass and the method
/// however they are spaced.
#[test]
fn test_spacing_subclass_and_override_inherited() {
    for spaced in SPACINGS {
        let [base, derived] = ["sps::Base", "sps::Derived"].map(spaced);
        let method = format!(" {}", spaced("value"));
        run_test_ex(
            "",
            SUBCLASS_HDR,
            quote! {
                let s = MySub::new_rust_owned(MySub { cpp_peer: Default::default() });
                assert_eq!(s.borrow().as_ref().call(), 2);
                let d = MyDerived::new_rust_owned(MyDerived { cpp_peer: Default::default() });
                assert_eq!(d.borrow().as_ref().call(), 3);
            },
            quote! {
                generate!("sps::Base")
                generate!("sps::Derived")
                subclass!(#base, MySub)
                subclass!(#derived, MyDerived)
                override_inherited!(#derived, #method)
            },
            None,
            None,
            Some(quote! {
                use autocxx::subclass::prelude::*;
                #[subclass]
                pub struct MySub;
                impl ffi::sps::Base_methods for MySub {
                    fn value(&self) -> i32 {
                        2
                    }
                }
                #[subclass]
                pub struct MyDerived;
                impl ffi::sps::Derived_methods for MyDerived {
                    fn value(&self) -> i32 {
                        3
                    }
                }
            }),
        );
    }
}

/// `extern_cpp_opaque_type!` takes the type however it is spaced.
#[test]
fn test_spacing_extern_cpp_opaque_type() {
    let hexathorpe = Token![#](Span::call_site());
    for spaced in SPACINGS {
        let base = spaced("sps::Base");
        let rs = quote! {
            pub mod base {
                autocxx::include_cpp! {
                    #hexathorpe include "input.h"
                    name!(ffi_base)
                    safety!(unsafe_ffi)
                    generate!("sps::Base")
                }
                pub use ffi_base::*;
            }
            pub mod dependent {
                autocxx::include_cpp! {
                    #hexathorpe include "input.h"
                    name!(ffi_dep)
                    safety!(unsafe_ffi)
                    generate!("sps::call_it")
                    extern_cpp_opaque_type!(#base, crate::base::sps::Base)
                }
                pub use ffi_dep::*;
            }
            fn main() {
                use autocxx::prelude::*;
                let b = crate::base::sps::Base::new().within_unique_ptr();
                assert_eq!(b.call(), 1);
                assert_eq!(crate::dependent::sps::call_it(&b), 1);
            }
        };
        do_run_test_manual("", SUBCLASS_HDR, rs, None, None)
            .expect("a spaced name names the imported type");
    }
}

const TEMPLATES_HDR: &str = indoc! {"
    #include <cstdint>
    #include <vector>
    namespace spt {
    struct Widget {
        int32_t v;
        int32_t get() const { return v; }
    };
    template <typename A, typename B> class Pair {
    public:
        uint32_t size() const { return static_cast<uint32_t>(sizeof(A) + sizeof(B)); }
    private:
        A a;
        B b;
    };
    template <typename T> class Ptr {
    public:
        explicit Ptr(T* p) : p_(p) {}
        Ptr(Ptr&& other) : p_(other.p_) { other.p_ = nullptr; }
        ~Ptr() { delete p_; }
        T* get() const { return p_; }
    private:
        T* p_;
    };
    inline Ptr<Widget> make_ptr() { return Ptr<Widget>(new Widget{8}); }
    class Bag {
    public:
        Bag() : items_{Widget{1}, Widget{2}} {}
        std::vector<Widget>::const_iterator begin() const { return items_.begin(); }
        std::vector<Widget>::const_iterator end() const { return items_.end(); }
    private:
        std::vector<Widget> items_;
    };
    }
"};

/// `instantiable!` names a `concrete!` instantiation however either is
/// spaced, and `smart_pointer!` and `iterable!` take their names however they
/// are spaced.
#[test]
fn test_spacing_template_directives() {
    for spaced in SPACINGS {
        let [pair, ptr, bag, vector] = [
            "spt::Pair<unsigned int, spt::Widget>",
            "spt::Ptr",
            "spt::Bag",
            "std::vector<spt::Widget>",
        ]
        .map(spaced);
        run_test_ex(
            "",
            TEMPLATES_HDR,
            quote! {
                let p = ffi::PairUW::new();
                assert!(!p.is_null());
                let ptr = ffi::spt::make_ptr();
                let widget = unsafe { &*ptr.get() };
                assert_eq!(widget.v, 8);
                let bag = ffi::spt::Bag::new().within_unique_ptr();
                let values: Vec<i32> = bag.iter().map(|w| w.get()).collect();
                assert_eq!(values, [1, 2]);
            },
            quote! {
                generate_pod!("spt::Widget")
                generate!("spt::make_ptr")
                generate!("spt::Bag")
                concrete!("spt::Pair<unsigned int, spt::Widget>", PairUW)
                instantiable!(#pair)
                smart_pointer!(#ptr)
                iterable!(#bag)
                iterable!(#vector)
            },
            None,
            None,
            None,
        );
    }
}

/// An `instantiable!` whose name differs from the `concrete!` it means by
/// more than spacing names nothing.
#[test]
fn test_spacing_instantiable_other_name_names_nothing() {
    run_test_expect_fail_with_error_ex(
        "",
        TEMPLATES_HDR,
        quote! {},
        quote! {
            generate_pod!("spt::Widget")
            concrete!("spt::Pair<unsigned int, spt::Widget>", PairUW)
            instantiable!("spt::Pair<unsignedint, spt::Widget>")
        },
        "The 'instantiable' directive for 'spt::Pair<unsignedint, spt::Widget>' matched nothing",
    );
}

const SIGNATURES_HDR: &str = indoc! {"
    #include <cstdint>
    #include <vector>
    namespace sps {
    template <typename F> class Sig {
    public:
        uint32_t tag() const { return 5; }
    };
    }
"};

/// A template argument list opened within parentheses closes the same
/// written `>>` or `> >`.
#[test]
fn test_spacing_closers_within_a_function_type() {
    let closed_together = "sps::Sig<void(std::vector<std::vector<int>>)>";
    let closed_apart = "sps::Sig<void(std::vector<std::vector<int> >)>";
    for (concrete, instantiable) in [
        (closed_together, closed_apart),
        (closed_apart, closed_together),
    ] {
        run_test_ex(
            "",
            SIGNATURES_HDR,
            quote! {
                let s = ffi::SigVV::new();
                assert!(!s.is_null());
                assert_eq!(s.tag(), 5);
            },
            quote! {
                concrete!(#concrete, SigVV)
                instantiable!(#instantiable)
            },
            None,
            None,
            None,
        );
    }
}

const MOVABLE_HDR: &str = indoc! {"
    #include <cstdint>
    #include <map>
    #include <memory>
    namespace spm {
    struct V {
        uint32_t v;
    };
    }
    using spm_Map = std::map<int, spm::V>;
    inline std::unique_ptr<spm_Map> spm_make() { return std::unique_ptr<spm_Map>(new spm_Map()); }
    inline uint32_t spm_value_at(const spm_Map& m, int k) {
        const auto found = m.find(k);
        return found == m.end() ? 0 : found->second.v;
    }
"};

/// `movable!` takes the class however it is spaced.
#[test]
fn test_spacing_movable() {
    for spaced in SPACINGS {
        let value = spaced("spm::V");
        run_test_ex(
            "",
            MOVABLE_HDR,
            quote! {
                let mut m = ffi::spm_make();
                assert!(m.pin_mut().try_insert(&autocxx::c_int(2), cxx::UniquePtr::new(ffi::spm::V { v: 7 })));
                assert_eq!(ffi::spm_value_at(&m, autocxx::c_int(2)), 7);
            },
            quote! {
                generate!("spm_make")
                generate!("spm_value_at")
                generate_pod!("spm::V")
                movable!(#value)
            },
            None,
            None,
            None,
        );
    }
}
