// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! What a class-scope `using Base::x;` brings in other than member
//! functions, data members and constructors.

use crate::code_checkers::{
    make_checks, make_string_absence_finder, make_string_finder, CppMatcher,
};
use autocxx_integration_tests::{directives_from_lists, run_test_ex};
use indoc::indoc;
use quote::quote;

/// Each kind of member type is re-exported on the importer, which alone is
/// requested: the base's member types stay generated through it.
#[test]
fn test_using_declared_member_types_are_reexported_on_the_importer() {
    let hdr = indoc! {"
        #include <cstdint>
        struct mt_Base {
            typedef uint32_t value_type;
            using alias_type = int32_t;
            struct Nested {
                uint32_t n = 4;
                uint32_t get() const { return n + 10; }
            };
            enum Plain { P1, P2 };
            enum class Scoped : uint32_t { S1, S2 };
        };
        struct mt_D : public mt_Base {
            using mt_Base::value_type;
            using mt_Base::alias_type;
            using mt_Base::Nested;
            using mt_Base::Plain;
            using mt_Base::Scoped;
            uint32_t twice(uint32_t v) const { return v * 2; }
            int32_t negate(int32_t v) const { return -v; }
            uint32_t nested(const Nested& n) const { return n.get(); }
            Plain plain() const { return P2; }
            Scoped scoped() const { return Scoped::S2; }
        };
        struct mt_Q_value_type { uint32_t q; };
        struct mt_Q : public mt_Base {
            using mt_Base::value_type;
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let d = ffi::mt_D::new().within_unique_ptr();
            let v: ffi::mt_D_value_type = 21u32;
            assert_eq!(d.twice(v), 42);
            let a: ffi::mt_D_alias_type = 5i32;
            assert_eq!(d.negate(a), -5);
            let n = ffi::mt_D_Nested::new().within_unique_ptr();
            assert_eq!(n.get(), 14);
            assert_eq!(d.nested(&n), 14);
            assert!(d.plain() == ffi::mt_D_Plain::P2);
            assert!(d.scoped() == ffi::mt_D_Scoped::S2);
            let q: ffi::mt_Q_value_type1 = 3u32;
            assert_eq!(q, 3);
        },
        directives_from_lists(&["mt_D", "mt_Q", "mt_Q_value_type"], &[], None),
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "which a `using` brings in as `mt_D::value_type`".to_string(),
                "which a `using` brings in as `mt_D::Nested`".to_string(),
                "which a `using` brings in as `mt_Q::value_type`".to_string(),
            ]),
            make_string_absence_finder(vec![
                "fn value_type (_uhoh".to_string(),
                "fn Nested (_uhoh".to_string(),
                "fn Plain (_uhoh".to_string(),
            ]),
        ])),
        None,
    );
}

/// Classes in namespaces, a nested importer and a chain of using-declarations
/// through a class between.
#[test]
fn test_using_declared_member_types_in_namespaces_nested_classes_and_chains() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace mt_a {
            struct Base {
                typedef uint32_t value_type;
                struct Nested { uint32_t get() const { return 7; } };
            };
        }
        namespace mt_b {
            struct Outer {
                struct In : public mt_a::Base {
                    using mt_a::Base::value_type;
                    using mt_a::Base::Nested;
                    uint32_t three() const { return 3; }
                };
            };
            struct Mid : public mt_a::Base {
                using mt_a::Base::value_type;
            };
            struct Last : public Mid {
                using Mid::value_type;
                uint32_t four() const { return 4; }
            };
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let i = ffi::mt_b::Outer_In::new().within_unique_ptr();
            let v: ffi::mt_b::Outer_In_value_type = i.three();
            assert_eq!(v, 3);
            let n = ffi::mt_b::Outer_In_Nested::new().within_unique_ptr();
            assert_eq!(n.get(), 7);
            let l = ffi::mt_b::Last::new().within_unique_ptr();
            let w: ffi::mt_b::Last_value_type = l.four();
            let x: ffi::mt_a::Base_value_type = w;
            assert_eq!(x, 4);
        },
        directives_from_lists(&["mt_b::Outer::In", "mt_b::Last"], &[], None),
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "which a `using` brings in as `mt_b::Outer::In::value_type`".to_string(),
            "which a `using` brings in as `mt_b::Last::value_type`".to_string(),
        ])])),
        None,
    );
}

