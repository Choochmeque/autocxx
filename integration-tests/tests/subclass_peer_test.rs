// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The C++ class generated for a Rust subclass.

use crate::code_checkers::{make_checks, make_string_finder};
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

/// Superclasses nested inside other classes: a concrete and an abstract one,
/// each built from an argument, one two classes deep beside a class whose
/// name is its flattened one, one inheriting a virtual method from a base and
/// one inside a class in a namespace.
const NESTED: &str = indoc! {"
    #include <cstdint>
    #include <memory>

    class fx_Base {
    public:
        fx_Base() {}
        virtual ~fx_Base() {}
        virtual uint32_t inherited() const { return 40u; }
    };

    class fx_Outer {
    public:
        class Inner {
        public:
            explicit Inner(uint32_t start) : start_(start) {}
            virtual ~Inner() {}
            virtual uint32_t add(uint32_t v) const { return start_ + v; }
            virtual uint32_t bump(uint32_t v) { start_ += v; return start_; }
        private:
            uint32_t start_;
        };
        class Shape {
        public:
            explicit Shape(uint32_t unit) : unit_(unit) {}
            virtual ~Shape() {}
            virtual uint32_t area() const = 0;
            virtual uint32_t scaled(uint32_t k) const { return area() * k + unit_; }
        private:
            uint32_t unit_;
        };
        class Mid {
        public:
            class Deep {
            public:
                Deep() {}
                virtual ~Deep() {}
                virtual uint32_t depth() const { return 2u; }
            };
        };
        class Derived : public fx_Base {
        public:
            Derived() {}
        };
    };

    class fx_Outer_Mid_Deep {
    public:
        uint32_t flat = 1u;
    };

    namespace fx_ns {
    class Holder {
    public:
        class Inner {
        public:
            Inner() {}
            virtual ~Inner() {}
            virtual uint32_t tag() const = 0;
        };
    };
    }

    inline uint32_t fx_add(const fx_Outer::Inner& i, uint32_t v) { return i.add(v); }
    inline uint32_t fx_scaled(const fx_Outer::Shape& s, uint32_t k) { return s.scaled(k); }
    inline uint32_t fx_depth(const fx_Outer::Mid::Deep& d) { return d.depth(); }
    inline uint32_t fx_flat(const fx_Outer_Mid_Deep& f) { return f.flat; }
    inline uint32_t fx_inherited(const fx_Outer::Derived& d) { return d.inherited(); }
    inline uint32_t fx_tag(const fx_ns::Holder::Inner& h) { return h.tag(); }
    inline uint32_t fx_own_inner(std::unique_ptr<fx_Outer::Inner> i, uint32_t v) {
        return i->add(v) + i->bump(1u);
    }
    inline uint32_t fx_own_shape(std::unique_ptr<fx_Outer::Shape> s) { return s->scaled(3u); }
"};

/// Rust subclasses of every superclass in `NESTED`, which override some
/// methods and call the superclass's own implementation from others.
fn nested_rust() -> proc_macro2::TokenStream {
    quote! {
        use autocxx::subclass::prelude::*;
        use ffi::{fx_Outer_Derived_supers, fx_Outer_Inner_supers, fx_Outer_Mid_Deep1_supers};

        #[subclass]
        pub struct MyInner {
            start: u32,
        }

        impl ffi::fx_Outer_Inner_methods for MyInner {
            fn add(&self, v: u32) -> u32 {
                100 + self.add_super(v)
            }
            fn bump(&mut self, v: u32) -> u32 {
                self.bump_super(v * 10)
            }
        }

        impl CppPeerConstructor<ffi::MyInnerCpp> for MyInner {
            fn make_peer(
                &mut self,
                peer_holder: CppSubclassRustPeerHolder<Self>,
            ) -> cxx::UniquePtr<ffi::MyInnerCpp> {
                ffi::MyInnerCpp::new(peer_holder, self.start)
            }
        }

        #[subclass]
        pub struct MyShape {
            unit: u32,
        }

        impl ffi::fx_Outer_Shape_methods for MyShape {
            fn area(&self) -> u32 {
                7
            }
        }

        impl CppPeerConstructor<ffi::MyShapeCpp> for MyShape {
            fn make_peer(
                &mut self,
                peer_holder: CppSubclassRustPeerHolder<Self>,
            ) -> cxx::UniquePtr<ffi::MyShapeCpp> {
                ffi::MyShapeCpp::new(peer_holder, self.unit)
            }
        }

        #[subclass]
        #[derive(Default)]
        pub struct MyDeep;

        // Numbered, since the flat `fx_Outer_Mid_Deep` keeps the name.
        impl ffi::fx_Outer_Mid_Deep1_methods for MyDeep {
            fn depth(&self) -> u32 {
                1 + self.depth_super()
            }
        }

        #[subclass]
        #[derive(Default)]
        pub struct MyDerived;

        impl ffi::fx_Outer_Derived_methods for MyDerived {
            fn inherited(&self) -> u32 {
                2 + self.inherited_super()
            }
        }

        #[subclass]
        #[derive(Default)]
        pub struct MyTagged;

        impl ffi::fx_ns::Holder_Inner_methods for MyTagged {
            fn tag(&self) -> u32 {
                9
            }
        }
    }
}

/// A subclass of each nested superclass, owned by Rust and handed to C++ by
/// reference, and the two owned by C++ through a `std::unique_ptr` to the
/// superclass.
#[test]
fn test_subclass_of_nested_classes() {
    run_test_ex(
        "",
        NESTED,
        quote! {
            let inner = MyInner::new_rust_owned(MyInner { start: 5, cpp_peer: Default::default() });
            assert_eq!(ffi::fx_add(inner.borrow().as_ref(), 1), 106);
            assert_eq!(inner.borrow().peer().add_super(1), 6);
            let shape = MyShape::new_rust_owned(MyShape { unit: 1, cpp_peer: Default::default() });
            assert_eq!(ffi::fx_scaled(shape.borrow().as_ref(), 4), 29);
            assert_eq!(shape.borrow().peer().scaled_super(2), 15);
            let deep = MyDeep::default_rust_owned();
            assert_eq!(ffi::fx_depth(deep.borrow().as_ref()), 3);
            let derived = MyDerived::default_rust_owned();
            assert_eq!(ffi::fx_inherited(derived.borrow().as_ref()), 42);
            let tagged = MyTagged::default_rust_owned();
            assert_eq!(ffi::fx_tag(tagged.borrow().as_ref()), 9);
            let owned = MyInner::new_cpp_owned(MyInner { start: 1, cpp_peer: Default::default() });
            assert_eq!(ffi::fx_own_inner(MyInner::as_fx_Outer_Inner_unique_ptr(owned), 2), 114);
            let owned = MyShape::new_cpp_owned(MyShape { unit: 2, cpp_peer: Default::default() });
            assert_eq!(ffi::fx_own_shape(MyShape::as_fx_Outer_Shape_unique_ptr(owned)), 23);
            let flat = ffi::fx_Outer_Mid_Deep::new().within_box();
            assert_eq!(ffi::fx_flat(flat.as_ref().get_ref()), 1);
        },
        quote! {
            generate!("fx_add")
            generate!("fx_scaled")
            generate!("fx_depth")
            generate!("fx_flat")
            generate!("fx_Outer_Mid_Deep")
            generate!("fx_inherited")
            generate!("fx_tag")
            generate!("fx_own_inner")
            generate!("fx_own_shape")
            subclass!("fx_Outer::Inner", MyInner)
            subclass!("fx_Outer::Shape", MyShape)
            subclass!("fx_Outer::Mid::Deep", MyDeep)
            subclass!("::fx_Outer::Derived", MyDerived)
            subclass!("fx_ns::Holder::Inner", MyTagged)
            override_inherited!("::fx_Outer::Derived", "inherited")
        },
        None,
        None,
        Some(nested_rust()),
    );
}

/// Each peer's upcast is numbered past its own superclass's members only: `A`
/// declares `As_A`, so its peer's upcast is `As_A1`, and the peer of `A1`,
/// another class, keeps `As_A1` as well.
#[test]
fn test_peer_upcasts_are_numbered_per_peer() {
    let hdr = indoc! {"
        struct A { virtual void As_A() {} virtual ~A() {} };
        struct A1 { virtual ~A1() {} };
        inline bool is_a(const A&) { return true; }
        inline bool is_a1(const A1&) { return true; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let a = RustA::default_rust_owned();
            assert!(ffi::is_a(a.borrow().as_ref()));
            let a1 = RustA1::default_rust_owned();
            assert!(ffi::is_a1(a1.borrow().as_ref()));
        },
        quote! {
            generate!("is_a")
            generate!("is_a1")
            subclass!("A", RustA)
            subclass!("A1", RustA1)
        },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "fn As_A1 (self : & RustACpp)".to_string(),
            "fn As_A1 (self : & RustA1Cpp)".to_string(),
        ])])),
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            #[derive(Default)]
            pub struct RustA;
            impl ffi::A_methods for RustA {}
            #[subclass]
            #[derive(Default)]
            pub struct RustA1;
            impl ffi::A1_methods for RustA1 {}
        }),
    );
}
