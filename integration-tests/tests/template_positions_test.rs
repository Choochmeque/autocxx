// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Class template instantiations in the positions a signature can name them.

use crate::builder_modifiers::make_cpp17_adder;
use crate::code_checkers::{
    make_checks, make_checks_without_building, make_string_absence_finder, make_string_finder,
};
use autocxx_integration_tests::{
    run_test_ex, run_test_expect_fail_with_errors_ex, CodeCheckerFns, TestError,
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

const ALIAS_WITH_NON_TYPE_PARAMETER: &str = indoc! {"
    template <class T> struct AtW { T v; };
    template <int N> using AtIW = AtW<int>;
    inline const AtIW<7>& at_a7() { static AtW<int> w; return w; }
    inline int at_other() { return 3; }
"};

/// A function naming an instantiation through an alias template with a
/// non-type parameter is refused with a note; the rest of the block binds.
#[test]
fn test_function_through_alias_template_with_non_type_parameter_is_noted() {
    run_test_ex(
        "",
        ALIAS_WITH_NON_TYPE_PARAMETER,
        quote! { assert_eq!(ffi::at_other(), autocxx::c_int(3)); },
        quote! { generate_all!() },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "the class template AtW with no template arguments".to_string(),
        ])])),
        None,
    );
}

/// Asked for by name, the same function is an error saying why.
#[test]
fn test_function_through_alias_template_with_non_type_parameter_is_refused() {
    run_test_expect_fail_with_errors_ex(
        "",
        ALIAS_WITH_NON_TYPE_PARAMETER,
        quote! {},
        quote! { generate!("at_a7") generate!("at_other") },
        None,
        &["ClassTemplateWithoutArguments"],
    );
}

/// `instantiable!` naming an instantiation which first appears in a function
/// signature is an error which names the typedef that makes it work.
#[test]
fn test_instantiable_on_instantiation_first_in_a_signature_is_an_error() {
    let hdr = indoc! {"
        template <class T> struct TcW {
            TcW() : v(0) {}
            T get() const { return v; }
            T v;
        };
        inline TcW<int>& tc_r1() { static TcW<int> w; return w; }
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! {
            generate!("tc_r1")
            instantiable!("TcW<int>")
        },
        None,
        &[
            "first appears in a function signature",
            "typedef TcW<int> MyInstantiation;",
        ],
    );
}

/// The typedef that error names gives the instantiation its constructor and
/// members, the signature spelling it directly.
#[test]
fn test_instantiable_through_typedef_reaches_instantiation_in_a_signature() {
    let hdr = indoc! {"
        template <class T> struct TcV {
            TcV() : v(4) {}
            int value() const { return 4; }
            T v;
        };
        typedef TcV<int> TcVI;
        inline TcV<int>& tc_r2() { static TcV<int> w; return w; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let made = ffi::TcVI::new();
            assert_eq!(made.value(), autocxx::c_int(4));
            assert_eq!(unsafe { ffi::tc_r2() }.value(), autocxx::c_int(4));
        },
        quote! {
            generate!("TcVI")
            generate!("tc_r2")
            instantiable!("TcVI")
        },
        None,
        None,
        None,
    );
}

/// A `std::vector` of a `std::set` binds, as other holders of one do.
#[test]
fn test_vector_of_set_binds() {
    let hdr = indoc! {"
        #include <cstddef>
        #include <set>
        #include <vector>
        inline const std::vector<std::set<int>>& te_vs() {
            static std::vector<std::set<int>> v{{1, 2}, {3}};
            return v;
        }
        inline size_t te_len(const std::vector<std::set<int>>& v) { return v.size(); }
        inline const std::set<std::set<int>>& te_ss() {
            static std::set<std::set<int>> s{{1}};
            return s;
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let v = unsafe { ffi::te_vs() };
            assert_eq!(ffi::te_len(v), 2);
            assert_eq!(v.len(), 2);
            let _ = unsafe { ffi::te_ss() };
        },
        quote! {
            generate!("te_vs")
            generate!("te_len")
            generate!("te_ss")
        },
        None,
        None,
        None,
    );
}