/// A class in a namespace named after a Rust keyword, an importer generated
/// only because a namespace-scope `using` makes it visible and one generated
/// only because another class re-exports it as a member type.
#[test]
fn test_using_declared_member_types_in_keyword_namespaces_and_reached_importers() {
    let hdr = indoc! {"
        #include <cstdint>
        struct mt_A { typedef uint32_t value_type; };
        struct mt_Holder {
            struct Nested : public mt_A {
                using mt_A::value_type;
                uint32_t five() const { return 5; }
            };
        };
        struct mt_C : public mt_Holder {
            using mt_Holder::Nested;
        };
        namespace type {
            struct Base { typedef int32_t value_type; };
            struct D : public Base {
                using Base::value_type;
                int32_t six() const { return 6; }
            };
        }
        namespace mt_inner {
            struct E : public mt_A {
                using mt_A::value_type;
                uint32_t seven() const { return 7; }
            };
        }
        namespace mt_outer { using mt_inner::E; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let n = ffi::mt_C_Nested::new().within_unique_ptr();
            let v: ffi::mt_Holder_Nested_value_type = n.five();
            let w: ffi::mt_A_value_type = v;
            assert_eq!(w, 5);
            let d = ffi::type_::D::new().within_unique_ptr();
            let x: ffi::type_::D_value_type = d.six();
            assert_eq!(x, 6);
            let e = ffi::mt_outer::E::new().within_unique_ptr();
            let y: ffi::mt_inner::E_value_type = e.seven();
            assert_eq!(y, 7);
        },
        directives_from_lists(&["mt_C", "type_::D", "mt_outer::E"], &[], None),
        None,
        None,
        None,
    );
}

/// A public using-declaration of a member type the base keeps protected, or
/// one declared in a protected class, makes it the importer's own. One the
/// named base only inherits is noted: autocxx does not repeat C++'s lookup
/// through bases. One written in a protected section re-exports nothing, as
/// the class's own protected member types are not generated.
#[test]
fn test_using_declared_member_types_left_out_say_why() {
    let hdr = indoc! {"
        #include <cstdint>
        class mt_PBase {
        protected:
            typedef uint32_t hidden_type;
        public:
            typedef uint32_t open_type;
        };
        class mt_Host {
        protected:
            struct Inner { typedef uint32_t inner_type; };
        public:
            struct Out : public Inner {
                using Inner::inner_type;
            };
        };
        struct mt_IBase { typedef uint32_t value_type; };
        struct mt_IMid : public mt_IBase {};
        struct mt_I : public mt_IMid {
            using mt_IMid::value_type;
        };
        class mt_P : public mt_PBase {
        public:
            using mt_PBase::hidden_type;
            uint32_t one() const { return 1; }
        protected:
            using mt_PBase::open_type;
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::mt_P::new().within_unique_ptr().one(), 1);
            let hidden: ffi::mt_P_hidden_type = 2u32;
            let inner: ffi::mt_Host_Out_inner_type = hidden;
            assert_eq!(inner, 2);
        },
        directives_from_lists(&["mt_P", "mt_Host::Out", "mt_I"], &[], None),
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "fn value_type (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
                "names a member of mt_IMid which is no member function autocxx binds".to_string(),
            ]),
            make_string_absence_finder(vec![
                "fn hidden_type (_uhoh".to_string(),
                "fn inner_type (_uhoh".to_string(),
                "mt_PBase_hidden_type".to_string(),
                "mt_Host_Inner_inner_type".to_string(),
                "mt_P_open_type".to_string(),
                "mt_I_value_type".to_string(),
                "fn open_type (_uhoh".to_string(),
            ]),
        ])),
        None,
    );
}

