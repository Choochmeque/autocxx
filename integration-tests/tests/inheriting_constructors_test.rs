// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The constructors `using Base::Base;` gives a class.

use crate::builder_modifiers::make_cpp17_adder;
use crate::code_checkers::{make_checks, make_string_absence_finder, make_string_finder};
use autocxx_integration_tests::{directives_from_lists, run_test, run_test_ex};
use indoc::indoc;
use quote::quote;

/// A base whose constructors the classes below inherit.
const BASE_HDR: &str = indoc! {"
    #include <cstdint>
    struct ic_B {
        ic_B() : v(0) {}
        explicit ic_B(uint32_t a) : v(a) {}
        ic_B(uint32_t a, uint32_t b) : v(a + b) {}
        ic_B(const ic_B& other) : v(other.v + 1000) {}
        uint32_t get() const { return v; }
        uint32_t v;
    };
"};

/// Each public constructor of the base other than its default, copy and move
/// constructors, called with every argument; a defaulted one included. A
/// private using-declaration inherits them all the same, as C++ ignores its
/// access.
#[test]
fn test_inheriting_constructors_binds_each_but_default_copy_and_move() {
    let hdr = format!(
        "{BASE_HDR}{}",
        indoc! {"
            struct ic_D : public ic_B {
                using ic_B::ic_B;
            };
            struct ic_Def {
                explicit ic_Def(uint32_t a, uint32_t b = 5) : v(a * b) {}
                uint32_t v;
            };
            class ic_Priv : public ic_Def {
                using ic_Def::ic_Def;
            public:
                uint32_t get() const { return v; }
            };
        "}
    );
    run_test_ex(
        "",
        &hdr,
        quote! {
            assert_eq!(ffi::ic_D::new().within_unique_ptr().get(), 0);
            assert_eq!(ffi::ic_D::new1(7).within_unique_ptr().get(), 7);
            assert_eq!(ffi::ic_D::new2(3, 4).within_unique_ptr().get(), 7);
            assert_eq!(ffi::ic_Priv::new(3, 2).within_unique_ptr().get(), 6);
        },
        directives_from_lists(&["ic_D", "ic_Priv"], &[], None),
        None,
        Some(make_checks(vec![make_string_absence_finder(vec![
            "ic_D_synthetic_inherited_ctor3".to_string(),
            "ic_Priv_synthetic_inherited_ctor2".to_string(),
        ])])),
        None,
    );
}

/// A constructor the class declares with the same parameters hides the one it
/// would inherit, and two bases inheriting one taking as many arguments may
/// make a call ambiguous; the rest are inherited. One C++ inherits as deleted
/// counts all the same.
///
/// Two using-declarations inheriting constructors of one signature are
/// well-formed from C++17 (P0136R1): clang and GCC apply that to C++14 as well,
/// MSVC keeps C++14's rule and rejects the class, so this compiles as C++17.
#[test]
fn test_inheriting_constructors_leaves_out_hidden_and_ambiguous_ones() {
    let hdr = format!(
        "{BASE_HDR}{}",
        indoc! {"
            struct ic_Hide : public ic_B {
                using ic_B::ic_B;
                explicit ic_Hide(uint32_t a) : ic_B(a * 10) {}
            };
            struct ic_L {
                ic_L() : l(0) {}
                explicit ic_L(uint32_t a) : l(a) {}
                ic_L(uint32_t a, bool) : l(a + 100) {}
                uint32_t l;
            };
            struct ic_R {
                ic_R() : r(0) {}
                explicit ic_R(uint32_t a) : r(a) {}
                uint32_t r;
            };
            struct ic_Two : public ic_L, public ic_R {
                using ic_L::ic_L;
                using ic_R::ic_R;
                uint32_t sum() const { return l + r; }
            };
            struct ic_ND {
                explicit ic_ND(uint32_t a) : n(a) {}
                uint32_t n;
            };
            struct ic_Mix : public ic_B, public ic_ND {
                using ic_B::ic_B;
                using ic_ND::ic_ND;
                ic_Mix() : ic_ND(0) {}
            };
        "}
    );
    run_test_ex(
        "",
        &hdr,
        quote! {
            assert_eq!(ffi::ic_Hide::new(3).within_unique_ptr().get(), 30);
            assert_eq!(ffi::ic_Hide::new1(1, 2).within_unique_ptr().get(), 3);
            assert_eq!(ffi::ic_Two::new().within_unique_ptr().sum(), 0);
            assert_eq!(ffi::ic_Two::new1(5, true).within_unique_ptr().sum(), 105);
        },
        directives_from_lists(&["ic_Hide", "ic_Two", "ic_Mix"], &[], None),
        make_cpp17_adder(),
        Some(make_checks(vec![
            make_string_finder(vec![
                "fn ic_R (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
                "This class inherits ic_R's constructors through a using-declaration, and \
                 autocxx binds none of them: each constructor it would inherit takes as many \
                 arguments as a constructor this class declares or another using-declaration in \
                 it inherits"
                    .to_string(),
            ]),
            make_string_finder(vec![
                "fn ic_ND (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
                "This class inherits ic_ND's constructors through a using-declaration, and \
                 autocxx binds none of them: each constructor it would inherit takes as many"
                    .to_string(),
            ]),
            make_string_absence_finder(vec![
                "ic_Hide_synthetic_inherited_ctor2".to_string(),
                "ic_Two_synthetic_inherited_ctor2".to_string(),
                "ic_Mix_synthetic_inherited_ctor".to_string(),
            ]),
        ])),
        None,
    );
}

/// A const or class-typed member with a default member initializer leaves
/// the rest of the class initializable as C++ needs, so the constructors are
/// inherited.
#[test]
fn test_inheriting_constructors_beside_initialized_members() {
    let hdr = format!(
        "{BASE_HDR}{}",
        indoc! {"
            struct ic_NoDef {
                explicit ic_NoDef(uint32_t a) : a(a) {}
                uint32_t a;
            };
            struct ic_Init : public ic_B {
                using ic_B::ic_B;
                const uint32_t c = 4;
                ic_NoDef m{2};
                uint32_t sum() const { return get() + c + m.a; }
            };
        "}
    );
    run_test(
        "",
        &hdr,
        quote! {
            assert_eq!(ffi::ic_Init::new1(7).within_unique_ptr().sum(), 13);
        },
        &["ic_Init"],
        &[],
    );
}

/// A class inherits nothing, and a public using-declaration says why, where
/// the base offers no constructor C++ lets it inherit, or where the rest of
/// the class cannot be initialized as its defaulted default constructor
/// would: a const member or one of a class without a default constructor,
/// either without a default member initializer.
#[test]
fn test_inheriting_constructors_which_bind_nothing_leave_notes() {
    let hdr = format!(
        "{BASE_HDR}{}",
        indoc! {"
            struct ic_P {
                ic_P() : v(0) {}
                uint32_t get() const { return v; }
            protected:
                explicit ic_P(uint32_t a) : v(a) {}
            private:
                uint32_t v;
            };
            struct ic_Prot : public ic_P {
                using ic_P::ic_P;
            };
            struct ic_Only {
                ic_Only() {}
            };
            struct ic_DefOnly : public ic_Only {
                using ic_Only::ic_Only;
            };
            struct ic_Const : public ic_B {
                using ic_B::ic_B;
                explicit ic_Const(bool) : c(1) {}
                const uint32_t c;
            };
            struct ic_NoDef {
                explicit ic_NoDef(uint32_t a) : a(a) {}
                uint32_t a;
            };
            struct ic_Member : public ic_B {
                using ic_B::ic_B;
                ic_NoDef m;
            };
        "}
    );
    run_test_ex(
        "",
        &hdr,
        quote! {
            assert_eq!(ffi::ic_Prot::new().within_unique_ptr().get(), 0);
            let _ = ffi::ic_DefOnly::new().within_unique_ptr();
        },
        directives_from_lists(
            &["ic_Prot", "ic_DefOnly", "ic_Const", "ic_Member"],
            &[],
            None,
        ),
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "fn ic_P (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
                "ic_P has no public constructor taking arguments other than a copy or move \
                 constructor, and autocxx inherits no other"
                    .to_string(),
                "fn ic_Only (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
                "ic_Only has no public constructor taking arguments".to_string(),
                "fn ic_B (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
                "C++ initializes the rest of the class as its defaulted default constructor \
                 would, and autocxx could not establish that it can"
                    .to_string(),
            ]),
            make_string_absence_finder(vec![
                "ic_Prot_synthetic_inherited_ctor".to_string(),
                "ic_Const_synthetic_inherited_ctor".to_string(),
                "ic_Member_synthetic_inherited_ctor".to_string(),
            ]),
        ])),
        None,
    );
}