const STD_ARRAY_USES: &str = indoc! {"
    #include <array>
    inline const std::array<int, 3>& tg_g1() { static std::array<int, 3> a{{1, 2, 3}}; return a; }
    inline std::array<int, 3> tg_g2() { return {{4, 5, 6}}; }
    inline int tg_g3(const std::array<int, 3>& a) { return a[0] + a[2]; }
"};

/// A `std::array` instantiation binds as a Rust array under `generate!`.
#[test]
fn test_std_array_binds_under_generate() {
    run_test_ex(
        "",
        STD_ARRAY_USES,
        quote! {
            assert_eq!(ffi::tg_g3(unsafe { ffi::tg_g1() }), autocxx::c_int(4));
            assert_eq!(ffi::tg_g2()[1], autocxx::c_int(5));
        },
        quote! {
            generate!("tg_g1")
            generate!("tg_g2")
            generate!("tg_g3")
        },
        make_cpp17_adder(),
        None,
        None,
    );
}

/// Under `generate_all!` the same functions bind, with no note refusing any.
#[test]
fn test_std_array_binds_under_generate_all() {
    run_test_ex(
        "",
        STD_ARRAY_USES,
        quote! {},
        quote! { generate_all!() },
        make_cpp17_adder(),
        Some(make_checks_without_building(vec![
            make_string_finder(vec![
                "tg_g1".to_string(),
                "tg_g2".to_string(),
                "tg_g3".to_string(),
            ]),
            make_string_absence_finder(vec![
                "pub struct tg_g1 ;".to_string(),
                "pub struct tg_g2 ;".to_string(),
                "pub struct tg_g3 ;".to_string(),
            ]),
        ])),
        None,
    );
}

/// Member typedefs of the same name in two instantiations, of a standard
/// template and of one of the header's, each bind as the type they name.
#[test]
fn test_member_typedefs_of_two_instantiations_bind() {
    let hdr = indoc! {"
        #include <set>
        template <class T> struct TfW { typedef T value_type; T v; };
        inline std::set<int>::value_type tf_v1() { return 1; }
        inline TfW<long>::value_type tf_v4() { return 4; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::tf_v1(), autocxx::c_int(1));
            assert_eq!(ffi::tf_v4(), autocxx::c_long(4));
        },
        quote! {
            generate!("tf_v1")
            generate!("tf_v4")
        },
        None,
        None,
        None,
    );
}

/// So does a member typedef of a class nested in an explicit specialization.
#[test]
fn test_member_typedef_of_class_nested_in_specialization_binds() {
    let hdr = indoc! {"
        template <class T> struct TfS;
        template <> struct TfS<int> { struct Node { typedef short value_type; }; };
        template <class T> struct TfU { typedef T value_type; };
        inline TfS<int>::Node::value_type tf_n1() { return 6; }
        inline TfU<char>::value_type tf_u1() { return 7; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::tf_n1(), autocxx::c_short(6));
            assert_eq!(ffi::tf_u1(), 7);
        },
        quote! {
            generate!("tf_n1")
            generate!("tf_u1")
        },
        None,
        None,
        None,
    );
}

