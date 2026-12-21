// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! `volatile` in the positions a plain parameter's rules do not reach, and the
//! `using` forms autocxx binds nothing through.

use crate::builder_modifiers::make_cpp20_adder;
use crate::code_checkers::{make_checks, make_error_finder, make_string_finder};
use autocxx_integration_tests::{
    directives_from_lists, run_test, run_test_ex, run_test_expect_fail_with_error,
    run_test_expect_fail_with_error_ex,
};
use indoc::indoc;
use quote::quote;

/// The start of the note for a closure or function pointer signature with a
/// `volatile` pointee.
const VOLATILE_IN_SIGNATURE: &str = "points or refers to something `volatile`";

/// A `std::function` parameter whose own parameter points to `volatile`
/// storage is refused: a closure over a plain pointer would read what C++
/// declared `volatile` with ordinary loads, and C++ does not convert the
/// `std::function` autocxx would make to the one declared.
#[test]
fn test_volatile_pointee_in_std_function_parameter_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <functional>
        void visit_register(std::function<void(volatile int32_t*)> f);
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &["visit_register"],
        &[],
        &format!(
            "This std::function parameter has a signature no Rust closure can be passed as: parameter 1 {VOLATILE_IN_SIGNATURE}"
        ),
    );
}

/// The same for what the `std::function` returns.
#[test]
fn test_volatile_pointee_in_std_function_return_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <functional>
        void find_register(std::function<volatile int32_t*()> f);
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &["find_register"],
        &[],
        &format!(
            "This std::function parameter has a signature no Rust closure can be passed as: its return type {VOLATILE_IN_SIGNATURE}"
        ),
    );
}

/// A `volatile` class pointee has no spelling in the `std::function` autocxx
/// would write, so it is refused too.
#[test]
fn test_volatile_class_pointee_in_std_function_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <functional>
        struct Block { uint32_t a; };
        void visit_block(std::function<void(volatile Block*)> f);
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &["visit_block", "Block"],
        &[],
        &format!(
            "This std::function parameter has a signature no Rust closure can be passed as: parameter 1 {VOLATILE_IN_SIGNATURE}"
        ),
    );
}

/// A function pointer whose parameter points to a `volatile` scalar is
/// refused rather than handed to a closure over a plain pointer.
#[test]
fn test_volatile_pointee_in_function_pointer_parameter_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        void on_register(void (*cb)(volatile int32_t*));
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &["on_register"],
        &[],
        &format!(
            "This function pointer parameter has a signature autocxx cannot carry: parameter 1 {VOLATILE_IN_SIGNATURE}"
        ),
    );
}

/// The same through a typedef of the function pointer and through a
/// reference to `volatile`.
#[test]
fn test_volatile_referent_in_function_pointer_typedef_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        typedef void (*register_cb)(const volatile int32_t&);
        void on_status(register_cb cb);
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &["on_status"],
        &[],
        &format!(
            "This function pointer parameter has a signature autocxx cannot carry: parameter 1 {VOLATILE_IN_SIGNATURE}"
        ),
    );
}

/// The same where an alias hides the `volatile` from the signature.
#[test]
fn test_volatile_pointee_behind_an_alias_in_a_closure_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <functional>
        typedef volatile int32_t vreg;
        void visit_alias(std::function<void(vreg*)> f);
        void on_alias(void (*cb)(vreg*));
    "};
    for (name, expected) in [
        (
            "visit_alias",
            "This std::function parameter has a signature no Rust closure can be passed as: parameter 1",
        ),
        (
            "on_alias",
            "This function pointer parameter has a signature autocxx cannot carry: parameter 1",
        ),
    ] {
        run_test_expect_fail_with_error(
            "",
            hdr,
            quote! {},
            &[name],
            &[],
            &format!("{expected} {VOLATILE_IN_SIGNATURE}"),
        );
    }
}