/// An abstract class cannot be constructed, so it gets no inherited
/// constructor; a `subclass!` of it gets each, as it gets the class's own.
#[test]
fn test_inheriting_constructors_of_an_abstract_class_serve_its_subclass() {
    let hdr = indoc! {"
        #include <cstdint>
        struct ic_VB {
            explicit ic_VB(uint32_t a) : v(a) {}
            virtual ~ic_VB() {}
            uint32_t v;
        };
        struct ic_Abs : public ic_VB {
            using ic_VB::ic_VB;
            virtual uint32_t f() const = 0;
            uint32_t base() const { return v; }
        };
        inline uint32_t ic_call(const ic_Abs& a) { return a.base() + a.f(); }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let sub = MySub::new_rust_owned(MySub { cpp_peer: Default::default() });
            let sub = sub.borrow();
            let abs: &ffi::ic_Abs = sub.as_ref();
            assert_eq!(ffi::ic_call(abs), 8);
        },
        quote! {
            generate!("ic_Abs")
            generate!("ic_call")
            subclass!("ic_Abs", MySub)
        },
        None,
        Some(make_checks(vec![make_string_absence_finder(vec![
            "ic_Abs_synthetic_inherited_ctor".to_string(),
        ])])),
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            #[derive(Default)]
            pub struct MySub;
            impl ffi::ic_Abs_methods for MySub {
                fn f(&self) -> u32 {
                    1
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

/// A POD class inherits constructors as any other does.
#[test]
fn test_inheriting_constructors_of_a_pod() {
    let hdr = indoc! {"
        #include <cstdint>
        struct ic_PB {
            ic_PB() : v(0) {}
            explicit ic_PB(uint32_t a) : v(a) {}
            uint32_t v;
        };
        struct ic_Pod : public ic_PB {
            using ic_PB::ic_PB;
            uint32_t get() const { return v; }
        };
    "};
    let rs = quote! {
        moveit! {
            let p = ffi::ic_Pod::new1(9);
        }
        assert_eq!(p.get(), 9);
    };
    run_test("", hdr, rs, &[], &["ic_Pod", "ic_PB"]);
}

/// Classes in a namespace, a class nested in another and one naming its base
/// through an alias inherit constructors as any other class does. autocxx
/// binds no constructor of a class template instantiation, so a class
/// inherits none from one and a note says so.
#[test]
fn test_inheriting_constructors_in_namespaces_nested_classes_and_from_templates() {
    let hdr = indoc! {"
        #include <cstdint>
        namespace ic_n {
            struct B {
                B() : v(0) {}
                explicit B(uint32_t a) : v(a) {}
                uint32_t get() const { return v; }
                uint32_t v;
            };
            struct D : public B {
                using B::B;
            };
            struct Outer {
                struct In : public B {
                    using B::B;
                };
            };
            struct Aliased : public B {
                using Base = B;
                using Base::Base;
            };
        }
        template <typename T> struct ic_TB {
            ic_TB() : v(0) {}
            explicit ic_TB(T a) : v(a) {}
            T v;
        };
        struct ic_FromT : public ic_TB<uint32_t> {
            using ic_TB::ic_TB;
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::ic_n::D::new1(4).within_unique_ptr().get(), 4);
            assert_eq!(ffi::ic_n::Outer_In::new1(5).within_unique_ptr().get(), 5);
            assert_eq!(ffi::ic_n::Aliased::new1(6).within_unique_ptr().get(), 6);
        },
        directives_from_lists(
            &["ic_n::D", "ic_n::Outer_In", "ic_n::Aliased", "ic_FromT"],
            &[],
            None,
        ),
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "fn ic_TB (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
                "This class inherits ic_TB's constructors through a using-declaration, and \
                 autocxx binds none of them: autocxx knows no constructors of ic_TB: it binds \
                 none of a class template instantiation's"
                    .to_string(),
            ]),
            make_string_absence_finder(vec!["ic_FromT_synthetic_inherited_ctor".to_string()]),
        ])),
        None,
    );
}