const MEMBER_CLASS_OF_INSTANTIATION: &str = indoc! {"
    template <class T> struct TbW { struct Node { int x; }; T v; };
    inline const TbW<int>::Node& tb_v5() { static TbW<int>::Node n{5}; return n; }
    inline int tb_other() { return 3; }
"};

/// A function naming a member class of an instantiation is refused with a
/// note; the rest of the block binds.
#[test]
fn test_member_class_of_instantiation_is_noted() {
    run_test_ex(
        "",
        MEMBER_CLASS_OF_INSTANTIATION,
        quote! { assert_eq!(ffi::tb_other(), autocxx::c_int(3)); },
        quote! { generate_all!() },
        None,
        Some(make_checks(vec![make_string_finder(vec![
            "This class is declared in a class template instantiation".to_string(),
        ])])),
        None,
    );
}

/// A class nested in a member class of an explicit specialization is
/// refused as well.
#[test]
fn test_class_nested_in_member_of_specialization_is_refused() {
    let hdr = indoc! {"
        template <class T> struct TbS;
        template <> struct TbS<int> { struct Node { struct Deep { int d; }; }; };
        inline const TbS<int>::Node::Deep& tb_deep() { static TbS<int>::Node::Deep d{1}; return d; }
    "};
    run_test_expect_fail_with_errors_ex(
        "",
        hdr,
        quote! {},
        quote! { generate!("tb_deep") },
        None,
        &["ClassInInstantiation"],
    );
}

/// Asked for by name, a function naming one is an error saying why.
#[test]
fn test_member_class_of_instantiation_is_refused() {
    run_test_expect_fail_with_errors_ex(
        "",
        MEMBER_CLASS_OF_INSTANTIATION,
        quote! {},
        quote! { generate!("tb_v5") generate!("tb_other") },
        None,
        &["ClassInInstantiation"],
    );
}

/// Named through a typedef, a member class of an instantiation binds as an
/// opaque type under the typedef's name, which functions pass by reference.
/// Spelled directly the class is refused, as above: bindgen names it by its
/// member name alone.
#[test]
fn test_member_class_of_instantiation_binds_through_a_typedef() {
    let hdr = indoc! {"
        template <class T> struct TbO { struct N { T m; }; };
        typedef TbO<int>::N TbNI;
        inline const TbNI& tb_mk() { static TbNI n{5}; return n; }
        inline int tb_r(const TbNI& n) { return n.m; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            fn opaque<T: autocxx::cxx::ExternType<Kind = autocxx::cxx::kind::Opaque>>() {}
            opaque::<ffi::TbNI>();
            assert_eq!(ffi::tb_r(unsafe { ffi::tb_mk() }), autocxx::c_int(5));
        },
        quote! { generate!("tb_mk") generate!("tb_r") },
        None,
        None,
        None,
    );
}

const NAMESPACE_TEMPLATES: &str = indoc! {"
    template <class T> T td_twice(T t) { return t + t; }
    template int td_twice<int>(int);
    template <class T> constexpr T td_pi = T(3);
    namespace tdn {
        template <class T> T td_thrice(T t) { return t * 3; }
    }
    inline int td_other() { return 1; }
"};

/// Function templates and variable templates are noted, in the namespace
/// declaring them; the rest of the block binds.
#[test]
fn test_function_and_variable_templates_are_noted() {
    run_test_ex(
        "",
        NAMESPACE_TEMPLATES,
        quote! { assert_eq!(ffi::td_other(), autocxx::c_int(1)); },
        quote! { generate_all!() },
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "This is a function template.".to_string(),
                "This is a variable template.".to_string(),
                "pub struct td_twice".to_string(),
                "pub struct td_pi".to_string(),
            ]),
            Box::new(Occurs("This is a function template.", 2)),
        ])),
        None,
    );
}

/// Asked for by name, a function template is an error saying why.
#[test]
fn test_function_template_is_refused() {
    run_test_expect_fail_with_errors_ex(
        "",
        NAMESPACE_TEMPLATES,
        quote! {},
        quote! { generate!("td_twice") generate!("td_other") },
        None,
        &["FunctionTemplate"],
    );
}

