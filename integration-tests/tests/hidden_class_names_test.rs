// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Classes whose plain name a function, a variable or an enumerator of the
//! same scope hides: C++ still names them by their class-key.

use crate::code_checkers::CppMatcher;
use autocxx_integration_tests::run_test_ex;
use indoc::{formatdoc, indoc};
use proc_macro2::TokenStream;
use quote::quote;

/// What hides the two classes, declared after everything else in the header
/// so that the header's own code can name them plainly.
#[derive(Clone, Copy)]
enum Hider {
    Function,
    Variable,
    /// A `const` variable, which bindgen writes as a Rust constant.
    Constant,
    /// An enumerator of an anonymous enum.
    Enumerator,
    /// An enumerator of a named unscoped enum.
    NamedEnumerator,
}

impl Hider {
    fn declarations(self) -> &'static str {
        match self {
            Self::Function => "void hc_Base(); void hc_Pod();",
            Self::Variable => "extern uint32_t hc_Base; extern uint32_t hc_Pod;",
            Self::Constant => "const uint32_t hc_Base = 1; const uint32_t hc_Pod = 2;",
            Self::Enumerator => "enum { hc_Base, hc_Pod };",
            Self::NamedEnumerator => "enum hc_Hider { hc_Base, hc_Pod };",
        }
    }

    /// What to generate beside the classes: bindgen writes out a named enum
    /// only where it is asked for.
    const fn directive(self) -> Option<&'static str> {
        match self {
            Self::NamedEnumerator => Some("hc_Hider"),
            Self::Function | Self::Variable | Self::Constant | Self::Enumerator => None,
        }
    }

    fn definitions(self) -> &'static str {
        match self {
            Self::Function => "void hc_Base() {} void hc_Pod() {}",
            Self::Variable => "uint32_t hc_Base = 1; uint32_t hc_Pod = 2;",
            Self::Constant | Self::Enumerator | Self::NamedEnumerator => "",
        }
    }
}

