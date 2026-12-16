// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Instantiations of class templates: their names and their members.

use crate::code_checkers::{make_checks, make_rust_code_finder, make_string_finder};
use autocxx_integration_tests::{run_test, run_test_ex, run_test_expect_fail_with_errors_ex};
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

/// Members of a class template which take or return the class itself, by its
/// injected class name or as the template over its own parameters, are bound
/// on the instantiation, the class standing for the instantiation. So are the
/// static ones, and a class deriving from the instantiation gets all of them,
/// statics included.
#[test]
fn test_members_naming_the_class_template_itself() {
    let hdr = indoc! {"
        #include <cstdint>
        template <typename T> struct SelfT {
            T v{};
            bool same(const SelfT& o) const { return v == o.v; }
            bool same_ptr(const SelfT* o) const { return v == o->v; }
            SelfT twice() const { SelfT r; r.v = v + v; return r; }
            SelfT& bump() { v = v + 1; return *this; }
            static SelfT made() { SelfT r; r.v = 7; return r; }
            static bool eq(const SelfT<T>& a, const SelfT<T>& b) { return a.v == b.v; }
            static int32_t count() { return 5; }
        };
        template <int N> struct SelfN {
            int32_t v[N] = {0};
            bool same(const SelfN& o) const { return v[0] == o.v[0]; }
            SelfN twice() const { SelfN r; r.v[0] = v[0] + v[0]; return r; }
            SelfN& bump() { v[0] = v[0] + 1; return *this; }
            static SelfN made() { SelfN r; r.v[0] = N; return r; }
            static bool eq(const SelfN& a, const SelfN& b) { return a.v[0] == b.v[0]; }
            int32_t first() const { return v[0]; }
        };
        struct DerivedT : SelfT<int32_t> {};
        struct DerivedN : SelfN<2> {};
    "};
    let rs = quote! {
        let mut a = ffi::SelfTInt::made();
        let b = ffi::SelfTInt::made();
        assert!(a.same(&b));
        assert!(unsafe { a.same_ptr(&*b) });
        assert!(ffi::SelfTInt::eq(&a, &b));
        let t = a.twice();
        assert!(!t.same(&a));
        a.pin_mut().bump();
        assert!(!a.same(&b));
        assert_eq!(ffi::SelfTInt::count(), 5);

        let mut n = ffi::SelfN2::made();
        assert_eq!(n.first(), 2);
        assert!(n.same(&ffi::SelfN2::made()));
        assert_eq!(n.twice().first(), 4);
        n.pin_mut().bump();
        assert_eq!(n.first(), 3);
        assert!(!ffi::SelfN2::eq(&n, &ffi::SelfN2::made()));

        let mut d = ffi::DerivedT::new().within_unique_ptr();
        assert!(d.same(&ffi::SelfTInt::made()) == false);
        let twice: cxx::UniquePtr<ffi::SelfTInt> = d.twice();
        assert!(twice.same(&ffi::SelfTInt::made()) == false);
        let bumped: std::pin::Pin<&mut ffi::SelfTInt> = d.pin_mut().bump();
        assert!(!bumped.same(&ffi::SelfTInt::made()));
        assert!(ffi::DerivedT::eq(&ffi::SelfTInt::made(), &ffi::SelfTInt::made()));
        assert!(ffi::DerivedT::made().same(&ffi::SelfTInt::made()));
        assert_eq!(ffi::DerivedT::count(), 5);

        let mut e = ffi::DerivedN::new().within_unique_ptr();
        assert_eq!(e.pin_mut().bump().first(), 1);
        assert_eq!(e.twice().first(), 2);
        assert!(e.same(&ffi::DerivedN::made()) == false);
        assert_eq!(ffi::DerivedN::made().first(), 2);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            concrete!("SelfT<int32_t>", SelfTInt)
            instantiable!("SelfTInt")
            concrete!("SelfN<2>", SelfN2)
            instantiable!("SelfN2")
            generate!("DerivedT")
            generate!("DerivedN")
        },
        None,
        None,
        None,
    );
}