/// autocxx calls an inherited constructor by constructing the class with its
/// arguments, so none is bound where that may call something else: a
/// constructor of the class which accepts as many arguments, through a
/// defaulted one or with a parameter spelled through an alias, a deleted or
/// private constructor another using-declaration inherits, and one which
/// copies the class. The base's default constructor is inherited all the same
/// where the class declares constructors and no default one.
///
/// C++17, for the reason [`test_inheriting_constructors_leaves_out_hidden_and_ambiguous_ones`]
/// gives.
#[test]
fn test_inheriting_constructors_leaves_out_what_construction_may_not_pick() {
    let hdr = indoc! {"
        #include <cstdint>
        struct ic_SB {
            ic_SB() : v(0) {}
            explicit ic_SB(uint32_t a) : v(a) {}
            ic_SB(uint32_t a, uint32_t b) : v(a * b) {}
            uint32_t get() const { return v; }
            uint32_t v;
        };
        struct ic_Defaulted : public ic_SB {
            using ic_SB::ic_SB;
            explicit ic_Defaulted(uint32_t a, bool = false) : ic_SB(a + 100) {}
        };
        using ic_Count = uint32_t;
        struct ic_AliasB {
            ic_AliasB() : v(0) {}
            explicit ic_AliasB(ic_Count a) : v(a) {}
            uint32_t v;
        };
        struct ic_Alias : public ic_AliasB {
            using ic_AliasB::ic_AliasB;
            explicit ic_Alias(uint32_t a) : ic_AliasB(a + 100) {}
            uint32_t get() const { return v; }
        };
        struct ic_Del {
            ic_Del() {}
            ic_Del(uint32_t) = delete;
        };
        struct ic_Hid {
            ic_Hid() {}
        private:
            explicit ic_Hid(uint32_t) {}
        };
        struct ic_WithDel : public ic_SB, public ic_Del {
            using ic_SB::ic_SB;
            using ic_Del::ic_Del;
        };
        struct ic_WithHid : public ic_SB, public ic_Hid {
            using ic_SB::ic_SB;
            using ic_Hid::ic_Hid;
        };
        struct ic_Copies;
        struct ic_CB {
            ic_CB() : v(0) {}
            explicit ic_CB(const ic_Copies&) : v(9) {}
            uint32_t v;
        };
        struct ic_Copies : public ic_CB {
            using ic_CB::ic_CB;
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::ic_Defaulted::new(1, false).within_unique_ptr().get(), 101);
            assert_eq!(ffi::ic_Defaulted::new1().within_unique_ptr().get(), 0);
            assert_eq!(ffi::ic_Alias::new(5).within_unique_ptr().get(), 105);
            assert_eq!(ffi::ic_Alias::new1().within_unique_ptr().get(), 0);
            assert_eq!(ffi::ic_WithDel::new1(2, 3).within_unique_ptr().get(), 6);
            assert_eq!(ffi::ic_WithHid::new1(2, 3).within_unique_ptr().get(), 6);
        },
        directives_from_lists(
            &[
                "ic_Defaulted",
                "ic_Alias",
                "ic_WithDel",
                "ic_WithHid",
                "ic_Copies",
            ],
            &[],
            None,
        ),
        make_cpp17_adder(),
        Some(make_checks(vec![
            make_string_finder(vec![
                "fn ic_CB (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
                "each constructor it would inherit takes as many arguments as a constructor \
                 this class declares or another using-declaration in it inherits, or copies \
                 this class or one of its bases"
                    .to_string(),
            ]),
            make_string_absence_finder(vec![
                "ic_Defaulted_synthetic_inherited_ctor2".to_string(),
                "ic_Alias_synthetic_inherited_ctor2".to_string(),
                "ic_WithDel_synthetic_inherited_ctor2".to_string(),
                "ic_WithHid_synthetic_inherited_ctor2".to_string(),
                "ic_Copies_synthetic_inherited_ctor".to_string(),
            ]),
        ])),
        None,
    );
}