/// `hc_Base` (a `class`) and `hc_Pod` (a `struct`), both hidden by `hider`,
/// in `namespace` or at global scope where it is empty: each is a parameter,
/// a return type, a receiver, a template argument, a field type, and
/// `hc_Base` the base of a subclass.
fn run_hidden_classes(
    namespace: &str,
    hider: Hider,
    checks: &'static [&'static str],
    plain: &'static [&'static str],
) {
    let (open, close, prefix) = if namespace.is_empty() {
        (String::new(), "", String::new())
    } else {
        (
            format!("namespace {namespace} {{"),
            "}",
            format!("{namespace}::"),
        )
    };
    let hdr = formatdoc! {"
        #include <cstdint>
        #include <memory>
        #include <vector>
        {open}
        class hc_Base {{
        public:
            explicit hc_Base(uint32_t v) : v_(v) {{}}
            virtual ~hc_Base() {{}}
            virtual uint32_t value() const {{ return v_; }}
            uint32_t plain() const {{ return v_ + 100; }}
        private:
            uint32_t v_;
        }};
        struct hc_Pod {{ uint32_t x; }};
        struct hc_Holder {{ hc_Pod pod; uint32_t w; }};
        inline uint32_t hc_ask(const hc_Base& b) {{ return b.value(); }}
        inline hc_Base hc_make(uint32_t v) {{ return hc_Base(v); }}
        inline std::unique_ptr<hc_Base> hc_make_unique(uint32_t v) {{
            return std::unique_ptr<hc_Base>(new hc_Base(v));
        }}
        inline hc_Pod hc_pod(uint32_t x) {{ hc_Pod p; p.x = x; return p; }}
        inline uint32_t hc_read(hc_Pod p) {{ return p.x; }}
        inline uint32_t hc_sum(const std::vector<hc_Pod>& pods) {{
            uint32_t total = 0;
            for (const hc_Pod& p : pods) {{ total += p.x; }}
            return total;
        }}
        inline std::unique_ptr<std::vector<hc_Pod>> hc_pods() {{
            std::unique_ptr<std::vector<hc_Pod>> pods(new std::vector<hc_Pod>());
            pods->push_back(hc_pod(3));
            pods->push_back(hc_pod(4));
            return pods;
        }}
        {hiders}
        {close}
    ", hiders = hider.declarations()};
    let cxx = if namespace.is_empty() {
        hider.definitions().to_string()
    } else {
        format!("namespace {namespace} {{ {} }}", hider.definitions())
    };
    let ffi: TokenStream = if namespace.is_empty() {
        quote! { ffi }
    } else {
        let ns = proc_macro2::Ident::new(namespace, proc_macro2::Span::call_site());
        quote! { ffi::#ns }
    };
    let rs = quote! {
        let b = #ffi::hc_make(5).within_unique_ptr();
        assert_eq!(#ffi::hc_ask(&b), 5);
        assert_eq!(b.plain(), 105);
        let u = #ffi::hc_make_unique(6);
        assert_eq!(u.value(), 6);
        assert_eq!(#ffi::hc_read(#ffi::hc_pod(3)), 3);
        let h = #ffi::hc_Holder { pod: #ffi::hc_Pod { x: 4 }, w: 9 };
        assert_eq!(h.pod.x + h.w, 13);
        assert_eq!(#ffi::hc_sum(&#ffi::hc_pods()), 7);
        let sub = MySub::new_rust_owned(MySub { cpp_peer: Default::default() });
        assert_eq!(#ffi::hc_ask(sub.borrow().as_ref()), 20);
        assert_eq!(sub.borrow().peer().value_super(), 7);
        assert_eq!(sub.borrow().as_ref().plain(), 107);
    };
    let name = |item: &str| format!("{prefix}{item}");
    let (ask, make, make_unique, pod, read, sum, pods) = (
        name("hc_ask"),
        name("hc_make"),
        name("hc_make_unique"),
        name("hc_pod"),
        name("hc_read"),
        name("hc_sum"),
        name("hc_pods"),
    );
    let (base, pod_type, holder) = (name("hc_Base"), name("hc_Pod"), name("hc_Holder"));
    let hider_directive = hider.directive().map(|enumeration| {
        let enumeration = name(enumeration);
        quote! { generate!(#enumeration) }
    });
    let directives = quote! {
        #hider_directive
        generate!(#ask)
        generate!(#make)
        generate!(#make_unique)
        generate!(#pod)
        generate!(#read)
        generate!(#sum)
        generate!(#pods)
        generate!(#base)
        generate_pod!(#pod_type)
        generate_pod!(#holder)
        subclass!(#base, MySub)
    };
    let methods: TokenStream = quote! { #ffi::hc_Base_methods };
    run_test_ex(
        &cxx,
        &hdr,
        rs,
        directives,
        None,
        Some(Box::new(CppMatcher::new(checks, plain))),
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            pub struct MySub;
            impl #methods for MySub {
                fn value(&self) -> u32 {
                    20
                }
            }
            impl CppPeerConstructor<ffi::MySubCpp> for MySub {
                fn make_peer(
                    &mut self,
                    peer_holder: CppSubclassRustPeerHolder<Self>,
                ) -> cxx::UniquePtr<ffi::MySubCpp> {
                    ffi::MySubCpp::new(peer_holder, 7)
                }
            }
        }),
    );
}

/// Where C++ takes a type, the class-key: a parameter and receiver, a return
/// constructed in place, template arguments. Where it takes a class name,
/// the typedef: the subclass's base-specifier and mem-initializer, and
/// `offsetof`.
const GLOBAL: &[&str] = &[
    "const class ::hc_Base& autocxx_gen_this",
    "::new (static_cast<void*>(arg1)) class ::hc_Base(::hc_make(arg0))",
    "::std::unique_ptr<class ::hc_Base>",
    "::autocxx_new_appropriately<struct ::hc_Pod>()",
    "offsetof(::hc_Pod_autocxx_unshadowed, x)",
    "class MySubCpp : public ::hc_Base_autocxx_unshadowed",
    ": ::hc_Base_autocxx_unshadowed(arg1), obs(",
];

/// The classes' plain names, which name the hiding declarations.
const GLOBAL_PLAIN: &[&str] = &["<::hc_Base>", "const ::hc_Base&", "(::hc_Pod)"];

const NAMESPACED: &[&str] = &[
    "const class ::hc_ns::hc_Base& autocxx_gen_this",
    "::new (static_cast<void*>(arg1)) class ::hc_ns::hc_Base(::hc_ns::hc_make(arg0))",
    "::std::unique_ptr<class ::hc_ns::hc_Base>",
    "::autocxx_new_appropriately<struct ::hc_ns::hc_Pod>()",
    "offsetof(::hc_ns::hc_Pod_autocxx_unshadowed, x)",
    "class MySubCpp : public ::hc_ns::hc_Base_autocxx_unshadowed",
    ": ::hc_ns::hc_Base_autocxx_unshadowed(arg1), obs(",
];

const NAMESPACED_PLAIN: &[&str] = &[
    "<::hc_ns::hc_Base>",
    "const ::hc_ns::hc_Base&",
    "(::hc_ns::hc_Pod)",
];

#[test]
fn test_global_classes_hidden_by_functions() {
    run_hidden_classes("", Hider::Function, GLOBAL, GLOBAL_PLAIN);
}

#[test]
fn test_global_classes_hidden_by_variables() {
    run_hidden_classes("", Hider::Variable, GLOBAL, GLOBAL_PLAIN);
}

#[test]
fn test_global_classes_hidden_by_enumerators() {
    run_hidden_classes("", Hider::Enumerator, GLOBAL, GLOBAL_PLAIN);
}

#[test]
fn test_namespaced_classes_hidden_by_functions() {
    run_hidden_classes("hc_ns", Hider::Function, NAMESPACED, NAMESPACED_PLAIN);
}

#[test]
fn test_namespaced_classes_hidden_by_variables() {
    run_hidden_classes("hc_ns", Hider::Variable, NAMESPACED, NAMESPACED_PLAIN);
}

#[test]
fn test_namespaced_classes_hidden_by_enumerators() {
    run_hidden_classes("hc_ns", Hider::Enumerator, NAMESPACED, NAMESPACED_PLAIN);
}

#[test]
fn test_global_classes_hidden_by_constants() {
    run_hidden_classes("", Hider::Constant, GLOBAL, GLOBAL_PLAIN);
}

#[test]
fn test_namespaced_classes_hidden_by_constants() {
    run_hidden_classes("hc_ns", Hider::Constant, NAMESPACED, NAMESPACED_PLAIN);
}

#[test]
fn test_global_classes_hidden_by_enumerators_of_a_named_enum() {
    run_hidden_classes("", Hider::NamedEnumerator, GLOBAL, GLOBAL_PLAIN);
}

#[test]
fn test_namespaced_classes_hidden_by_enumerators_of_a_named_enum() {
    run_hidden_classes(
        "hc_ns",
        Hider::NamedEnumerator,
        NAMESPACED,
        NAMESPACED_PLAIN,
    );
}

/// A scoped enum's enumerators are its own members and hide nothing, so the
/// class keeps its plain name and gets no typedef.
#[test]
fn test_class_beside_a_scoped_enumerator_of_its_name_is_not_hidden() {
    let hdr = indoc! {"
        #include <cstdint>
        struct hc_Plain { uint32_t x; };
        enum class hc_Kind { hc_Plain };
        inline uint32_t hc_read_plain(hc_Plain p) { return p.x; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::hc_read_plain(ffi::hc_Plain { x: 5 }), 5);
        },
        quote! {
            generate!("hc_read_plain")
            generate!("hc_Kind")
            generate_pod!("hc_Plain")
        },
        None,
        Some(Box::new(CppMatcher::new(
            &["::rust::IsRelocatable<::hc_Plain>"],
            &["_autocxx_unshadowed", "struct ::hc_Plain"],
        ))),
        None,
    );
}

/// The typedef naming a hidden class is C++ alone: it takes no Rust name from
/// a type which a using-directive brings into the class's namespace.
#[test]
fn test_alias_of_a_hidden_class_leaves_a_rust_name_of_its_spelling() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace ar_Source {
            struct ar_A_autocxx_unshadowed { uint32_t value; };
        }
        using namespace ar_Source;
        struct ar_A { uint32_t a; };
        extern int ar_A;
        inline uint32_t ar_read(const ar_A_autocxx_unshadowed& s) { return s.value; }
    "};
    run_test_ex(
        "int ar_A = 0;",
        hdr,
        quote! {
            let held: Option<cxx::UniquePtr<ffi::ar_A_autocxx_unshadowed>> = None;
            assert!(held.is_none());
        },
        quote! {
            generate!("ar_A")
            generate!("ar_A_autocxx_unshadowed")
            generate!("ar_read")
        },
        None,
        None,
        None,
    );
}