/// A public using-declaration makes a member type the base keeps protected
/// public in the importer, which C++ code names `np_D::Nested`. Each kind of
/// member type is generated as the importer's own, with what is declared in
/// it, and the importer's methods take and return it. A protected class an
/// exposed alias names beside it is generated under the alias's name.
#[test]
fn test_using_declared_non_public_member_types_bind_on_the_importer() {
    let hdr = indoc! {"
        #include <cstdint>
        class np_Base {
        protected:
            typedef uint32_t value_type;
            using alias_type = int32_t;
            struct Nested {
                uint32_t n;
                uint32_t get() const { return n + 10; }
                struct Deep { uint32_t d; };
            };
            enum Plain { P1, P2 };
            enum class Scoped : uint32_t { S1, S2 };
            struct Impl {
                uint32_t get() const { return 7; }
            };
            using Handle = Impl;
        };
        class np_D : public np_Base {
        public:
            using np_Base::Handle;
            using np_Base::value_type;
            using np_Base::alias_type;
            using np_Base::Nested;
            using np_Base::Plain;
            using np_Base::Scoped;
            value_type twice(value_type v) const { return v * 2; }
            alias_type negate(alias_type v) const { return -v; }
            Nested make(uint32_t n) const {
                Nested made;
                made.n = n;
                return made;
            }
            uint32_t read(const Nested& nested) const { return nested.get(); }
            Nested::Deep deep() const {
                Nested::Deep made;
                made.d = 7;
                return made;
            }
            uint32_t read_deep(const Nested::Deep& deep) const { return deep.d; }
            Plain plain() const { return P2; }
            Scoped scoped() const { return Scoped::S2; }
            bool is_s2(Scoped s) const { return s == Scoped::S2; }
            Handle handle() const { return Handle(); }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let d = ffi::np_D::new().within_unique_ptr();
            let v: ffi::np_D_value_type = 21u32;
            assert_eq!(d.twice(autocxx::c_uint(v)), autocxx::c_uint(42));
            let a: ffi::np_D_alias_type = 5i32;
            assert_eq!(d.negate(autocxx::c_int(a)), autocxx::c_int(-5));
            let n = d.make(4).within_unique_ptr();
            assert_eq!(n.get(), 14);
            assert_eq!(d.read(&n), 14);
            let deep: cxx::UniquePtr<ffi::np_D_Nested_Deep> = d.deep().within_unique_ptr();
            assert_eq!(d.read_deep(&deep), 7);
            assert!(d.plain() == ffi::np_D_Plain::P2);
            assert!(d.scoped() == ffi::np_D_Scoped::S2);
            assert!(d.is_s2(ffi::np_D_Scoped::S2));
            let handle: cxx::UniquePtr<ffi::np_D_Handle> = d.handle().within_unique_ptr();
            assert_eq!(handle.get(), 7);
        },
        directives_from_lists(&["np_D"], &[], None),
        None,
        Some(make_checks(vec![make_string_absence_finder(vec![
            "np_Base_".to_string(),
            "Re-exports".to_string(),
            "BindingGenerationFailure".to_string(),
        ])])),
        None,
    );
}