/// A function pointer whose parameter points to a `volatile` class or to
/// `volatile void` still binds, as a plain function's parameter of that type
/// does: the callback gets a plain pointer, and the function pointer's type is
/// written from C++'s own spelling.
#[test]
fn test_volatile_class_pointee_in_function_pointer_still_binds() {
    let cxx = indoc! {"
        static volatile Block block_storage;
        void on_block(void (*cb)(volatile Block*)) { cb(&block_storage); }
        void on_raw(void (*cb)(volatile void*)) { cb(&block_storage); }
    "};
    let hdr = indoc! {"
        #include <cstdint>
        struct Block { uint32_t a; };
        void on_block(void (*cb)(volatile Block*));
        void on_raw(void (*cb)(volatile void*));
    "};
    let rs = quote! {
        ffi::on_block(|p: *mut ffi::Block| assert!(!p.is_null()));
        ffi::on_raw(|p: *mut autocxx::c_void| assert!(!p.is_null()));
    };
    run_test(cxx, hdr, rs, &["on_block", "on_raw", "Block"], &[]);
}

/// A parameter pointing or referring to a `volatile` class, or pointing to
/// a `volatile` pointer, binds: Rust lends an address and the wrapper casts
/// the qualifier back on before the call, so the overload C++ declared with
/// it is the one called.
#[test]
fn test_pointer_or_reference_to_volatile_class_parameter_binds() {
    let cxx = indoc! {"
        void poke(volatile Regs* r) { r->a = 3; }
        void poke_ref(volatile Regs& r) { r.a = 4; }
        uint32_t peek(const volatile Regs& r) { return r.a; }
        uint32_t pick(const Regs&) { return 1; }
        uint32_t pick(const volatile Regs&) { return 2; }
        void clear_slot(int32_t* volatile* slot) { *slot = nullptr; }
    "};
    let hdr = indoc! {"
        #include <cstdint>
        struct Regs { uint32_t a; };
        void poke(volatile Regs* r);
        void poke_ref(volatile Regs& r);
        uint32_t peek(const volatile Regs& r);
        uint32_t pick(const Regs& r);
        uint32_t pick(const volatile Regs& r);
        void clear_slot(int32_t* volatile* slot);
    "};
    let rs = quote! {
        let mut regs = ffi::Regs { a: 0 };
        unsafe { ffi::poke(&mut regs) };
        assert_eq!(unsafe { ffi::peek(&regs) }, 3);
        unsafe { ffi::poke_ref(std::pin::Pin::new(&mut regs)) };
        assert_eq!(regs.a, 4);
        assert_eq!(ffi::pick(&regs), 1);
        assert_eq!(unsafe { ffi::pick1(&regs) }, 2);
        let mut value = 5i32;
        let mut slot: *mut i32 = &mut value;
        unsafe { ffi::clear_slot(&mut slot) };
        assert!(slot.is_null());
    };
    run_test(
        cxx,
        hdr,
        rs,
        &["poke", "poke_ref", "peek", "pick", "clear_slot"],
        &["Regs"],
    );
}

/// A pointer or reference to a `volatile` class, enum or pointer returned is
/// refused: Rust would hold C++'s `volatile` storage through a type which
/// drops the qualifier. A parameter of the same type binds, being an object
/// Rust lends.
#[test]
fn test_pointer_or_reference_to_volatile_class_return_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Regs { uint32_t a; };
        enum class Mode : uint32_t { Off, On };
        const volatile Regs& status_block();
        volatile Regs& control_block();
        volatile Regs* control_regs();
        volatile Mode* mode_register();
        int32_t* volatile* slot_register();
    "};
    for name in [
        "status_block",
        "control_block",
        "control_regs",
        "mode_register",
        "slot_register",
    ] {
        run_test_expect_fail_with_error(
            "",
            hdr,
            quote! {},
            &[name, "Regs", "Mode"],
            &[],
            &format!(
                "The function {name} returns a pointer or reference to a `volatile` object of class type"
            ),
        );
    }
}

/// A reference returned from a function whose one reference parameter refers
/// to a `volatile` class borrows from that parameter.
#[test]
fn test_reference_returned_beside_volatile_class_reference_binds() {
    let cxx = indoc! {"
        const Tag& tag_of(const volatile Regs&) { static Tag tag{7}; return tag; }
    "};
    let hdr = indoc! {"
        #include <cstdint>
        struct Regs { uint32_t a; };
        struct Tag { uint32_t id; };
        const Tag& tag_of(const volatile Regs& r);
    "};
    let rs = quote! {
        let regs = ffi::Regs { a: 0 };
        assert_eq!(unsafe { ffi::tag_of(&regs) }.id, 7);
    };
    run_test(cxx, hdr, rs, &["tag_of"], &["Regs", "Tag"]);
}

/// A virtual method taking a reference to a `volatile` class cannot be
/// overridden from Rust, as C++ would have to hand Rust that object without
/// its qualifier. The rest of the subclass still binds.
#[test]
fn test_override_of_volatile_class_reference_parameter_is_passed_over() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Regs { uint32_t a; };
        class Device {
        public:
            virtual ~Device() {}
            virtual void touch(volatile Regs&) const {}
            virtual uint32_t id() const { return 1; }
        };
        inline uint32_t id_of(const Device& d) { return d.id(); }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let sub = MyDevice::default_rust_owned();
            assert_eq!(ffi::id_of(sub.borrow().as_ref()), 9);
        },
        quote! {
            generate!("id_of")
            generate_pod!("Regs")
            subclass!("Device", MyDevice)
        },
        None,
        None,
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            #[derive(Default)]
            pub struct MyDevice;
            impl ffi::Device_methods for MyDevice {
                fn id(&self) -> u32 {
                    9
                }
            }
        }),
    );
}

