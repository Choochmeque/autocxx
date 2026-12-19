// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Virtual functions, abstract classes and what a Rust subclass can override.

use crate::code_checkers::{
    make_checks, make_checks_without_building, make_string_absence_finder, make_string_finder,
};
use autocxx_integration_tests::{
    make_msvc_warning_scope, run_test_ex, run_test_expect_fail_with_errors_ex, CodeChecker,
    CodeCheckerFns, TestError,
};
use indoc::indoc;
use quote::{quote, ToTokens};

/// Insists the generated Rust holds `.0` exactly `.1` times.
struct Occurs(&'static str, usize);

impl CodeCheckerFns for Occurs {
    fn check_rust(&self, rs: syn::File) -> Result<(), TestError> {
        let found = rs.to_token_stream().to_string().matches(self.0).count();
        if found == self.1 {
            Ok(())
        } else {
            Err(TestError::RsCodeExaminationFail(format!(
                "found '{}' {found} times, not {}",
                self.0, self.1
            )))
        }
    }
}

/// A class inheriting a pure virtual function from a class template
/// instantiation, and overriding nothing, is abstract: nothing creates one,
/// and its note says why. One which overrides the function, itself or in a
/// class between, is created as usual: an operator, and an override in one
/// branch of a diamond meeting at the instantiation inherited virtually,
/// included.
#[test]
fn test_pure_virtual_inherited_from_instantiation_is_abstract() {
    let hdr = indoc! {"
        #include <cstdint>
        template <class T> struct PvBase {
            virtual ~PvBase() {}
            virtual void take(T) = 0;
        };
        struct PvLeft : PvBase<int32_t> {
            PvLeft() {}
            int32_t own() const { return 1; }
        };
        struct PvDone : PvBase<int32_t> {
            PvDone() {}
            void take(int32_t) override {}
            int32_t own() const { return 2; }
        };
        struct PvLater : PvLeft {
            PvLater() {}
            void take(int32_t) override {}
            int32_t later() const { return 3; }
        };
        struct PvLeaf : PvDone {
            PvLeaf() {}
            int32_t leaf() const { return 4; }
        };
        template <class T> struct PvCall {
            virtual ~PvCall() {}
            virtual T operator()(T) = 0;
        };
        struct PvCalled : PvCall<int32_t> {
            PvCalled() {}
            int32_t operator()(int32_t x) override { return x; }
            int32_t called() const { return 5; }
        };
        struct PvSharedLeft : virtual PvBase<int32_t> {
            void take(int32_t) override {}
        };
        struct PvSharedRight : virtual PvBase<int32_t> {};
        struct PvShared : PvSharedLeft, PvSharedRight {
            PvShared() {}
            int32_t shared() const { return 6; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::PvDone::new().within_unique_ptr().own(), 2);
            assert_eq!(ffi::PvLater::new().within_unique_ptr().later(), 3);
            assert_eq!(ffi::PvLeaf::new().within_unique_ptr().leaf(), 4);
            assert_eq!(ffi::PvCalled::new().within_unique_ptr().called(), 5);
            assert_eq!(ffi::PvShared::new().within_unique_ptr().shared(), 6);
        },
        quote! {
            generate!("PvLeft")
            generate!("PvDone")
            generate!("PvLater")
            generate!("PvLeaf")
            generate!("PvCalled")
            generate!("PvSharedLeft")
            generate!("PvSharedRight")
            generate!("PvShared")
        },
        // cl reports `C4250: 'PvShared': inherits 'PvSharedLeft::take' via
        // dominance`, which is the override through a shared base this test
        // asserts settles the pure virtual.
        make_msvc_warning_scope(&[4250]),
        Some(make_checks(vec![make_string_finder(vec![
            "It inherits the pure virtual function `take` from `PvBase<int>`".to_string(),
        ])])),
        None,
    );
}

/// A class with virtual functions and no virtual destructor is noted where
/// Rust may come to own an object of a derived class through it: a derived
/// class has an upcast to it, or a function hands one out in a `UniquePtr`.
/// One with a virtual destructor is not.
///
/// Not built: clang and g++ both warn on the `delete` cxx's `UniquePtr` glue
/// instantiates for such a class, which is what the note explains.
#[test]
fn test_polymorphic_class_without_virtual_destructor_is_noted() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <memory>
        struct NvBase {
            virtual int32_t f() const { return 1; }
        };
        struct NvDerived : NvBase {
            int32_t f() const override { return 2; }
        };
        struct NvOwned {
            virtual int32_t g() const { return 3; }
        };
        inline std::unique_ptr<NvOwned> nv_make() { return std::make_unique<NvOwned>(); }
        struct NvSafe {
            virtual ~NvSafe() {}
            virtual int32_t h() const { return 4; }
        };
        struct NvSafeDerived : NvSafe {};
    "};
    run_test_ex(
        "",
        hdr,
        quote! {},
        quote! {
            generate!("NvBase")
            generate!("NvDerived")
            generate!("nv_make")
            generate!("NvSafe")
            generate!("NvSafeDerived")
        },
        None,
        Some(make_checks_without_building(vec![
            make_string_finder(vec![
                "dropping a `UniquePtr<NvBase>` which holds an object".to_string(),
                "dropping a `UniquePtr<NvOwned>` which holds an object".to_string(),
            ]),
            make_string_absence_finder(vec![
                "`UniquePtr<NvSafe>` which holds".to_string(),
                "`UniquePtr<NvDerived>` which holds".to_string(),
            ]),
        ])),
        None,
    );
}