/// The importer may be in another namespace than the base, one named after a
/// Rust keyword included, nested in a class or derived privately. A chain
/// reaches the type through a protected using-declaration and a public one.
/// A second class exposing a type the first took re-exports the first's.
#[test]
fn test_using_declared_non_public_member_types_in_namespaces_chains_and_nested_importers() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace np_a {
            class Base {
            protected:
                struct Inner {
                    uint32_t v;
                    uint32_t get() const { return v + 1; }
                };
                typedef uint32_t count_type;
                enum class Mode : uint8_t { Off, On };
            };
        }
        namespace np_b {
            class D : private np_a::Base {
            public:
                D() {}
                using np_a::Base::Inner;
                Inner make() const {
                    Inner made;
                    made.v = 5;
                    return made;
                }
            };
            struct Outer {
                class In : public np_a::Base {
                public:
                    using np_a::Base::Mode;
                    Mode on() const { return Mode::On; }
                };
            };
            class Mid : public np_a::Base {
            protected:
                using np_a::Base::count_type;
            };
            class Last : public Mid {
            public:
                using Mid::count_type;
                uint32_t twice(uint32_t v) const { return v * 2; }
            };
            class Second : public np_a::Base {
            public:
                using np_a::Base::Inner;
                uint32_t read(const Inner& inner) const { return inner.get(); }
            };
        }
        namespace type {
            class KBase {
            protected:
                struct Pair { int32_t a; int32_t b; };
            };
            class K : public KBase {
            public:
                using KBase::Pair;
                int32_t sum(const Pair& p) const { return p.a + p.b; }
                Pair make() const {
                    Pair made;
                    made.a = 2;
                    made.b = 3;
                    return made;
                }
            };
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let d = ffi::np_b::D::new().within_unique_ptr();
            let inner: cxx::UniquePtr<ffi::np_b::D_Inner> = d.make().within_unique_ptr();
            assert_eq!(inner.get(), 6);
            let second = ffi::np_b::Second::new().within_unique_ptr();
            let same: &ffi::np_b::Second_Inner = &inner;
            assert_eq!(second.read(same), 6);
            let i = ffi::np_b::Outer_In::new().within_unique_ptr();
            assert!(i.on() == ffi::np_b::Outer_In_Mode::On);
            let last = ffi::np_b::Last::new().within_unique_ptr();
            let c: ffi::np_b::Last_count_type = 4u32;
            assert_eq!(last.twice(c), 8);
            let k = ffi::type_::K::new().within_unique_ptr();
            let pair: cxx::UniquePtr<ffi::type_::K_Pair> = k.make().within_unique_ptr();
            assert_eq!(k.sum(&pair), 5);
        },
        directives_from_lists(
            &[
                "np_b::D",
                "np_b::Outer::In",
                "np_b::Last",
                "np_b::Second",
                "type_::K",
            ],
            &[],
            None,
        ),
        None,
        Some(make_checks(vec![make_string_absence_finder(vec![
            "Base_".to_string(),
            "Mid_count_type".to_string(),
            "BindingGenerationFailure".to_string(),
        ])])),
        None,
    );
}

/// A type the first class exposing it owns is generated for a second one
/// requested alone. A class inside a moved type keeps finding what its own
/// using-declarations name, which clang spells through the base.
#[test]
fn test_using_declared_non_public_member_types_reach_unrequested_owners_and_inner_usings() {
    let hdr = indoc! {"
        #include <cstdint>
        class np_OBase {
        protected:
            struct T {
                uint32_t x;
                uint32_t get() const { return x + 2; }
            };
            struct Inner {
                struct A { typedef uint32_t value_type; };
                struct D : A {
                    using A::value_type;
                    uint32_t nine() const { return 9; }
                };
            };
        };
        class np_First : public np_OBase {
        public:
            using np_OBase::T;
        };
        class np_Second : public np_OBase {
        public:
            using np_OBase::T;
            T make() const {
                T made;
                made.x = 1;
                return made;
            }
        };
        class np_Derived : public np_OBase {
        public:
            using np_OBase::Inner;
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let second = ffi::np_Second::new().within_unique_ptr();
            let t: cxx::UniquePtr<ffi::np_Second_T> = second.make().within_unique_ptr();
            assert_eq!(t.get(), 3);
            let d = ffi::np_Derived_Inner_D::new().within_unique_ptr();
            let v: ffi::np_Derived_Inner_D_value_type = d.nine();
            assert_eq!(v, 9);
        },
        directives_from_lists(&["np_Second", "np_Derived::Inner::D"], &[], None),
        None,
        Some(make_checks(vec![make_string_absence_finder(vec![
            "np_OBase_".to_string(),
            "BindingGenerationFailure".to_string(),
        ])])),
        None,
    );
}