/// A function or constructor taking an rvalue reference to a `volatile`
/// class is refused, a move constructor apart: binding it without the
/// qualifier would call an overload taking `T&&` instead. That overload binds
/// as usual.
#[test]
fn test_rvalue_reference_to_volatile_class_is_refused_beside_its_plain_overload() {
    let cxx = indoc! {"
        uint32_t take(Regs&&) { return 1; }
        uint32_t take(volatile Regs&&) { return 2; }
    "};
    let hdr = indoc! {"
        #include <cstdint>
        struct Regs { uint32_t a; };
        uint32_t take(Regs&& r);
        uint32_t take(volatile Regs&& r);
        struct Sink {
            Sink(Regs&&) : which(1) {}
            Sink(volatile Regs&&) : which(2) {}
            uint32_t which;
        };
    "};
    let rs = quote! {
        assert_eq!(ffi::take(Box::pin(ffi::Regs { a: 0 })), 1);
        let sink = ffi::Sink::new(Box::pin(ffi::Regs { a: 0 })).within_unique_ptr();
        assert_eq!(sink.which(), 1);
    };
    run_test_ex(
        cxx,
        hdr,
        rs,
        quote! {
            generate!("take")
            generate!("Sink")
            generate_pod!("Regs")
        },
        None,
        Some(make_checks(vec![
            make_error_finder("take1"),
            make_string_finder(vec![RVALUE_TO_VOLATILE.to_string()]),
            make_string_finder(vec!["fn new1 (_uhoh".to_string()]),
        ])),
        None,
    );
    run_test_expect_fail_with_error(
        "",
        indoc! {"
            #include <cstdint>
            struct Regs { uint32_t a; };
            uint32_t sink(volatile Regs&& r);
        "},
        quote! {},
        &["sink"],
        &["Regs"],
        RVALUE_TO_VOLATILE,
    );
}

/// The start of the note for an rvalue reference to something `volatile`.
const RVALUE_TO_VOLATILE: &str = "rvalue reference to something `volatile`";

/// A copy constructor taking `const volatile T&` is the one a copy calls,
/// though a constructor template taking `const U&` is a better match for an
/// unqualified source: the wrapper casts the qualifier onto the source.
#[test]
fn test_const_volatile_copy_constructor_beside_a_constructor_template() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Cv {
            Cv() : which(0) {}
            Cv(const volatile Cv&) : which(1) {}
            template <class U> Cv(const U&) : which(2) {}
            uint32_t which;
        };
    "};
    let rs = quote! {
        let cv = ffi::Cv::new().within_unique_ptr();
        moveit! { let copied = autocxx::moveit::new::copy(cv); }
        assert_eq!(copied.which(), 1);
    };
    run_test("", hdr, rs, &["Cv"], &[]);
}

/// A `returns_borrow_from!` directive naming a parameter which refers to a
/// `volatile` class is refused: the bridge receives that parameter as an
/// address, which carries no lifetime.
#[test]
fn test_borrow_from_a_volatile_class_reference_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Regs { uint32_t a; };
        struct Tag { uint32_t id; };
        const Tag& tag_of(const volatile Regs& r);
    "};
    run_test_expect_fail_with_error_ex(
        "",
        hdr,
        quote! {},
        quote! {
            generate!("tag_of")
            generate_pod!("Regs")
            generate_pod!("Tag")
            returns_borrow_from!("tag_of", "r")
        },
        "names the parameter 'r', which refers to something `volatile`",
    );
}

/// A move constructor taking `volatile T&&` is the one a move calls, though a
/// constructor template taking `U&&` is a better match for an unqualified
/// source: the wrapper casts the qualifier onto the source.
#[test]
fn test_volatile_move_constructor_beside_a_constructor_template() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Mv {
            Mv() : which(0) {}
            Mv(volatile Mv&&) : which(1) {}
            template <class U> Mv(U&&) : which(2) {}
            uint32_t which;
        };
        struct MvOnly {
            MvOnly() : which(0) {}
            MvOnly(volatile MvOnly&&) : which(1) {}
            uint32_t which;
        };
    "};
    let rs = quote! {
        let mv = ffi::Mv::new().within_box();
        moveit! { let moved = autocxx::moveit::new::mov(mv); }
        assert_eq!(moved.which(), 1);
        let mv = ffi::MvOnly::new().within_box();
        moveit! { let moved = autocxx::moveit::new::mov(mv); }
        assert_eq!(moved.which(), 1);
    };
    run_test("", hdr, rs, &["Mv", "MvOnly"], &[]);
}