/// A member naming an instantiation of the class template other than the one
/// it is called on is still documented in place of a binding: over another
/// argument, through a typedef or an alias template, among another template's
/// arguments or in a function pointer's parameters, with its parameters in
/// another order, over a non-type expression, or spelled out under a non-type
/// parameter, which bindgen cannot tell from another instantiation.
#[test]
fn test_members_naming_other_instantiations_are_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        template <int N> struct RefN {
            int32_t v[N] = {0};
            bool next_of(const RefN<N + 1>&) const { return true; }
            bool spelled(const RefN<N>&) const { return true; }
            bool mixed(const RefN&, const RefN<N + 1>&) const { return true; }
            int32_t first() const { return v[0]; }
        };
        template <typename T> struct RefT;
        template <typename T> using PtrOf = RefT<T*>;
        template <typename U> struct Wrap { U* u = nullptr; };
        template <typename T> struct RefT {
            typedef RefT<T*> Other;
            T v{};
            bool of_pointer(const RefT<T*>&) const { return true; }
            bool via_alias(const PtrOf<T>*) const { return true; }
            bool via_typedef(const Other&) const { return true; }
            T value_of(const RefT&) const { return v; }
            bool nested(const Wrap<RefT<T*>>&) const { return true; }
            bool through_callback(bool (*)(const RefT<T*>*)) const { return true; }
            int32_t count() const { return 1; }
        };
        template <typename T, typename U> struct Two {
            T t{};
            U u{};
            bool swapped(const Two<U, T>&) const { return true; }
            bool own(const Two<T, U>&) const { return true; }
        };
        struct DerivedRefN : RefN<2> {};
    "};
    let rs = quote! {
        assert_eq!(ffi::RefN2::new().first(), 0);
        assert_eq!(ffi::RefTInt::new().count(), 1);
        assert_eq!(ffi::DerivedRefN::new().within_unique_ptr().first(), 0);
        let two = ffi::TwoIntLong::new();
        assert!(two.own(&two));
    };
    let stub = |name: &str| {
        let name = syn::Ident::new(name, proc_macro2::Span::call_site());
        quote! { const fn #name(_uhoh: autocxx::BindingGenerationFailure) {} }
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            concrete!("RefN<2>", RefN2)
            instantiable!("RefN2")
            concrete!("RefT<int32_t>", RefTInt)
            instantiable!("RefTInt")
            concrete!("Wrap<RefT<int32_t>>", WrapRefTInt)
            concrete!("Two<int32_t, int64_t>", TwoIntLong)
            instantiable!("TwoIntLong")
            generate!("DerivedRefN")
        },
        None,
        Some(make_checks(vec![make_rust_code_finder(vec![
            stub("next_of"),
            stub("spelled"),
            stub("mixed"),
            stub("of_pointer"),
            stub("via_alias"),
            stub("via_typedef"),
            stub("value_of"),
            stub("nested"),
            stub("through_callback"),
            stub("swapped"),
        ])])),
        None,
    );
}

/// A conversion operator of a non-type template instantiation to a function
/// pointer, whose type autocxx cannot name the operator by, is noted.
#[test]
fn test_conversion_operator_of_an_instantiation_to_a_function_pointer() {
    let hdr = indoc! {"
        #include <cstdint>
        typedef int32_t (*hook_t)(int32_t);
        inline int32_t hook_inc(int32_t v) { return v + 1; }
        template <int N> class Hook {
        public:
            Hook() : v(N) {}
            int32_t get() const { return v; }
            operator hook_t() const { return &hook_inc; }
        private:
            int32_t v;
        };
    "};
    let rs = quote! {
        assert_eq!(ffi::Hook2::new().get(), 2);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            concrete!("Hook<2>", Hook2)
            instantiable!("Hook2")
        },
        None,
        Some(make_checks(vec![make_rust_code_finder(vec![quote! {
            fn to_hook_t(_uhoh: autocxx::BindingGenerationFailure)
        }])])),
        None,
    );
}

