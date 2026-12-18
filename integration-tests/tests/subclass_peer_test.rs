// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The C++ class generated for a Rust subclass.

use autocxx_integration_tests::run_test_ex;
use indoc::indoc;
use quote::quote;

/// A superclass in a namespace with a virtual copy assignment operator and a
/// virtual one taking something else: the peer hides neither.
#[test]
fn test_subclass_of_namespaced_class_with_virtual_assignment_operators() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace pa_ns {
            class Assignable {
            public:
                Assignable() {}
                Assignable(const Assignable&) = default;
                virtual ~Assignable() {}
                virtual Assignable& operator=(const Assignable&) { return *this; }
                virtual void operator=(uint32_t v) { value_ = v; }
                virtual uint32_t value() const { return value_; }
            private:
                uint32_t value_ = 5;
            };
            inline uint32_t value_of(const Assignable& a) { return a.value(); }
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let sub = MyAssignable::default_rust_owned();
            assert_eq!(ffi::pa_ns::value_of(sub.borrow().as_ref()), 5);
        },
        quote! {
            generate!("pa_ns::value_of")
            subclass!("pa_ns::Assignable", MyAssignable)
        },
        None,
        None,
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            #[derive(Default)]
            pub struct MyAssignable;
            impl ffi::pa_ns::Assignable_methods for MyAssignable {}
        }),
    );
}

/// A private assignment operator template keeps the peer from re-declaring
/// the superclass's assignment operators, which would name it too.
#[test]
fn test_subclass_of_class_with_private_assignment_operator_template() {
    // The peer's implicit copy assignment operator hides the virtual one,
    // which gcc's -Woverloaded-virtual reports: re-declaring it is what this
    // superclass rules out.
    let hdr = indoc! {"
        #include <cstdint>
        class PaTemplated {
        public:
            PaTemplated() {}
            virtual ~PaTemplated() {}
        #ifdef __GNUC__
        #pragma GCC diagnostic push
        #pragma GCC diagnostic ignored \"-Woverloaded-virtual\"
        #endif
            virtual void operator=(uint32_t) {}
        #ifdef __GNUC__
        #pragma GCC diagnostic pop
        #endif
            virtual uint32_t value() const { return 6; }
        private:
            template <typename T> PaTemplated& operator=(const T*) { return *this; }
        };
        inline uint32_t pa_value_of(const PaTemplated& a) { return a.value(); }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let sub = MyTemplated::default_rust_owned();
            assert_eq!(ffi::pa_value_of(sub.borrow().as_ref()), 6);
        },
        quote! {
            generate!("pa_value_of")
            subclass!("PaTemplated", MyTemplated)
        },
        None,
        None,
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            #[derive(Default)]
            pub struct MyTemplated;
            impl ffi::PaTemplated_methods for MyTemplated {}
        }),
    );
}

/// So does a private using-declaration of a base's assignment operators.
#[test]
fn test_subclass_of_class_with_private_assignment_using_declaration() {
    // As above, the hiding gcc reports is what this superclass rules out.
    let hdr = indoc! {"
        #include <cstdint>
        class PuBase {
        public:
            void operator=(double) {}
        };
        class PuUsing : public PuBase {
        public:
            PuUsing() {}
            virtual ~PuUsing() {}
        #ifdef __GNUC__
        #pragma GCC diagnostic push
        #pragma GCC diagnostic ignored \"-Woverloaded-virtual\"
        #endif
            virtual void operator=(uint32_t) {}
        #ifdef __GNUC__
        #pragma GCC diagnostic pop
        #endif
            virtual uint32_t value() const { return 7; }
        private:
            using PuBase::operator=;
        };
        inline uint32_t pu_value_of(const PuUsing& a) { return a.value(); }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let sub = MyUsing::default_rust_owned();
            assert_eq!(ffi::pu_value_of(sub.borrow().as_ref()), 7);
        },
        quote! {
            generate!("pu_value_of")
            subclass!("PuUsing", MyUsing)
        },
        None,
        None,
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            #[derive(Default)]
            pub struct MyUsing;
            impl ffi::PuUsing_methods for MyUsing {}
        }),
    );
}

/// So does a private assignment operator of the superclass's own.
#[test]
fn test_subclass_of_class_with_private_assignment_operator() {
    // As above, the hiding gcc reports is what this superclass rules out.
    let hdr = indoc! {"
        #include <cstdint>
        class PpPrivate {
        public:
            PpPrivate() {}
            virtual ~PpPrivate() {}
        #ifdef __GNUC__
        #pragma GCC diagnostic push
        #pragma GCC diagnostic ignored \"-Woverloaded-virtual\"
        #endif
            virtual void operator=(uint32_t) {}
        #ifdef __GNUC__
        #pragma GCC diagnostic pop
        #endif
            virtual uint32_t value() const { return 8; }
        private:
            PpPrivate& operator=(const PpPrivate&);
        };
        inline uint32_t pp_value_of(const PpPrivate& a) { return a.value(); }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let sub = MyPrivate::default_rust_owned();
            assert_eq!(ffi::pp_value_of(sub.borrow().as_ref()), 8);
        },
        quote! {
            generate!("pp_value_of")
            subclass!("PpPrivate", MyPrivate)
        },
        None,
        None,
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            #[derive(Default)]
            pub struct MyPrivate;
            impl ffi::PpPrivate_methods for MyPrivate {}
        }),
    );
}