/// A class inherits the constructors its base inherited in turn.
#[test]
fn test_inheriting_constructors_through_a_chain() {
    let hdr = indoc! {"
        #include <cstdint>
        struct ic_CA {
            ic_CA() : v(0) {}
            explicit ic_CA(uint32_t a) : v(a) {}
            uint32_t get() const { return v; }
            uint32_t v;
        };
        struct ic_CM : public ic_CA {
            using ic_CA::ic_CA;
        };
        struct ic_CC : public ic_CM {
            using ic_CM::ic_CM;
        };
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::ic_CC::new1(5).within_unique_ptr().get(), 5);
            assert_eq!(ffi::ic_CM::new1(4).within_unique_ptr().get(), 4);
        },
        &["ic_CC", "ic_CM"],
        &[],
    );
}

/// A class with a virtual base initializes it itself, and a base which binds
/// none of its public constructors gives the class none: each leaves a note.
#[test]
fn test_inheriting_constructors_beside_a_virtual_base_or_unbound_constructors() {
    let hdr = indoc! {"
        #include <cstdint>
        struct ic_V {
            explicit ic_V(uint32_t a) : v(a) {}
            uint32_t v;
        };
        struct ic_VB : public virtual ic_V {
            explicit ic_VB(uint32_t a) : ic_V(a) {}
        };
        struct ic_VD : public ic_VB {
            using ic_VB::ic_VB;
        };
        struct ic_Var {
            ic_Var() {}
            explicit ic_Var(uint32_t, ...) {}
        };
        struct ic_DV : public ic_Var {
            using ic_Var::ic_Var;
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let _ = ffi::ic_DV::new().within_unique_ptr();
        },
        directives_from_lists(&["ic_VD", "ic_DV", "ic_Var"], &[], None),
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "fn ic_VB (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
                "C++ initializes the rest of the class as its defaulted default constructor \
                 would, and autocxx could not establish that it can"
                    .to_string(),
                "fn ic_Var (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
                "autocxx binds none of the public constructors of ic_Var it would inherit"
                    .to_string(),
            ]),
            make_string_absence_finder(vec![
                "ic_VD_synthetic_inherited_ctor".to_string(),
                "ic_DV_synthetic_inherited_ctor".to_string(),
            ]),
        ])),
        None,
    );
}

