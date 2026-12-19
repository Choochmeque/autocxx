// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Functions declared with a calling convention other than the default one.

use crate::code_checkers::{make_checks, make_string_absence_finder, make_string_finder};
use autocxx_integration_tests::{
    directives_from_lists, run_test_ex, run_test_expect_fail_with_errors_ex,
};
use indoc::indoc;
use quote::quote;

/// `FX_OTHER` names the x86-64 convention which is not the default one, or on
/// aarch64 the Windows one, which clang also accepts there. cl.exe has no
/// spelling for `sysv_abi`, so it compiles the declarations libclang read with
/// it under the default convention, which the calls autocxx generates have to
/// work with as well.
const OTHER_CONVENTION_MACRO: &str = indoc! {"
    #if defined(_WIN32)
    #if defined(__clang__) || defined(__GNUC__)
    #define FX_OTHER __attribute__((sysv_abi))
    #else
    #define FX_OTHER
    #endif
    #elif defined(__x86_64__) || defined(__clang__)
    #define FX_OTHER __attribute__((ms_abi))
    #else
    #define FX_OTHER
    #endif
"};

/// Every kind of function declared with the other convention is called from
/// Rust, through C++ which calls it by name: cxx would take its address into
/// a pointer of the default convention, which C++ refuses.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[test]
fn test_functions_with_the_other_convention_are_called() {
    let hdr = format!(
        "{OTHER_CONVENTION_MACRO}{}",
        indoc! {"
        #include <cstdint>
        inline uint32_t FX_OTHER fx_free(uint32_t n) { return n + 1; }
        namespace fx_ns {
        inline uint32_t FX_OTHER fx_in_ns(uint32_t n) { return n + 2; }
        }
        class fx_C {
        public:
            FX_OTHER fx_C(uint32_t n) : v(n) {}
            uint32_t FX_OTHER get(uint32_t n) const { return v + n; }
            uint32_t FX_OTHER add(uint32_t n) { v += n; return v; }
            static uint32_t FX_OTHER twice(uint32_t n) { return n * 2; }
            virtual uint32_t FX_OTHER times(uint32_t n) const { return v * n; }
            virtual ~fx_C() {}
        private:
            uint32_t v;
        };
        inline fx_C FX_OTHER fx_make(uint32_t n) { return fx_C(n); }
    "}
    );
    run_test_ex(
        "",
        &hdr,
        quote! {
            use autocxx::prelude::*;
            assert_eq!(ffi::fx_free(1), 2);
            assert_eq!(ffi::fx_ns::fx_in_ns(1), 3);
            let mut c = ffi::fx_C::new(3).within_unique_ptr();
            assert_eq!(c.get(4), 7);
            assert_eq!(c.pin_mut().add(1), 4);
            assert_eq!(ffi::fx_C::twice(5), 10);
            assert_eq!(c.times(2), 8);
            let made = ffi::fx_make(6).within_unique_ptr();
            assert_eq!(made.get(0), 6);
        },
        directives_from_lists(
            &["fx_free", "fx_ns::fx_in_ns", "fx_C", "fx_make"],
            &[],
            None,
        ),
        None,
        Some(make_string_absence_finder(vec![
            "BindingGenerationFailure".to_string()
        ])),
        None,
    );
}

/// `FX_PM` is `preserve_most`, a convention Rust has no ABI for, where the C++
/// compiler is clang; GCC and cl.exe compile the same declarations with the
/// default one.
const CLANG_ONLY_CONVENTION_MACRO: &str = indoc! {"
    #if defined(__clang__)
    #define FX_PM __attribute__((preserve_most))
    #else
    #define FX_PM
    #endif
"};

/// A class whose only constructor has a convention autocxx does not bind gets
/// no default constructor it does not have. Not for MSVC's C++ ABI, which
/// gives a constructor no convention of its own.
#[cfg(not(target_env = "msvc"))]
#[test]
fn test_constructor_with_an_unbound_convention_leaves_no_default_constructor() {
    let hdr = format!(
        "{CLANG_ONLY_CONVENTION_MACRO}{}",
        indoc! {"
        #include <cstdint>
        #include <memory>
        class fx_D {
        public:
            FX_PM fx_D(uint32_t n) : v(n) {}
            uint32_t get() const { return v; }
        private:
            uint32_t v;
        };
        inline std::unique_ptr<fx_D> fx_make_d(uint32_t n) {
            return std::unique_ptr<fx_D>(new fx_D(n));
        }
    "}
    );
    run_test_ex(
        "",
        &hdr,
        quote! {
            let d = ffi::fx_make_d(3);
            assert_eq!(d.get(), 3);
        },
        directives_from_lists(&["fx_D", "fx_make_d"], &[], None),
        None,
        Some(make_checks(vec![
            make_string_finder(vec!["fn get (".to_string()]),
            make_string_absence_finder(vec!["fn new (".to_string()]),
        ])),
        None,
    );
}

/// A Rust subclass of a class with a pure virtual function whose convention
/// autocxx does not bind is refused, naming the function: its peer class
/// could not override it, and would be abstract.
#[test]
fn test_subclass_of_class_with_unbound_convention_pure_virtual_is_refused() {
    let hdr = format!(
        "{CLANG_ONLY_CONVENTION_MACRO}{}",
        indoc! {"
        #include <cstdint>
        class fx_Obs {
        public:
            fx_Obs() {}
            virtual uint32_t FX_PM pm(uint32_t n) const = 0;
            virtual ~fx_Obs() {}
        };
    "}
    );
    run_test_expect_fail_with_errors_ex(
        "",
        &hdr,
        quote! {},
        quote! {
            subclass!("fx_Obs", MyObs)
        },
        Some(quote! {
            use autocxx::subclass::CppSubclass;
            #[autocxx::subclass::subclass]
            pub struct MyObs {}
        }),
        &["MyObs", "fx_Obs", "pm", "calling convention"],
    );
}

/// The same for a pure virtual function the superclass inherits.
#[test]
fn test_subclass_inheriting_unbound_convention_pure_virtual_is_refused() {
    let hdr = format!(
        "{CLANG_ONLY_CONVENTION_MACRO}{}",
        indoc! {"
        #include <cstdint>
        class fx_Base {
        public:
            virtual uint32_t FX_PM pm(uint32_t n) const = 0;
            virtual ~fx_Base() {}
        };
        class fx_Mid : public fx_Base {
        public:
            fx_Mid() {}
        };
    "}
    );
    run_test_expect_fail_with_errors_ex(
        "",
        &hdr,
        quote! {},
        quote! {
            subclass!("fx_Mid", MyMid)
        },
        Some(quote! {
            use autocxx::subclass::CppSubclass;
            #[autocxx::subclass::subclass]
            pub struct MyMid {}
        }),
        &["MyMid", "fx_Mid", "pm", "calling convention"],
    );
}

/// A class with a pure virtual function whose convention autocxx does not
/// bind is abstract, so nothing creates one; a class overriding the function
/// is not.
#[test]
fn test_class_with_unbound_convention_pure_virtual_is_abstract() {
    let hdr = format!(
        "{CLANG_ONLY_CONVENTION_MACRO}{}",
        indoc! {"
        #include <cstdint>
        class fx_Abs {
        public:
            fx_Abs() {}
            virtual uint32_t FX_PM pm(uint32_t n) const = 0;
            uint32_t plain() const { return 1; }
            virtual ~fx_Abs() {}
        };
        class fx_Impl : public fx_Abs {
        public:
            fx_Impl() {}
            uint32_t FX_PM pm(uint32_t n) const override { return n; }
        };
    "}
    );
    run_test_ex(
        "",
        &hdr,
        quote! {
            use autocxx::prelude::*;
            let i = ffi::fx_Impl::new().within_unique_ptr();
            assert_eq!(i.plain(), 1);
        },
        directives_from_lists(&["fx_Abs", "fx_Impl"], &[], None),
        None,
        None,
        None,
    );
}

/// A Rust subclass leaves a virtual function declared with the other
/// convention to its superclass, saying why, and overrides the rest.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[test]
fn test_subclass_leaves_other_convention_virtual_to_superclass() {
    let hdr = format!(
        "{OTHER_CONVENTION_MACRO}{}",
        indoc! {"
        #include <cstdint>
        class fx_V {
        public:
            fx_V() {}
            virtual uint32_t FX_OTHER other(uint32_t n) const { return n + 1; }
            virtual uint32_t plain() const = 0;
            virtual ~fx_V() {}
        };
        inline uint32_t fx_call(const fx_V& v) { return v.other(1) + v.plain(); }
    "}
    );
    run_test_ex(
        "",
        &hdr,
        quote! {
            let obs = MyV::new_rust_owned(MyV { cpp_peer: Default::default() });
            let obs = obs.as_ref().borrow();
            assert_eq!(ffi::fx_call(obs.as_ref()), 12);
        },
        quote! {
            generate!("fx_call")
            subclass!("fx_V", MyV)
        },
        None,
        Some(make_string_finder(vec![
            "calling convention other than the default one".to_string(),
        ])),
        Some(quote! {
            use autocxx::subclass::CppSubclass;
            use ffi::fx_V_methods;
            #[autocxx::subclass::subclass]
            pub struct MyV {}
            impl fx_V_methods for MyV {
                fn plain(&self) -> u32 {
                    10
                }
            }
        }),
    );
}

/// A Rust subclass of a class with a pure virtual function declared with the
/// other convention is refused, naming the function.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[test]
fn test_subclass_of_class_with_other_convention_pure_virtual_is_refused() {
    let hdr = format!(
        "{OTHER_CONVENTION_MACRO}{}",
        indoc! {"
        #include <cstdint>
        class fx_P {
        public:
            fx_P() {}
            virtual uint32_t FX_OTHER other(uint32_t n) const = 0;
            virtual ~fx_P() {}
        };
    "}
    );
    run_test_expect_fail_with_errors_ex(
        "",
        &hdr,
        quote! {},
        quote! {
            subclass!("fx_P", MyP)
        },
        Some(quote! {
            use autocxx::subclass::CppSubclass;
            #[autocxx::subclass::subclass]
            pub struct MyP {}
        }),
        &[
            "MyP",
            "fx_P",
            "other",
            "calling convention other than the default one",
        ],
    );
}