/// A subclass of a class which declares one overload of an inherited pure
/// virtual, hiding the other from C++ name lookup, is refused for the hiding.
#[test]
fn test_subclass_refused_for_pure_virtual_hidden_by_overload() {
    let hdr = indoc! {"
        #include <cstdint>
        struct HdBase {
            virtual ~HdBase() {}
            virtual void f(int32_t) = 0;
            virtual void f(double) = 0;
        };
        struct HdMid : HdBase {
            void f(int32_t) override {}
        };
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! {
            generate!("HdBase")
            generate!("HdMid")
            subclass!("HdMid", HdSub)
        },
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            #[derive(Default)]
            pub struct HdSub;
            impl ffi::HdMid_methods for HdSub {}
        }),
        &[
            "SubclassCannotOverridePureVirtual",
            "It is declared by HdBase, a base of the superclass, and C++ name lookup in the superclass does not find it: the member of that name HdMid declares hides it.",
        ],
    );
}

/// A class reaching a base through two paths which meet at a virtual base
/// holds one subobject of it, as abstractness already counted, so the base's
/// members are bound on the class.
#[test]
fn test_member_of_shared_virtual_base_is_bound_on_diamond() {
    let hdr = indoc! {"
        #include <cstdint>
        struct DmTop {
            virtual ~DmTop() {}
            virtual int32_t v() const { return 7; }
            int32_t x = 1;
        };
        struct DmLeft : virtual DmTop { int32_t l = 2; };
        struct DmRight : virtual DmTop { int32_t r = 3; };
        struct DmBottom : DmLeft, DmRight { int32_t d = 4; };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::DmBottom::new().within_unique_ptr().v(), 7);
        },
        quote! {
            generate!("DmTop")
            generate!("DmLeft")
            generate!("DmRight")
            generate!("DmBottom")
        },
        None,
        None,
        None,
    );
}

/// The trait a Rust subclass implements says which virtual methods it has no
/// items for because none may be overridden: one declared `final`, here or in
/// a base, and an operator.
#[test]
fn test_subclass_trait_notes_virtuals_it_cannot_override() {
    let hdr = indoc! {"
        #include <cstdint>
        struct FnBase {
            virtual ~FnBase() {}
            virtual int32_t a() const { return 1; }
            virtual int32_t b() const final { return 2; }
            virtual bool operator==(const FnBase&) const { return true; }
            virtual int32_t operator()(int32_t x) const { return x; }
            virtual operator int32_t() const { return 5; }
        };
        struct FnMid : FnBase {
            int32_t a() const override final { return 3; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::FnMid::new().within_unique_ptr().b(), 2);
        },
        quote! {
            generate!("FnBase")
            generate!("FnMid")
            subclass!("FnBase", FnSubBase)
            subclass!("FnMid", FnSubMid)
        },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "Virtual methods of `FnBase` which a Rust subclass cannot override".to_string(),
            "* `b`: This method is declared final".to_string(),
            "autocxx does not let a Rust subclass override a comparison operator".to_string(),
            "autocxx does not let a Rust subclass override a call operator".to_string(),
            "autocxx does not let a Rust subclass override a conversion operator".to_string(),
            "Virtual methods of `FnMid` which a Rust subclass cannot override".to_string(),
            "* `a`: This method is declared final".to_string(),
            "* `b`: It is declared by FnBase, a base of the superclass, as final".to_string(),
        ])])),
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            #[derive(Default)]
            pub struct FnSubBase;
            impl ffi::FnBase_methods for FnSubBase {}
            #[subclass]
            #[derive(Default)]
            pub struct FnSubMid;
            impl ffi::FnMid_methods for FnSubMid {}
        }),
    );
}