/// A subclass of a class whose constructor takes a reference to a `volatile`
/// class forwards it to that constructor with the qualifier, as the class's
/// own binding passes it, and the subclass's peer can be made through it.
#[test]
fn test_subclass_constructor_forwards_a_volatile_class_reference() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Regs { uint32_t a; };
        class Dev {
        public:
            explicit Dev(volatile Regs& r) : n(r.a) {}
            explicit Dev(Regs&) : n(0) {}
            virtual ~Dev() {}
            virtual uint32_t id() const { return n; }
        private:
            uint32_t n;
        };
        inline uint32_t id_of(const Dev& d) { return d.id(); }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let mut regs = ffi::Regs { a: 5 };
            let dev = unsafe { ffi::Dev::new(std::pin::Pin::new(&mut regs)) }.within_unique_ptr();
            assert_eq!(dev.id(), 5);
            let sub = MyDev::new_rust_owned(MyDev { cpp_peer: Default::default() });
            assert_eq!(ffi::id_of(sub.borrow().as_ref()), 7);
        },
        quote! {
            generate!("id_of")
            generate!("Dev")
            generate_pod!("Regs")
            subclass!("Dev", MyDev)
        },
        None,
        None,
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            #[derive(Default)]
            pub struct MyDev;
            impl ffi::Dev_methods for MyDev {}
            impl CppPeerConstructor<ffi::MyDevCpp> for MyDev {
                fn make_peer(
                    &mut self,
                    peer_holder: CppSubclassRustPeerHolder<Self>,
                ) -> cxx::UniquePtr<ffi::MyDevCpp> {
                    let mut regs = ffi::Regs { a: 7 };
                    unsafe { ffi::MyDevCpp::new(peer_holder, std::pin::Pin::new(&mut regs)) }
                }
            }
        }),
    );
}

