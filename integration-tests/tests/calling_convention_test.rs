// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Functions declared with a calling convention other than the default one.

use crate::builder_modifiers::make_bindgen_only_clang_arg_adder;
use crate::code_checkers::{
    make_checks_without_building, make_string_absence_finder, make_string_finder,
};
use autocxx_integration_tests::{
    directives_from_lists, run_test_ex, run_test_expect_fail_with_error_modified,
    run_test_expect_fail_with_errors_ex,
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

/// A class whose only constructor has a convention Rust lacks is constructed
/// through it, and gets no default constructor it does not have. Not for
/// MSVC's C++ ABI, which gives a constructor no convention of its own.
#[cfg(not(target_env = "msvc"))]
#[test]
fn test_constructor_with_a_convention_rust_lacks_is_called() {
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
            use autocxx::prelude::*;
            let d = ffi::fx_D::new(3).within_unique_ptr();
            assert_eq!(d.get(), 3);
            assert_eq!(ffi::fx_make_d(4).get(), 4);
        },
        directives_from_lists(&["fx_D", "fx_make_d"], &[], None),
        None,
        Some(make_string_absence_finder(vec!["fn new ()".to_string()])),
        None,
    );
}

/// A Rust subclass of a class with a pure virtual function whose convention
/// Rust lacks is refused, naming the function: its peer class could not
/// override it, and would be abstract.
#[test]
fn test_subclass_of_class_with_preserve_most_pure_virtual_is_refused() {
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
fn test_subclass_inheriting_preserve_most_pure_virtual_is_refused() {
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

/// A class with a pure virtual function whose convention Rust lacks is
/// abstract, so nothing creates one; a class overriding the function is not,
/// and Rust calls the override.
#[test]
fn test_class_with_preserve_most_pure_virtual_is_abstract() {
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
            assert_eq!(i.pm(5), 5);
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

/// Every kind of function autocxx calls by name, declared `FX_CC`.
const EVERY_KIND_HDR: &str = indoc! {"
    #include <cstdint>
    inline uint32_t FX_CC fx_free(uint32_t n) { return n + 1; }
    class fx_K {
    public:
        FX_CTOR_CC fx_K(uint32_t n) : v(n) {}
        virtual FX_CTOR_CC ~fx_K() {}
        uint32_t FX_CC get(uint32_t n) const { return v + n; }
        uint32_t FX_CC add(uint32_t n) { v += n; return v; }
        static uint32_t FX_CC twice(uint32_t n) { return n * 2; }
        virtual uint32_t FX_CC times(uint32_t n) const { return v * n; }
        bool FX_CC operator==(const fx_K& o) const { return v == o.v; }
        uint32_t FX_CC operator()(uint32_t n) const { return v - n; }
        FX_CC operator uint64_t() const { return v; }
    private:
        uint32_t v;
    };
    inline fx_K FX_CC fx_make(uint32_t n) { return fx_K(n); }
    inline uint32_t FX_CC operator+(const fx_K& a, uint32_t n) { return a.get(n); }
"};

/// Calls each kind of function of [`EVERY_KIND_HDR`] from Rust, with
/// `FX_CC` defined by `definition`. `FX_CTOR_CC` is the same where the C++ ABI
/// lets a constructor have a convention, which MSVC's does not.
fn run_every_kind(definition: &str) {
    let hdr = format!(
        "{definition}\n#if defined(_MSC_VER)\n#define FX_CTOR_CC\n#else\n#define FX_CTOR_CC FX_CC\n#endif\n{EVERY_KIND_HDR}"
    );
    run_test_ex(
        "",
        &hdr,
        quote! {
            use autocxx::prelude::*;
            assert_eq!(ffi::fx_free(1), 2);
            let mut k = ffi::fx_K::new(3).within_unique_ptr();
            assert_eq!(k.get(4), 7);
            assert_eq!(k.pin_mut().add(1), 4);
            assert_eq!(ffi::fx_K::twice(5), 10);
            assert_eq!(k.times(2), 8);
            let made = ffi::fx_make(4).within_unique_ptr();
            assert!(k.operator_eq(&made));
            assert_eq!(k.call(1), 3);
            assert_eq!(k.to_uint64_t(), 4);
            assert_eq!(k.operator_add(2), 6);
            drop(k);
        },
        directives_from_lists(&["fx_free", "fx_K", "fx_make"], &[], None),
        None,
        Some(make_string_absence_finder(vec![
            "BindingGenerationFailure".to_string()
        ])),
        None,
    );
}

/// `name` where the C++ compiler is clang, which has it; GCC and cl.exe
/// compile the declarations libclang read with it under the default one.
fn clang_only(name: &str) -> String {
    format!(
        "#if defined(__clang__)\n#define FX_CC __attribute__(({name}))\n#else\n#define FX_CC\n#endif"
    )
}

/// The other convention of [`OTHER_CONVENTION_MACRO`], which GCC spells on
/// x86-64 alone.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[test]
fn test_other_convention_functions_of_every_kind_are_called() {
    run_every_kind(&format!("{OTHER_CONVENTION_MACRO}#define FX_CC FX_OTHER"));
}

#[test]
fn test_preserve_most_functions_are_called() {
    run_every_kind(&clang_only("preserve_most"));
}

#[test]
fn test_preserve_all_functions_are_called() {
    run_every_kind(&clang_only("preserve_all"));
}

/// `FX_CC` as `preserve_none`, which GCC has from version 15 on some
/// architectures.
const PRESERVE_NONE_MACRO: &str = indoc! {"
    #if defined(__clang__)
    #define FX_CC __attribute__((preserve_none))
    #elif defined(__GNUC__)
    #if __has_attribute(preserve_none)
    #define FX_CC __attribute__((preserve_none))
    #else
    #define FX_CC
    #endif
    #else
    #define FX_CC
    #endif
"};

#[test]
fn test_preserve_none_functions_are_called() {
    run_every_kind(PRESERVE_NONE_MACRO);
}

#[test]
fn test_swiftcall_functions_are_called() {
    run_every_kind(&clang_only("swiftcall"));
}

#[test]
fn test_swiftasynccall_functions_are_called() {
    run_every_kind(&clang_only("swiftasynccall"));
}

#[cfg(target_arch = "x86_64")]
#[test]
fn test_regcall_functions_are_called() {
    run_every_kind(&clang_only("regcall"));
}

#[cfg(target_arch = "x86_64")]
#[test]
fn test_intel_ocl_bicc_functions_are_called() {
    run_every_kind(&clang_only("intel_ocl_bicc"));
}

/// cl.exe spells it as a keyword, which the pointers autocxx declares use too.
#[cfg(target_arch = "x86_64")]
#[test]
fn test_vectorcall_functions_are_called() {
    run_every_kind(indoc! {"
        #if defined(__clang__)
        #define FX_CC __attribute__((vectorcall))
        #elif defined(_MSC_VER)
        #define FX_CC __vectorcall
        #else
        #define FX_CC
        #endif
    "});
}

/// GCC spells it as clang does.
#[cfg(target_arch = "aarch64")]
#[test]
fn test_aarch64_vector_pcs_functions_are_called() {
    run_every_kind(indoc! {"
        #if defined(__clang__) || defined(__GNUC__)
        #define FX_CC __attribute__((aarch64_vector_pcs))
        #else
        #define FX_CC
        #endif
    "});
}

/// Overloads declared with a convention Rust lacks are each called through a
/// pointer declared with it, which selects that overload.
#[test]
fn test_overloads_with_a_convention_rust_lacks_are_called() {
    let hdr = format!(
        "{CLANG_ONLY_CONVENTION_MACRO}{}",
        indoc! {"
        #include <cstdint>
        inline uint32_t FX_PM fx_over(uint32_t n) { return n + 1; }
        inline uint32_t FX_PM fx_over(uint32_t n, uint32_t m) { return n + m; }
        class fx_O {
        public:
            uint32_t FX_PM get(uint32_t n) const { return n + 2; }
            uint32_t FX_PM get(uint32_t n, uint32_t m) const { return n * m; }
            bool FX_PM operator==(uint32_t n) const { return n == 7; }
            bool FX_PM operator==(const fx_O&) const { return true; }
        };
    "}
    );
    run_test_ex(
        "",
        &hdr,
        quote! {
            use autocxx::prelude::*;
            assert_eq!(ffi::fx_over(1), 2);
            assert_eq!(ffi::fx_over1(2, 3), 5);
            let o = ffi::fx_O::new().within_unique_ptr();
            assert_eq!(o.get(1), 3);
            assert_eq!(o.get1(2, 3), 6);
            assert!(o.operator_eq(7));
            assert!(o.operator_eq1(&o));
        },
        directives_from_lists(&["fx_over", "fx_O"], &[], None),
        None,
        Some(make_string_absence_finder(vec![
            "BindingGenerationFailure".to_string()
        ])),
        None,
    );
}

/// A function declared with a convention Rust lacks may throw, take default
/// arguments or share its name with one only those set apart: each binds as
/// one of the default convention does.
#[test]
fn test_throwing_and_defaulted_functions_with_a_convention_rust_lacks() {
    let hdr = format!(
        "{CLANG_ONLY_CONVENTION_MACRO}{}",
        indoc! {"
        #include <cstdint>
        #include <stdexcept>
        inline uint32_t FX_PM fx_risky(uint32_t n) {
            if (n == 0) { throw std::runtime_error(\"zero\"); }
            return n;
        }
        inline uint32_t FX_PM fx_def(uint32_t n) noexcept { return n; }
        inline uint32_t FX_PM fx_def(uint32_t n, uint32_t m = 5) noexcept { return n + m; }
        inline uint32_t FX_PM fx_tail(uint32_t n, uint32_t m = 5) noexcept { return n + m; }
    "}
    );
    run_test_ex(
        "",
        &hdr,
        quote! {
            assert!(ffi::fx_risky(0).is_err());
            assert_eq!(ffi::fx_risky(2).expect("no exception"), 2);
            assert_eq!(ffi::fx_def(1), 1);
            assert_eq!(ffi::fx_def1(1, 2), 3);
            assert_eq!(ffi::fx_tail(1, 2), 3);
            assert_eq!(ffi::fx_tail_omit1(1), 6);
        },
        quote! {
            generate!("fx_risky")
            throws!("fx_risky")
            generate!("fx_def")
            generate!("fx_tail")
        },
        None,
        Some(make_string_absence_finder(vec![
            "BindingGenerationFailure".to_string()
        ])),
        None,
    );
}

/// clang declares no pointer to a member function with `preserve_none`, so
/// members which only such a pointer could select among their overloads are
/// left out, saying why, as are overloads a call by name cannot tell apart:
/// one from another with default arguments, or from one taking the same
/// parameter by reference; the others are called by name.
#[test]
fn test_preserve_none_member_overloads_are_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        class fx_N {
        public:
            bool FX_CC operator==(uint32_t n) const { return n == 7; }
            bool FX_CC operator==(const fx_N&) const { return true; }
            uint32_t FX_CC get(uint32_t n) const { return n + 2; }
            uint32_t FX_CC sum(uint32_t n) const { return n; }
            uint32_t FX_CC sum(uint32_t n, uint32_t m = 0) const { return n + m; }
            uint32_t FX_CC pick(uint32_t n) const { return n; }
            uint32_t FX_CC pick(const uint32_t& n) const { return n + 1; }
            uint32_t FX_CC take(uint32_t n) const { return n; }
            uint32_t FX_CC take(const uint32_t& n) const & { return n + 1; }
            uint32_t FX_CC operator()(uint32_t n) const { return n; }
            uint32_t FX_CC operator()(const uint32_t& n) const { return n + 1; }
        };
    "};
    let hdr = format!("{PRESERVE_NONE_MACRO}{hdr}");
    run_test_ex(
        "",
        &hdr,
        quote! {
            use autocxx::prelude::*;
            let n = ffi::fx_N::new().within_unique_ptr();
            assert_eq!(n.get(1), 3);
        },
        directives_from_lists(&["fx_N"], &[], None),
        None,
        Some(make_string_finder(vec![
            "fn operator_eq (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
            "no pointer to a member function may be declared with its calling convention, `preserve_none`".to_string(),
            "fn sum (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
            "a call passing these arguments matches both".to_string(),
            "fn pick (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
            "fn pick1 (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
            "fn call (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
            "fn call1 (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
            "fn take (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
            "fn take1 (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
        ])),
        None,
    );
}

/// Each convention of a target the tests do not build for is bound: parsed for
/// that target, a free function and a method declared with it get wrappers.
#[test]
fn test_conventions_of_other_targets_are_bound() {
    for (target, attribute) in [
        ("i686-unknown-linux-gnu", "stdcall"),
        ("i686-unknown-linux-gnu", "fastcall"),
        ("i686-unknown-linux-gnu", "thiscall"),
        ("i686-pc-windows-msvc", "pascal"),
        ("armv7-unknown-linux-gnueabihf", "pcs(\"aapcs\")"),
        ("armv7-unknown-linux-gnueabi", "pcs(\"aapcs-vfp\")"),
        ("aarch64-unknown-linux-gnu", "aarch64_vector_pcs"),
        ("m68k-unknown-linux-gnu", "m68k_rtd"),
        ("x86_64-unknown-linux-gnu", "regcall"),
        ("x86_64-unknown-linux-gnu", "intel_ocl_bicc"),
        ("x86_64-unknown-linux-gnu", "vectorcall"),
    ] {
        let hdr = format!(
            "int __attribute__(({attribute})) fx_f(int n) {{ return n; }}\n\
             struct fx_S {{ int __attribute__(({attribute})) fx_m(int n) {{ return n; }} }};"
        );
        run_test_ex(
            "",
            &hdr,
            quote! {},
            directives_from_lists(&["fx_f", "fx_S"], &[], None),
            make_bindgen_only_clang_arg_adder(&[&format!("--target={target}")]),
            Some(make_checks_without_building(vec![
                make_string_finder(vec![
                    "fx_f_autocxx_wrapper".to_string(),
                    "fx_m_autocxx_wrapper".to_string(),
                ]),
                make_string_absence_finder(vec!["BindingGenerationFailure".to_string()]),
            ])),
            None,
        );
    }
}

/// A function declared with a convention which passes scalable vectors, SVE's
/// or the RISC-V vector extension's, is refused, saying why.
#[test]
fn test_scalable_vector_conventions_are_refused() {
    for (target, attribute) in [
        ("aarch64-unknown-linux-gnu", "aarch64_sve_pcs"),
        ("riscv64-unknown-linux-gnu", "riscv_vector_cc"),
    ] {
        run_test_expect_fail_with_error_modified(
            "",
            &format!("int __attribute__(({attribute})) fx_f(int n) {{ return n; }}"),
            quote! {},
            directives_from_lists(&["fx_f"], &[], None),
            make_bindgen_only_clang_arg_adder(&[&format!("--target={target}")]),
            &format!("calling convention {attribute}, which passes scalable vectors"),
        );
    }
}

/// A variadic function is refused whatever its convention.
#[test]
fn test_variadic_function_with_a_convention_rust_lacks_is_refused() {
    run_test_expect_fail_with_error_modified(
        "",
        "int __attribute__((preserve_most)) fx_v(int n, ...) { return n; }",
        quote! {},
        directives_from_lists(&["fx_v"], &[], None),
        make_bindgen_only_clang_arg_adder(&["--target=x86_64-unknown-linux-gnu"]),
        "Variadic functions are not supported",
    );
}