/// The trait a Rust subclass implements says which virtual methods the
/// superclass inherits from a class template instantiation, which it has no
/// items for.
#[test]
fn test_subclass_trait_notes_virtuals_of_instantiation_base() {
    let hdr = indoc! {"
        #include <cstdint>
        template <class T> struct TvBase {
            virtual ~TvBase() {}
            virtual int32_t get(T) const { return 1; }
        };
        struct TvDerived : TvBase<int32_t> {
            TvDerived() {}
            int32_t own() const { return 2; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::TvDerived::new().within_unique_ptr().own(), 2);
        },
        quote! {
            generate!("TvDerived")
            subclass!("TvDerived", TvSub)
        },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "* `get`: It is declared by TvBase<int>, a class template instantiation the superclass inherits from".to_string(),
        ])])),
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            #[derive(Default)]
            pub struct TvSub;
            impl ffi::TvDerived_methods for TvSub {}
        }),
    );
}

/// `override_inherited!` naming a virtual method inherited from a class
/// template instantiation is refused saying so.
#[test]
fn test_override_inherited_of_instantiation_virtual_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        template <class T> struct OtBase {
            virtual ~OtBase() {}
            virtual int32_t get(T) const { return 1; }
        };
        struct OtDerived : OtBase<int32_t> {
            OtDerived() {}
        };
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! {
            generate!("OtDerived")
            subclass!("OtDerived", OtSub)
            override_inherited!("OtDerived", "get")
        },
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            #[derive(Default)]
            pub struct OtSub;
            impl ffi::OtDerived_methods for OtSub {}
        }),
        &[
            "OverrideOfInstantiationVirtual",
            "It is declared by OtBase<int>, a class template instantiation the superclass inherits from",
        ],
    );
}

/// A subclass of a class left abstract by a pure virtual of a class template
/// instantiation among its bases is refused, saying so.
#[test]
fn test_subclass_of_class_abstract_through_instantiation_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        template <class T> struct PaBase {
            virtual ~PaBase() {}
            virtual void take(T) = 0;
        };
        struct PaDerived : PaBase<int32_t> {
            PaDerived() {}
        };
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! {
            generate!("PaDerived")
            subclass!("PaDerived", PaSub)
        },
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            #[derive(Default)]
            pub struct PaSub;
            impl ffi::PaDerived_methods for PaSub {}
        }),
        &[
            "SubclassCannotOverridePureVirtual",
            "It is declared by PaBase<int>, a class template instantiation the superclass inherits from",
        ],
    );
}

/// A class holding two subobjects of a base, reached through two paths with
/// no virtual base between or through one virtual and one non-virtual path,
/// inherits none of its members, and says why.
#[test]
fn test_member_of_base_reached_twice_is_noted() {
    let hdr = indoc! {"
        #include <cstdint>
        struct TwTop {
            int32_t v() const { return 7; }
        };
        struct TwLeft : TwTop { int32_t l = 2; };
        struct TwRight : TwTop { int32_t r = 3; };
        struct TwBottom : TwLeft, TwRight { int32_t d = 4; };
        struct TwShared : virtual TwTop { int32_t s = 5; };
        struct TwMixed : TwShared, TwLeft { int32_t m = 6; };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let bottom = ffi::TwBottom::new().within_unique_ptr();
            let left: &ffi::TwLeft = bottom.as_ref().expect("bottom").as_ref();
            let top: &ffi::TwTop = left.as_ref();
            assert_eq!(top.v(), 7);
        },
        quote! {
            generate!("TwTop")
            generate!("TwLeft")
            generate!("TwRight")
            generate!("TwBottom")
            generate!("TwShared")
            generate!("TwMixed")
        },
        None,
        Some(make_checks(vec![Box::new(Occurs(
            "The class holds more than one TwTop base subobject, reached through different paths",
            2,
        )) as CodeChecker])),
        None,
    );
}

/// The note the MSVC compiler's implicit copy and move constructors leave on a
/// class holding `VhTop` both as a virtual base and as a base subobject of its
/// own.
const HELD_TWICE_NOTE: &str =
    "the class holds `VhTop` both as a virtual base and as a base subobject of its own";