/// A member of a class template with default arguments gets the forms leaving
/// them out on an instantiation, static ones included, and so does a class
/// deriving from the instantiation. A form whose call another member of the
/// name may take, or one no binding stands for, is withheld, as for an
/// ordinary class.
#[test]
fn test_default_arguments_of_instantiation_members() {
    let hdr = indoc! {"
        #include <cstdint>
        template <typename T> struct Dflt {
            T v{};
            int32_t get(int32_t base, int32_t extra = 2) const { return base + extra; }
            void set(int32_t value, int32_t scale = 10) { v = static_cast<T>(value * scale); }
            int32_t value() const { return static_cast<int32_t>(v); }
            static int32_t scaled(int32_t a, int32_t b = 5, int32_t c = 1) { return a * b * c; }
            int32_t amb(int32_t a) const { return a; }
            int32_t amb(int32_t a, int32_t b = 1) const { return a + b; }
            int32_t pick(int32_t a, int32_t b = 1) const { return a + b; }
            template <typename U> int32_t pick(U a) const { return static_cast<int32_t>(a) * 100; }
        };
        struct DfltDerived : Dflt<int32_t> {};
    "};
    let rs = quote! {
        let mut d = ffi::DfltInt::new();
        assert_eq!(d.get_omit1(3), 5);
        assert_eq!(d.get(3, 4), 7);
        d.pin_mut().set_omit1(4);
        assert_eq!(d.value(), 40);
        assert_eq!(ffi::DfltInt::scaled_omit2(3), 15);
        assert_eq!(ffi::DfltInt::scaled_omit1(3, 2), 6);
        assert_eq!(d.amb(3), 3);
        assert_eq!(d.amb1(3, 4), 7);
        assert_eq!(d.pick(3, 4), 7);

        let mut e = ffi::DfltDerived::new().within_unique_ptr();
        assert_eq!(e.get_omit1(3), 5);
        e.pin_mut().set_omit1(2);
        assert_eq!(e.value(), 20);
        assert_eq!(ffi::DfltDerived::scaled_omit2(3), 15);
        assert_eq!(ffi::DfltDerived::scaled_omit1(3, 2), 6);
        assert_eq!(e.amb1(3, 4), 7);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            concrete!("Dflt<int32_t>", DfltInt)
            instantiable!("DfltInt")
            generate!("DfltDerived")
        },
        None,
        Some(make_checks(vec![make_rust_code_finder(vec![
            quote! {
                const fn amb1_omit1(_uhoh: autocxx::BindingGenerationFailure) {}
            },
            quote! {
                const fn pick_omit1(_uhoh: autocxx::BindingGenerationFailure) {}
            },
        ])])),
        None,
    );
}

/// A form leaving out a default argument is called by name, and an explicit
/// specialization declaring other members of that name fails the C++ build
/// rather than letting the call select one of them.
#[test]
fn test_default_arguments_of_a_specialization_declaring_more_members() {
    let hdr = indoc! {"
        #include <cstdint>
        template <typename T> struct Spec {
            T v{};
            int32_t f(int32_t a, int32_t b = 1) const { return a + b; }
        };
        template <> struct Spec<int32_t> {
            int32_t v{};
            int32_t f(int32_t a, int32_t b) const { return a * b; }
            int32_t f(int32_t a) const { return -a; }
        };
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! {
            concrete!("Spec<int32_t>", SpecInt)
            instantiable!("SpecInt")
        },
        None,
        // MSVC reports the failed deduction without naming the variable.
        &[if cfg!(target_env = "msvc") {
            "overloaded-function"
        } else {
            "autocxx_sole_callee"
        }],
    );
}

/// A conversion operator of a class template is bound on an instantiation as
/// on a class, as `to_<target>`, through the template's declaration of it,
/// but for one converting to a template parameter or to a type naming the
/// class template. A class deriving from the instantiation gets a note in
/// place of each, as for a base which is no instantiation.
#[test]
fn test_conversion_operators_of_instantiations() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Unit { int32_t n; };
        typedef int32_t Count;
        template <typename T> struct Conv {
            T v{};
            explicit operator bool() const { return v != 0; }
            operator Count() const { return 42; }
            operator Unit() const { return Unit{7}; }
            operator T() const { return v; }
            operator Conv*() { return this; }
            void set(int32_t x) { v = static_cast<T>(x); }
        };
        struct ConvDerived : Conv<int64_t> {};
    "};
    let rs = quote! {
        let mut c = ffi::ConvLong::new();
        assert!(!c.to_bool());
        c.pin_mut().set(3);
        assert!(c.to_bool());
        assert_eq!(c.to_Count(), 42);
        assert_eq!(c.to_Unit().n, 7);
        let mut d = ffi::ConvDerived::new().within_unique_ptr();
        d.pin_mut().set(1);
    };
    let stub = |name: &str| {
        let name = syn::Ident::new(name, proc_macro2::Span::call_site());
        quote! { const fn #name(_uhoh: autocxx::BindingGenerationFailure) {} }
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            concrete!("Conv<int64_t>", ConvLong)
            instantiable!("ConvLong")
            generate!("ConvDerived")
            generate_pod!("Unit")
            generate!("Count")
        },
        None,
        Some(make_checks(vec![
            make_rust_code_finder(vec![
                stub("to_bool"),
                stub("to_Count"),
                stub("to_Unit"),
                stub("to_T"),
            ]),
            make_string_finder(vec![
                "a conversion operator to a type naming the class template itself".to_string(),
            ]),
        ])),
        None,
    );
}