/// A constructor taking `const volatile A&` beside a converting constructor
/// template is the one called: the argument is cast to the declared type.
#[test]
fn test_volatile_class_reference_constructor_beside_a_constructor_template() {
    let hdr = indoc! {"
        #include <cstdint>
        struct A { uint32_t x = 0; };
        struct B {
            B(const volatile A&) : v(1) {}
            template <class X> B(const X&) : v(2) {}
            uint32_t v;
            uint32_t get() const { return v; }
        };
    "};
    let rs = quote! {
        let a = ffi::A::new().within_unique_ptr();
        let b = unsafe { ffi::B::new(&a) }.within_unique_ptr();
        assert_eq!(b.get(), 1);
    };
    run_test("", hdr, rs, &["A", "B"], &[]);
}

/// Methods and a free function taking a reference or pointer to a `volatile`
/// class are the ones called beside a template or a sibling without the
/// qualifier: member `const volatile A&` and `volatile A&` beside member
/// templates, member `volatile A&` beside `A&`, and free functions taking
/// `const volatile A&` or `volatile A*` beside function templates, the last
/// two otherwise called by cxx directly.
#[test]
fn test_volatile_class_referent_beside_a_template_or_plain_sibling() {
    let hdr = indoc! {"
        #include <cstdint>
        struct A { uint32_t x = 0; };
        struct C {
            uint32_t f(const volatile A&) const { return 1; }
            template <class X> uint32_t f(const X&) const { return 2; }
            uint32_t g(volatile A&) { return 1; }
            uint32_t g(A&) { return 2; }
            uint32_t h(volatile A&) { return 1; }
            template <class X> uint32_t h(X&) { return 2; }
        };
        inline uint32_t free_f(const volatile A&) { return 1; }
        template <class X> uint32_t free_f(const X&) { return 2; }
        inline uint32_t cp(volatile A*) { return 1; }
        template <class X> uint32_t cp(X*) { return 2; }
    "};
    let rs = quote! {
        let mut a = ffi::A::new().within_unique_ptr();
        let mut c = ffi::C::new().within_unique_ptr();
        assert_eq!(unsafe { c.f(&a) }, 1);
        assert_eq!(unsafe { c.pin_mut().h(a.pin_mut()) }, 1);
        assert_eq!(unsafe { c.pin_mut().g(a.pin_mut()) }, 1);
        assert_eq!(c.pin_mut().g1(a.pin_mut()), 2);
        assert_eq!(unsafe { ffi::free_f(&a) }, 1);
        assert_eq!(unsafe { ffi::cp(a.as_mut_ptr()) }, 1);
    };
    run_test("", hdr, rs, &["A", "C", "free_f", "cp"], &[]);
}

/// A method taking `volatile A&&` beside one taking `A&&` is refused, and the
/// plain one is called.
#[test]
fn test_volatile_class_rvalue_method_beside_its_plain_overload_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        struct A { uint32_t x = 0; };
        struct D {
            uint32_t k(A&&) { return 1; }
            uint32_t k(volatile A&&) { return 2; }
        };
    "};
    let rs = quote! {
        let mut d = ffi::D::new().within_unique_ptr();
        assert_eq!(d.pin_mut().k(ffi::A::new().within_unique_ptr()), 1);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            generate!("A")
            generate!("D")
        },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "fn k1 (_uhoh".to_string(),
            RVALUE_TO_VOLATILE.to_string(),
        ])])),
        None,
    );
}

/// A public data member pointing to a `volatile` scalar is read back as an
/// `autocxx::VolatilePtr`, as a function returning that pointer is, and set
/// from one, as a function taking it is.
#[test]
fn test_pointer_to_volatile_scalar_member_is_a_volatile_handle() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Dev {
            Dev() : reg(nullptr), plain(2) {}
            volatile int32_t* reg;
            uint32_t plain;
        };
    "};
    let rs = quote! {
        let mut dev = ffi::Dev::new().within_unique_ptr();
        let reg: autocxx::VolatilePtr<i32> = dev.reg();
        assert!(reg.is_null());
        let mut value = 5i32;
        unsafe { dev.pin_mut().set_reg(autocxx::VolatilePtr::new(&mut value)) };
        assert_eq!(unsafe { dev.reg().read() }, 5);
        unsafe { dev.reg().write(6) };
        assert_eq!(value, 6);
    };
    run_test("", hdr, rs, &["Dev"], &[]);
}

/// A public data member pointing to a `volatile` class gets no getter, for
/// the reason a function returning that pointer is refused, and keeps its
/// setter, which hands C++ an address as a parameter of that type does.
#[test]
fn test_pointer_to_volatile_class_member_has_a_setter_and_no_getter() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Inner { uint32_t a; };
        struct Outer {
            Outer() : p(nullptr), plain(2) {}
            bool unset() const { return p == nullptr; }
            bool points_to(const Inner* expected) const { return p == expected; }
            volatile Inner* p;
            uint32_t plain;
        };
    "};
    let rs = quote! {
        let mut outer = ffi::Outer::new().within_unique_ptr();
        let mut inner = ffi::Inner::new().within_unique_ptr();
        let inner_ptr: *mut ffi::Inner = unsafe { inner.pin_mut().get_unchecked_mut() };
        unsafe { outer.pin_mut().set_p(inner_ptr) };
        assert!(unsafe { outer.points_to(inner_ptr) });
        unsafe { outer.pin_mut().set_p(std::ptr::null_mut()) };
        assert!(outer.unset());
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            generate!("Outer")
            generate!("Inner")
        },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "fn p (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
            "returns a pointer or reference to a `volatile` object of class type".to_string(),
        ])])),
        None,
    );
}