/// A class holding a base both as a virtual base and as a base subobject of
/// its own. The MSVC compiler rejects the copy and move constructors it writes
/// for one (C2594), so there the class has none and says why, and is still
/// built and used in place; elsewhere it is copied and moved. A class deriving
/// from one and a class holding one follow it.
#[test]
fn test_virtual_base_held_twice_is_copied_where_the_compiler_allows() {
    let hdr = indoc! {"
        #include <cstdint>
        struct VhTop { int32_t v = 1; };
        struct VhShared : virtual VhTop { int32_t s = 2; };
        struct VhLeft : VhTop { int32_t l = 3; };
        struct VhMixed : VhShared, VhLeft {
            int32_t m_value() const { return m; }
            int32_t m = 4;
        };
        struct VhDerived : VhMixed {
            int32_t d_value() const { return d + m_value(); }
            int32_t d = 5;
        };
        struct VhHolder {
            int32_t h_value() const { return held.m_value(); }
            VhMixed held;
        };
    "};
    let rs = quote! {
        let mixed = ffi::VhMixed::new().within_unique_ptr();
        assert_eq!(mixed.m_value(), 4);
        let derived = ffi::VhDerived::new().within_unique_ptr();
        assert_eq!(derived.d_value(), 9);
        let holder = ffi::VhHolder::new().within_unique_ptr();
        assert_eq!(holder.h_value(), 4);
        #[cfg(not(target_env = "msvc"))]
        {
            static_assertions::assert_impl_all!(ffi::VhMixed: cxx::vector::VectorElement);
            moveit! { let copied = autocxx::moveit::new::copy(&*mixed); }
            moveit! { let moved = autocxx::moveit::new::mov(copied); }
            assert_eq!(moved.m_value(), 4);
            moveit! { let copied = autocxx::moveit::new::copy(&*derived); }
            moveit! { let moved = autocxx::moveit::new::mov(copied); }
            assert_eq!(moved.d_value(), 9);
            moveit! { let copied = autocxx::moveit::new::copy(&*holder); }
            moveit! { let moved = autocxx::moveit::new::mov(copied); }
            assert_eq!(moved.h_value(), 4);
        }
        #[cfg(target_env = "msvc")]
        {
            static_assertions::assert_not_impl_any!(
                ffi::VhMixed: autocxx::moveit::CopyNew,
                autocxx::moveit::MoveNew,
                cxx::vector::VectorElement
            );
            static_assertions::assert_not_impl_any!(
                ffi::VhDerived: autocxx::moveit::CopyNew,
                autocxx::moveit::MoveNew
            );
            static_assertions::assert_not_impl_any!(
                ffi::VhHolder: autocxx::moveit::CopyNew,
                autocxx::moveit::MoveNew
            );
        }
    };
    // The copy and move constructors of `VhMixed` and `VhDerived`, each noted
    // on the struct and in the bridge. `VhHolder`'s say its field has none.
    let notes = if cfg!(target_env = "msvc") { 8 } else { 0 };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            generate!("VhTop")
            generate!("VhShared")
            generate!("VhLeft")
            generate!("VhMixed")
            generate!("VhDerived")
            generate!("VhHolder")
        },
        None,
        Some(Box::new(Occurs(HELD_TWICE_NOTE, notes))),
        None,
    );
}