/// A deduction guide and an operator template are passed over, and a function
/// template named as a bound overload is numbered does not take its name.
#[test]
fn test_templates_named_otherwise_or_like_an_overload_are_not_noted() {
    let hdr = indoc! {"
        template <class T> struct TdX { TdX(T) {} T v; };
        template <class T> TdX(T) -> TdX<T>;
        struct TdV { int x; };
        template <class T> bool operator+(const TdV&, T) { return true; }
        inline TdV td_f(int) { return TdV{1}; }
        inline TdV td_f(float) { return TdV{2}; }
        template <class T> void td_f1(T) {}
        inline int td_kept() { return 5; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::td_kept(), autocxx::c_int(5));
            let _ = ffi::td_f(autocxx::c_int(1));
            let _ = ffi::td_f1(1.0f32);
        },
        quote! { generate_all!() },
        make_cpp17_adder(),
        Some(make_checks(vec![make_string_absence_finder(vec![
            "pub struct td_f1".to_string(),
        ])])),
        None,
    );
}

/// bindgen writes a member, a base or a static data member of an
/// instantiation without the arguments of the parameters the template does
/// not use, `Handle<Item>` for `Handle<Item, TagA>`, for which C++ has no
/// specialization ([temp.arg]/4). Each is the instantiation a parameter of
/// that type is: the member's accessor hands back what the function takes,
/// and the notes name the base by all its arguments.
#[test]
fn test_members_and_bases_of_a_template_dropping_a_parameter_name_all_its_arguments() {
    let hdr = indoc! {"
        #include <memory>
        template <typename T, typename Tag> struct Handle {
            Handle() : p(nullptr) {}
            T* p;
        };
        struct Item { int x; };
        struct TagA {};
        struct Store { Handle<Item, TagA> h; int n = 5; };
        struct DerivedStore : Handle<Item, TagA> { int y = 6; };
        struct StaticStore { static Handle<Item, TagA> s; };
        inline std::unique_ptr<Store> make_store() { return std::unique_ptr<Store>(new Store()); }
        inline int useh(const Handle<Item, TagA>& h) { return h.p ? 1 : 0; }
    "};
    run_test_ex(
        "Handle<Item, TagA> StaticStore::s;",
        hdr,
        quote! {
            let store = ffi::make_store();
            assert_eq!(ffi::useh(store.h()), autocxx::c_int(0));
        },
        quote! {
            generate!("Store")
            generate!("DerivedStore")
            generate!("StaticStore")
            generate!("make_store")
            generate!("useh")
        },
        None,
        Some(make_checks(vec![
            make_string_finder(vec![
                "its base class `Handle<Item, TagA>`, a class template instantiation".to_string(),
            ]),
            make_string_absence_finder(vec![
                "Handle_Item_AutocxxConcrete".to_string(),
                "Handle<Item>".to_string(),
            ]),
        ])),
        None,
    );
}

/// A member written through an alias template which reorders the arguments
/// of what it aliases is the specialization the alias names
/// ([temp.alias]/2): `Flip<X, Y>` is `E<Y, X>`, which bindgen writes
/// `E<X, Y>`. The member's accessor hands back what a parameter of the same
/// spelling takes.
#[test]
fn test_member_through_a_reordering_alias_template_is_its_specialization() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <memory>
        struct X { uint32_t x; };
        struct Y { uint32_t y; };
        template <class A, class B> struct E { A a; B b; };
        template <class A, class B> using Flip = E<B, A>;
        struct Holder { Flip<X, Y> f; };
        inline std::unique_ptr<Holder> make_holder() {
            std::unique_ptr<Holder> holder(new Holder());
            holder->f.a.y = 7;
            holder->f.b.x = 8;
            return holder;
        }
        inline uint32_t take(const Flip<X, Y>& e) { return e.a.y * 10 + e.b.x; }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let holder = ffi::make_holder();
            assert_eq!(ffi::take(holder.f()), 78);
        },
        quote! {
            generate!("Holder")
            generate!("make_holder")
            generate!("take")
        },
        None,
        Some(make_checks(vec![make_string_absence_finder(vec![
            "E_X_Y_AutocxxConcrete".to_string(),
        ])])),
        None,
    );
}