/// Namespaces in which `using` brings in names declared in `a`.
const NAMESPACE_USING_HDR: &str = indoc! {"
    #include <cstdint>
    namespace a {
        struct T { uint32_t x; };
        inline uint32_t f() { return 1; }
        enum class EC : uint32_t { One, Two };
    }
    namespace b {
        using a::T;
        using a::f;
    }
    namespace d {
        using namespace a;
    }
    namespace e {
        using enum a::EC;
    }
    namespace a2 {
        inline namespace v { struct T2 { uint32_t x; }; }
    }
    namespace b2 {
        using a2::T2;
    }
    enum class GE : uint32_t { First };
    namespace n {
        enum class GE : uint32_t { Wrong };
        using enum ::GE;
    }
"};

/// A name a namespace-scope using-declaration brings in is re-exported from
/// what it names: a type, a function and a type in an inline namespace.
#[test]
fn test_generate_of_a_using_declared_name_reexports_its_target() {
    run_test_ex(
        "",
        NAMESPACE_USING_HDR,
        quote! {
            assert_eq!(ffi::b::f(), 1);
            fn same(t: &ffi::a::T) -> &ffi::b::T {
                t
            }
            fn same_inline(t: &ffi::a2::T2) -> &ffi::b2::T2 {
                t
            }
            let _ = (same, same_inline);
        },
        directives_from_lists(&["b::T", "b::f", "b2::T2"], &[], None),
        make_cpp20_adder(),
        None,
        None,
    );
}

/// A name a using-directive makes visible is re-exported from what lookup
/// finds in the namespace the directive nominates.
#[test]
fn test_generate_through_a_using_directive_reexports_what_lookup_finds() {
    run_test_ex(
        "",
        NAMESPACE_USING_HDR,
        quote! {
            assert_eq!(ffi::d::f(), 1);
            fn same(t: &ffi::a::T) -> &ffi::d::T {
                t
            }
            let _ = same;
        },
        directives_from_lists(&["d::T", "d::f"], &[], None),
        make_cpp20_adder(),
        None,
        None,
    );
}

/// An enumerator a using-enum-declaration brings in is a constant of its
/// enumeration's type.
#[test]
fn test_generate_of_an_enumerator_brought_in_by_using_enum_is_a_constant() {
    run_test_ex(
        "",
        NAMESPACE_USING_HDR,
        quote! {
            assert!(ffi::e::One == ffi::a::EC::One);
        },
        directives_from_lists(&["e::One"], &[], None),
        make_cpp20_adder(),
        None,
        None,
    );
}

/// `using enum ::E;` names the global enumeration, not one of the same name
/// in the enclosing namespace.
#[test]
fn test_using_enum_of_a_globally_qualified_name_names_the_global_enumeration() {
    run_test_ex(
        "",
        NAMESPACE_USING_HDR,
        quote! {
            assert!(ffi::n::First == ffi::GE::First);
        },
        directives_from_lists(&["n::First"], &[], None),
        make_cpp20_adder(),
        None,
        None,
    );
}

/// `using enum` of an alias names the enumeration the alias denotes, through
/// an alias of an alias and from another namespace as well.
#[test]
fn test_using_enum_of_an_alias_names_the_aliased_enumeration() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace al {
            enum class Colour : uint32_t { Red, Green };
            using Hue = Colour;
            typedef Hue Tint;
        }
        namespace other {
            using Shade = al::Colour;
        }
        namespace m1 {
            using enum al::Hue;
        }
        namespace m2 {
            using enum al::Tint;
        }
        namespace m3 {
            using enum other::Shade;
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert!(ffi::m1::Red == ffi::al::Colour::Red);
            assert!(ffi::m2::Green == ffi::al::Colour::Green);
            assert!(ffi::m3::Red == ffi::al::Colour::Red);
        },
        directives_from_lists(&["m1::Red", "m2::Green", "m3::Red"], &[], None),
        make_cpp20_adder(),
        None,
        None,
    );
}