/// Copy and move constructors such a class writes out are bound on every
/// target: the MSVC compiler rejects only the ones it writes itself.
#[test]
fn test_virtual_base_held_twice_with_written_copies() {
    let hdr = indoc! {"
        #include <cstdint>
        struct VwTop { int32_t v = 1; };
        struct VwShared : virtual VwTop { int32_t s = 2; };
        struct VwLeft : VwTop { int32_t l = 3; };
        struct VwWritten : VwShared, VwLeft {
            VwWritten() {}
            VwWritten(const VwWritten& other)
                : VwTop(static_cast<const VwShared&>(other)), VwShared(other), VwLeft(other),
                  w(other.w) {}
            VwWritten(VwWritten&& other)
                : VwTop(static_cast<VwShared&&>(other)), VwShared(static_cast<VwShared&&>(other)),
                  VwLeft(static_cast<VwLeft&&>(other)), w(other.w) {}
            int32_t w_value() const { return w; }
            int32_t w = 4;
        };
    "};
    let rs = quote! {
        static_assertions::assert_impl_all!(
            ffi::VwWritten: autocxx::moveit::CopyNew,
            autocxx::moveit::MoveNew
        );
        let written = ffi::VwWritten::new().within_unique_ptr();
        moveit! { let copied = autocxx::moveit::new::copy(&*written); }
        moveit! { let moved = autocxx::moveit::new::mov(copied); }
        assert_eq!(moved.w_value(), 4);
    };
    run_test_ex(
        "",
        hdr,
        rs,
        quote! {
            generate!("VwTop")
            generate!("VwShared")
            generate!("VwLeft")
            generate!("VwWritten")
        },
        None,
        Some(make_string_absence_finder(vec![
            "both as a virtual base and as a base subobject of its own".into(),
        ])),
        None,
    );
}

/// A class redeclaring pure a pure virtual it inherits from a class template
/// instantiation can be subclassed: the override settles both.
#[test]
fn test_subclass_of_class_redeclaring_instantiation_pure_virtual() {
    let hdr = indoc! {"
        #include <cstdint>
        template <class T> struct RpBase {
            virtual ~RpBase() {}
            virtual int32_t take(T) const = 0;
        };
        struct RpAgain : RpBase<int32_t> {
            RpAgain() {}
            int32_t take(int32_t) const override = 0;
        };
        inline int32_t rp_call(const RpAgain& a) { return a.take(3); }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let sub = RpSub::default_rust_owned();
            assert_eq!(ffi::rp_call(sub.borrow().as_ref()), 4);
        },
        quote! {
            generate!("RpAgain")
            generate!("rp_call")
            subclass!("RpAgain", RpSub)
        },
        None,
        None,
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            #[derive(Default)]
            pub struct RpSub;
            impl ffi::RpAgain_methods for RpSub {
                fn take(&self, x: i32) -> i32 {
                    x + 1
                }
            }
        }),
    );
}

/// A pure virtual inherited from a class template instantiation is settled
/// only by a function which overrides it: one of the same name, constness and
/// number of parameters but other parameter types leaves the class abstract.
/// Two overloads overridden and an override declared private are told apart
/// the same way. A base which is an instantiation of a partial
/// specialization, whose members are not read, leaves a class abstract or
/// not as C++ takes it to be.
#[test]
fn test_instantiation_pure_virtual_settled_only_by_its_override() {
    let hdr = indoc! {"
        #include <cstdint>
        template <class T> struct OpBase {
            virtual ~OpBase() {}
            virtual void take(T) = 0;
        };
        struct OpWrong : OpBase<int32_t> {
            OpWrong() {}
            using OpBase<int32_t>::take;
            virtual void take(double) {}
            int32_t own() const { return 1; }
        };
        template <class T> struct OpTwo {
            virtual ~OpTwo() {}
            virtual void take(T) = 0;
            virtual void take(double) = 0;
        };
        struct OpBoth : OpTwo<int32_t> {
            OpBoth() {}
            void take(int32_t) override {}
            void take(double) override {}
            int32_t own() const { return 2; }
        };
        struct OpPrivate : OpBase<int32_t> {
            OpPrivate() {}
            int32_t own() const { return 3; }
        private:
            void take(int32_t) override {}
        };
        template <class T> struct OpPartial {};
        template <class T> struct OpPartial<T*> {
            virtual ~OpPartial() {}
            virtual void take(T*) = 0;
        };
        struct OpPartialLeft : OpPartial<int32_t*> {
            OpPartialLeft() {}
            int32_t own() const { return 4; }
        };
        template <class T> struct OpPlain {};
        template <class T> struct OpPlain<T*> {
            int32_t held = 5;
        };
        struct OpPlainPartial : OpPlain<int32_t*> {
            OpPlainPartial() {}
            int32_t own() const { return held; }
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::OpBoth::new().within_unique_ptr().own(), 2);
            assert_eq!(ffi::OpPrivate::new().within_unique_ptr().own(), 3);
            assert_eq!(ffi::OpPlainPartial::new().within_unique_ptr().own(), 5);
        },
        quote! {
            generate!("OpWrong")
            generate!("OpBoth")
            generate!("OpPrivate")
            generate!("OpPartialLeft")
            generate!("OpPlainPartial")
        },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "It inherits the pure virtual function `take` from `OpBase<int>`".to_string(),
            "it does not read the members of `OpPartial<int *>`".to_string(),
        ])])),
        None,
    );
}