/// A class re-exports a type another class it does not request owns, though
/// none of its methods names the type.
#[test]
fn test_using_declared_non_public_member_type_reached_through_a_class_alone() {
    let hdr = indoc! {"
        #include <cstdint>
        class np_RBase {
        protected:
            struct T { uint32_t x; };
        };
        class np_ROwner : public np_RBase {
        public:
            using np_RBase::T;
        };
        class np_RAlone : public np_RBase {
        public:
            using np_RBase::T;
            uint32_t one() const { return 1; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let t = ffi::np_RAlone_T::new().within_unique_ptr();
            let owned: Option<&ffi::np_ROwner_T> = t.as_ref();
            assert!(owned.is_some());
            assert_eq!(ffi::np_RAlone::new().within_unique_ptr().one(), 1);
        },
        directives_from_lists(&["np_RAlone"], &[], None),
        None,
        Some(make_checks(vec![make_string_absence_finder(vec![
            "np_RBase_".to_string(),
            "BindingGenerationFailure".to_string(),
        ])])),
        None,
    );
}

/// A member type written with a protected class code outside cannot name
/// through it, as a `const` alias of one or an alias of a class nested in a
/// protected one, is left out with a note.
#[test]
fn test_using_declared_non_public_member_types_left_out_where_no_outside_name_reaches_them() {
    let hdr = indoc! {"
        #include <cstdint>
        class nq_Base {
        protected:
            struct Impl {
                uint32_t value = 0;
                void bump() { ++value; }
            };
            using Handle = const Impl;
            using Volatile = volatile Impl;
            struct In { struct X { uint32_t x; }; };
            using Pick = In::X;
            using Pointer = Impl*;
        };
        class nq_D : public nq_Base {
        public:
            using nq_Base::Handle;
            using nq_Base::Volatile;
            using nq_Base::Pick;
            using nq_Base::Pointer;
            uint32_t one() const { return 1; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::nq_D::new().within_unique_ptr().one(), 1);
        },
        directives_from_lists(&["nq_D"], &[], None),
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "fn Handle (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
                "fn Volatile (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
                "fn Pick (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
                "fn Pointer (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
                "names a member type of nq_Base which is protected or private there".to_string(),
            ]),
            make_string_absence_finder(vec![
                "nq_D_Handle".to_string(),
                "nq_D_Volatile".to_string(),
                "nq_D_Pick".to_string(),
                "nq_D_Pointer".to_string(),
            ]),
        ])),
        None,
    );
}

/// A using-declaration inside a type moved out of an anonymous namespace
/// still finds the type it names. A class in a header deriving from a class
/// in an anonymous namespace is what GCC's `-Wsubobject-linkage` is about, so
/// it is off for that class.
#[test]
fn test_using_declared_non_public_member_types_moved_out_of_an_anonymous_namespace() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace nq_n {
        namespace {
        class Base {
        protected:
            struct Inner {
                struct A { typedef uint32_t value_type; };
                struct D : A {
                    using A::value_type;
                    uint32_t nine() const { return 9; }
                };
            };
        };
        }
        }
        #if defined(__GNUC__) && !defined(__clang__)
        #pragma GCC diagnostic push
        #pragma GCC diagnostic ignored \"-Wsubobject-linkage\"
        #endif
        class nq_Exposed : public nq_n::Base {
        public:
            using Base::Inner;
        };
        #if defined(__GNUC__) && !defined(__clang__)
        #pragma GCC diagnostic pop
        #endif
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let d = ffi::nq_Exposed_Inner_D::new().within_unique_ptr();
            let v: ffi::nq_Exposed_Inner_D_value_type = d.nine();
            assert_eq!(v, 9);
        },
        directives_from_lists(&["nq_Exposed::Inner::D"], &[], None),
        None,
        Some(make_checks(vec![make_string_absence_finder(vec![
            "BindingGenerationFailure".to_string(),
        ])])),
        None,
    );
}