/// `using enum` finds an empty enumeration through an alias, rather than an
/// enumeration of the same name further out, and stops at an alias template
/// whose pattern depends on its parameters in the same way; a specialization
/// of any other alias template names the enumeration the template denotes;
/// an alias of an unnamed enumeration names the alias written, which autocxx
/// cannot bind.
#[test]
fn test_using_enum_of_an_empty_unnamed_or_alias_template_enumeration() {
    let hdr = indoc! {"
        #include <cstdint>
        enum class Wrong : uint32_t { wrong };
        using E = Wrong;
        namespace ne {
            enum class Empty : uint32_t {};
            using E = Empty;
            using enum E;
        }
        namespace n2 {
            enum : uint32_t { value };
            using A = decltype(value);
            using A2 = A;
        }
        namespace n3 {
            using enum n2::A2;
        }
        namespace at {
            enum class E : uint32_t { Value };
        }
        template <class T> using AliasOf = at::E;
        namespace m4 {
            using enum AliasOf<int>;
        }
        template <bool> using Flag = at::E;
        namespace m5 {
            using enum Flag<(1 < 2)>;
        }
        enum class Dep : uint32_t { outer };
        struct Holder {
            enum class E : uint32_t { inner };
        };
        namespace nd {
            template <class T> using Dep = typename T::E;
            using enum Dep<Holder>;
        }
    "};
    for unknown in ["ne::wrong", "nd::outer"] {
        run_test_expect_fail_with_error(
            "",
            hdr,
            quote! {},
            &[unknown],
            &[],
            &format!("DidNotGenerateAnything(\"{unknown}\")"),
        );
    }
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &["n3::value"],
        &[],
        "The 'generate' or 'generate_pod' directive for 'n3::value' did not result in any usable \
         code being generated, because autocxx couldn't generate bindings for it: This item relies \
         on a type not known to autocxx (super::root::n2::A)",
    );
    run_test_ex(
        "",
        hdr,
        quote! {
            assert!(ffi::m4::Value == ffi::at::E::Value);
            assert!(ffi::m5::Value == ffi::at::E::Value);
        },
        directives_from_lists(&["m4::Value", "m5::Value"], &[], None),
        make_cpp20_adder(),
        None,
        None,
    );
}

/// Each public using-declaration in a class which brings nothing into it
/// leaves a note: inherited constructors, an overload set, a data member, a
/// member type, a static member and an overloaded operator. A single member
/// function is still imported.
#[test]
fn test_using_declarations_which_bring_in_nothing_leave_notes() {
    let hdr = indoc! {"
        #include <cstdint>
        struct cu_Base {
            cu_Base() : v(1) {}
            explicit cu_Base(uint32_t x) : v(x) {}
            uint32_t over(uint32_t a) const { return a; }
            uint32_t over(uint32_t a, uint32_t b) const { return a + b; }
            uint32_t get() const { return v; }
            typedef uint32_t value_type;
            static uint32_t make() { return 3; }
            uint32_t operator()(uint32_t a) const { return a; }
            uint32_t operator()(uint32_t a, uint32_t b) const { return a * b; }
        protected:
            uint32_t prot_m = 2;
        private:
            uint32_t v;
        };
        struct cu_Derived : public cu_Base {
            using cu_Base::cu_Base;
            using cu_Base::over;
            using cu_Base::prot_m;
            using cu_Base::value_type;
            using cu_Base::make;
            using cu_Base::get;
            using cu_Base::operator();
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::cu_Derived::new().within_unique_ptr().get(), 1);
        },
        directives_from_lists(&["cu_Derived"], &[], None),
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "fn cu_Base (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
            "This class inherits cu_Base's constructors through a using-declaration".to_string(),
            "fn over (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
            "brings in cu_Base's member functions of this name, and cu_Base declares more than one"
                .to_string(),
            "fn prot_m (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
            "fn value_type (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
            "names a member of cu_Base which is no member function autocxx binds".to_string(),
            "fn make (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
            "names a member of cu_Base which autocxx does not bind on this class. That is so for \
             a static member"
                .to_string(),
            "fn operator_call (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
        ])])),
        None,
    );
}