/// A subclass of a class C++ takes to be abstract through a base whose
/// members autocxx does not read is refused, naming that base.
#[test]
fn test_subclass_of_class_abstract_through_unread_base_is_refused() {
    let hdr = indoc! {"
        #include <cstdint>
        template <class T> struct UrBase {};
        template <class T> struct UrBase<T*> {
            virtual ~UrBase() {}
            virtual void take(T*) = 0;
        };
        struct UrDerived : UrBase<int32_t*> {
            UrDerived() {}
        };
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! {
            generate!("UrDerived")
            subclass!("UrDerived", UrSub)
        },
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            #[derive(Default)]
            pub struct UrSub;
            impl ffi::UrDerived_methods for UrSub {}
        }),
        &[
            "SubclassOfClassAbstractThroughUnreadBases",
            "C++ takes its superclass UrDerived to be abstract through `UrBase<int *>`",
        ],
    );
}

/// A virtual destructor a class template instantiation among the bases
/// declares makes the class's destructor virtual, and virtual functions it
/// declares make the class polymorphic: the first class is not noted, the
/// second is.
///
/// Not built, as for the note's own test.
#[test]
fn test_destructor_and_virtuals_of_instantiation_base_are_seen() {
    let hdr = indoc! {"
        #include <cstdint>
        template <class T> struct VdBase {
            virtual ~VdBase() {}
            virtual T f() const { return T(); }
        };
        struct VdMid : VdBase<int32_t> {
            virtual int32_t g() const { return 1; }
        };
        struct VdLeaf : VdMid {};
        template <class T> struct VnBase {
            virtual T f() const { return T(); }
        };
        struct VnMid : VnBase<int32_t> {
            int32_t g() const { return 2; }
        };
        struct VnLeaf : VnMid {};
    "};
    run_test_ex(
        "",
        hdr,
        quote! {},
        quote! {
            generate!("VdMid")
            generate!("VdLeaf")
            generate!("VnMid")
            generate!("VnLeaf")
        },
        None,
        Some(make_checks_without_building(vec![
            make_string_finder(vec![
                "dropping a `UniquePtr<VnMid>` which holds an object".to_string()
            ]),
            make_string_absence_finder(vec!["`UniquePtr<VdMid>` which holds".to_string()]),
        ])),
        None,
    );
}

/// Where a base is a class template specialization whose members autocxx does
/// not read, the note says the destructor may be virtual through it rather
/// than that none was found.
///
/// Not built, as for the note's own test.
#[test]
fn test_destructor_behind_explicit_specialization_is_not_claimed() {
    let hdr = indoc! {"
        #include <cstdint>
        template <class T> struct VxBase {};
        template <> struct VxBase<int32_t> {
            virtual ~VxBase() {}
        };
        struct VxMid : VxBase<int32_t> {
            virtual int32_t g() const { return 1; }
        };
        struct VxLeaf : VxMid {};
    "};
    run_test_ex(
        "",
        hdr,
        quote! {},
        quote! {
            generate!("VxMid")
            generate!("VxLeaf")
        },
        None,
        Some(make_checks_without_building(vec![
            make_string_finder(vec![
                "whether its destructor is virtual depends on `VxBase<int>`".to_string(),
            ]),
            make_string_absence_finder(vec!["no virtual destructor was found for it".to_string()]),
        ])),
        None,
    );
}

/// A class whose base is named through a typedef declared before that base
/// was defined, and which autocxx meets before the base because a namespace
/// opened earlier holds it, takes the pure virtuals the base inherits: one
/// overriding none is abstract, so C++ is never asked to create one, and one
/// overriding them is created.
#[test]
fn test_pure_virtual_through_base_named_by_earlier_typedef() {
    let hdr = indoc! {"
        #include <cstdint>
        struct TdMid;
        typedef TdMid TdAlias;
        namespace td {
            struct TdEarly {};
        }
        struct TdTop {
            virtual ~TdTop() {}
            virtual void take(int32_t) = 0;
        };
        struct TdMid : TdTop {};
        namespace td {
            struct TdLeaf : ::TdAlias {
                TdLeaf() {}
                int32_t own() const { return 1; }
            };
            struct TdDone : ::TdAlias {
                TdDone() {}
                void take(int32_t) override {}
                int32_t own() const { return 2; }
            };
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::td::TdDone::new().within_unique_ptr().own(), 2);
        },
        quote! {
            generate!("td::TdLeaf")
            generate!("td::TdDone")
            generate!("TdMid")
        },
        None,
        None,
        None,
    );
}