/// A class a using-declaration exposes, and a base's overload set a
/// using-declaration inside it brings in.
const EXPOSED_OWNER_HEADER: &str = indoc! {"
    #include <cstdint>
    class nx_Pub {
    public:
        uint32_t f(uint32_t a) const { return a + 1; }
        uint32_t f(uint32_t a, uint32_t b) const { return a + b; }
    };
    class nx_Base {
    protected:
        struct T : nx_Pub {
            using nx_Pub::f;
            struct Inner { uint32_t seven() const { return 7; } };
        };
    };
    class nx_D : public nx_Base {
    public:
        using nx_Base::T;
    };
"};

/// A type inside an exposed class requested alone, which leaves that class
/// without a binding or an alias, is named through a scope which does not
/// pass along the class's exposed name.
#[test]
fn test_using_declared_non_public_member_types_inside_an_unbound_exposed_class() {
    run_test_ex(
        "",
        EXPOSED_OWNER_HEADER,
        quote! {
            let inner = ffi::nx_D_T_Inner::new().within_unique_ptr();
            assert_eq!(inner.seven(), 7);
        },
        directives_from_lists(&["nx_D::T::Inner"], &[], None),
        None,
        Some(make_checks(vec![
            make_string_absence_finder(vec!["BindingGenerationFailure".to_string()]),
            Box::new(CppMatcher::new(
                &["::autocxx_scope<::nx_D::T>::type::Inner"],
                &["::nx_D::T::Inner"],
            )),
        ])),
        None,
    );
}

/// An overload set a using-declaration brings into an exposed class is
/// selected through the class's alias rather than along its exposed name.
#[test]
fn test_using_declared_non_public_member_types_call_an_overload_set_inside() {
    run_test_ex(
        "",
        EXPOSED_OWNER_HEADER,
        quote! {
            let t = ffi::nx_D_T::new().within_unique_ptr();
            assert_eq!(t.f(1), 2);
            assert_eq!(t.f1(1, 2), 3);
        },
        directives_from_lists(&["nx_D"], &[], None),
        None,
        Some(make_checks(vec![
            make_string_absence_finder(vec!["BindingGenerationFailure".to_string()]),
            Box::new(CppMatcher::new(
                &["::autocxx_exact_member<::uint32_t (::nx_Pub::*const )(::uint32_t) const, ::nx_D_T_autocxx_exposed>::of(&::nx_D_T_autocxx_exposed::f);"],
                &["::nx_D::T::f"],
            )),
        ])),
        None,
    );
}

/// A typedef inside an exposed class is named through an alias, so the
/// bridge and the bindings give it one identity.
#[test]
fn test_using_declared_non_public_member_types_with_an_opaque_typedef_inside() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <string>
        class nt_Base {
        protected:
            struct T {
                using Name = std::string;
                Name name() const { return \"nt\"; }
                uint32_t size(const Name& name) const { return static_cast<uint32_t>(name.size()); }
            };
        };
        class nt_D : public nt_Base {
        public:
            using nt_Base::T;
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let t = ffi::nt_D_T::new().within_unique_ptr();
            let name = t.name();
            assert_eq!(t.size(&name), 2);
        },
        directives_from_lists(&["nt_D"], &[], None),
        None,
        Some(make_checks(vec![
            make_string_absence_finder(vec!["BindingGenerationFailure".to_string()]),
            Box::new(CppMatcher::new(
                &["typedef ::nt_D_T_autocxx_exposed::Name nt_D_T_Name_autocxx_exposed;"],
                &["::nt_D::T::Name"],
            )),
        ])),
        None,
    );
}