/// A default constructor whose parameters all have defaults is inherited, and
/// one the class declares accepts arguments as any other. Candidates a base
/// inherited in turn count, deleted ones and templates included, and a
/// parameter naming the class through an alias copies it.
///
/// C++17, for the reason [`test_inheriting_constructors_leaves_out_hidden_and_ambiguous_ones`]
/// gives.
#[test]
fn test_inheriting_constructors_count_defaulted_inherited_and_aliased_candidates() {
    let hdr = indoc! {"
        #include <cstdint>
        struct ic_BD {
            explicit ic_BD(uint32_t a = 3) : v(a) {}
            uint32_t get() const { return v; }
            uint32_t v;
        };
        struct ic_DB : public ic_BD {
            using ic_BD::ic_BD;
        };
        struct ic_DD : public ic_BD {
            using ic_BD::ic_BD;
            explicit ic_DD(uint32_t x = 0, bool = false) : ic_BD(x + 100) {}
        };
        struct ic_A2 {
            ic_A2() {}
            ic_A2(uint32_t) = delete;
        };
        struct ic_M2 : public ic_A2 {
            using ic_A2::ic_A2;
        };
        struct ic_B2 {
            ic_B2() : v(0) {}
            explicit ic_B2(uint32_t a) : v(a) {}
            uint32_t v;
        };
        struct ic_D2 : public ic_M2, public ic_B2 {
            using ic_M2::ic_M2;
            using ic_B2::ic_B2;
        };
        struct ic_T {
            ic_T() {}
            template <typename X> explicit ic_T(X) {}
        };
        struct ic_MT : public ic_T {
            using ic_T::ic_T;
        };
        struct ic_DT : public ic_MT, public ic_B2 {
            using ic_MT::ic_MT;
            using ic_B2::ic_B2;
        };
        struct ic_AD;
        using ic_ADAlias = ic_AD;
        struct ic_AB {
            ic_AB() : v(0) {}
            explicit ic_AB(const ic_ADAlias&) : v(9) {}
            uint32_t v;
        };
        struct ic_AD : public ic_AB {
            using ic_AB::ic_AB;
        };
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::ic_DB::new().within_unique_ptr().get(), 3);
            assert_eq!(ffi::ic_DB::new1(7).within_unique_ptr().get(), 7);
        },
        directives_from_lists(&["ic_DB", "ic_DD", "ic_D2", "ic_DT", "ic_AD"], &[], None),
        make_cpp17_adder(),
        Some(make_checks(vec![
            make_string_finder(vec![
                "fn ic_B2 (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
                "fn ic_AB (_uhoh : autocxx :: BindingGenerationFailure)".to_string(),
            ]),
            make_string_absence_finder(vec![
                "ic_DB_synthetic_inherited_ctor2".to_string(),
                "ic_DD_synthetic_inherited_ctor".to_string(),
                "ic_D2_synthetic_inherited_ctor".to_string(),
                "ic_DT_synthetic_inherited_ctor".to_string(),
                "ic_AD_synthetic_inherited_ctor".to_string(),
            ]),
        ])),
        None,
    );
}
