// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! A `std::vector` of a class, and what `cxx`'s `CxxVector` support asks of
//! the class: its C++ moves elements and destroys them.

use crate::code_checkers::make_string_finder;
use autocxx_integration_tests::{
    directives_from_lists, run_test, run_test_ex, run_test_expect_fail_with_error,
};
use indoc::indoc;
use quote::quote;

/// The words every refusal of a vector Rust would own starts its reason with.
const REFUSED: &str = "which Rust would hold in a cxx::UniquePtr";

/// A class with a copy constructor and no move constructor is moved by its
/// copy constructor, so a vector of it is owned like any other.
#[test]
fn test_vector_of_copy_only_class() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <memory>
        #include <vector>
        class fx_Copied {
        public:
            explicit fx_Copied(uint32_t v) : v_(v) {}
            fx_Copied(const fx_Copied& other) : v_(other.v_) {}
            uint32_t value() const { return v_; }
        private:
            uint32_t v_;
        };
        inline std::vector<fx_Copied> fx_copied_items() {
            return {fx_Copied(1), fx_Copied(2)};
        }
        inline uint32_t fx_count_copied(const std::vector<fx_Copied>& v) {
            return static_cast<uint32_t>(v.size());
        }
        inline std::unique_ptr<std::vector<fx_Copied>> fx_boxed_copied() {
            return std::unique_ptr<std::vector<fx_Copied>>(
                new std::vector<fx_Copied>(3, fx_Copied(7)));
        }
        inline uint32_t fx_sum_boxed(std::unique_ptr<std::vector<fx_Copied>> v) {
            uint32_t sum = 0;
            for (const fx_Copied& c : *v) {
                sum += c.value();
            }
            return sum;
        }
    "};
    run_test(
        "",
        hdr,
        quote! {
            let v = ffi::fx_copied_items();
            assert_eq!(v.len(), 2);
            assert_eq!(v.get(1).expect("two elements").value(), 2);
            assert_eq!(ffi::fx_count_copied(&v), 2);
            assert_eq!(ffi::fx_sum_boxed(ffi::fx_boxed_copied()), 21);
        },
        &[
            "fx_Copied",
            "fx_copied_items",
            "fx_count_copied",
            "fx_boxed_copied",
            "fx_sum_boxed",
        ],
        &[],
    );
}

/// The same element class, reached through the overload set a derived class
/// inherits from its base.
#[test]
fn test_vector_of_copy_only_class_from_inherited_overloads() {
    let hdr = indoc! {"
        #include <string>
        #include <vector>
        class fx_Node;
        class fx_Tree {
        public:
            virtual ~fx_Tree() {}
            std::vector<fx_Node> children(const std::string& name) const;
            std::vector<fx_Node> children() const;
        };
        class fx_Node : public fx_Tree {
        public:
            fx_Node() {}
            fx_Node(const fx_Node&) : fx_Tree() {}
        };
        inline std::vector<fx_Node> fx_Tree::children(const std::string&) const {
            return std::vector<fx_Node>(1);
        }
        inline std::vector<fx_Node> fx_Tree::children() const {
            return std::vector<fx_Node>(2);
        }
    "};
    run_test(
        "",
        hdr,
        quote! {
            let node = ffi::fx_Node::new().within_unique_ptr();
            assert_eq!(node.children1().len(), 2);
            cxx::let_cxx_string!(name = "x");
            assert_eq!(node.children(&name).len(), 1);
        },
        &["fx_Node"],
        &[],
    );
}

/// A class whose base declares a destructor, and so has no implicit move
/// constructor for C++ to call on the base: the class is moved all the same.
/// Alongside it, a move-only class.
#[test]
fn test_vector_of_class_whose_base_declares_a_destructor() {
    let hdr = indoc! {"
        #include <vector>
        class fx_Base {
        public:
            virtual ~fx_Base() {}
        };
        class fx_Leaf : public fx_Base {
        public:
            fx_Leaf() {}
        };
        class fx_Moved {
        public:
            fx_Moved() {}
            fx_Moved(fx_Moved&&) {}
            fx_Moved(const fx_Moved&) = delete;
        };
        inline std::vector<fx_Leaf> fx_leaves() { return std::vector<fx_Leaf>(3); }
        inline std::vector<fx_Moved> fx_moved() { return std::vector<fx_Moved>(4); }
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::fx_leaves().len(), 3);
            assert_eq!(ffi::fx_moved().len(), 4);
        },
        &["fx_Leaf", "fx_Moved", "fx_leaves", "fx_moved"],
        &[],
    );
}

/// A class with a public move constructor and a private destructor gets no
/// `CxxVector` support, whose C++ would destroy one.
#[test]
fn test_class_with_private_destructor_and_move_constructor() {
    let hdr = indoc! {"
        #include <cstdint>
        class fx_Kept {
        public:
            static fx_Kept& instance() { static fx_Kept* k = new fx_Kept(); return *k; }
            fx_Kept(fx_Kept&&) {}
            uint32_t value() const { return 5; }
        private:
            fx_Kept() {}
            ~fx_Kept() {}
        };
        inline uint32_t fx_kept_value() { return fx_Kept::instance().value(); }
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::fx_kept_value(), 5);
        },
        &["fx_Kept", "fx_kept_value"],
        &[],
    );
}

/// A vector which Rust does not own asks nothing of its element, so these
/// stay bound for a class which cannot be moved.
#[test]
fn test_vector_of_unmovable_class_by_reference_and_as_a_field() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <vector>
        class fx_Fixed {
        public:
            fx_Fixed() {}
            fx_Fixed(const fx_Fixed&) = delete;
        };
        inline uint32_t fx_count_fixed(const std::vector<fx_Fixed>& v) {
            return static_cast<uint32_t>(v.size());
        }
        inline void fx_clear_fixed(std::vector<fx_Fixed>& v) { v.clear(); }
        struct fx_Holder {
            std::vector<fx_Fixed> items;
            uint32_t count() const { return static_cast<uint32_t>(items.size()); }
        };
        inline const std::vector<fx_Fixed>& fx_items_of(const fx_Holder& h) {
            return h.items;
        }
    "};
    run_test(
        "",
        hdr,
        quote! {
            let holder = ffi::fx_Holder::new().within_unique_ptr();
            assert_eq!(holder.count(), 0);
            assert_eq!(ffi::fx_count_fixed(ffi::fx_items_of(&holder)), 0);
        },
        &[
            "fx_Fixed",
            "fx_count_fixed",
            "fx_clear_fixed",
            "fx_Holder",
            "fx_items_of",
        ],
        &[],
    );
}

/// An abstract class keeps the support `cxx` gives such a type of its own
/// accord.
#[test]
fn test_vector_of_abstract_class() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <vector>
        class fx_Shape {
        public:
            virtual ~fx_Shape() {}
            virtual uint32_t sides() const = 0;
        };
        inline std::vector<fx_Shape> fx_no_shapes() { return {}; }
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert!(ffi::fx_no_shapes().is_empty());
        },
        &["fx_Shape", "fx_no_shapes"],
        &[],
    );
}

/// Each class C++ cannot move, or cannot destroy, refuses a function returning
/// a vector of it.
#[test]
fn test_vector_of_unsupported_class_returned_is_refused() {
    for (class, reason) in [
        (
            "fx_Item() {} fx_Item(const fx_Item&) = delete;",
            "has no move constructor anyone may call",
        ),
        (
            "fx_Item() {} fx_Item(const fx_Item&) {} fx_Item(fx_Item&&) = delete;",
            "has no move constructor anyone may call",
        ),
        (
            "fx_Item() {} fx_Item(fx_Item&) {}",
            "has no move constructor anyone may call",
        ),
        (
            "fx_Item() {} fx_Item(const fx_Item&) {} ~fx_Item() = delete;",
            "has no destructor the generated C++ may call",
        ),
        (
            "fx_Item() {} fx_Item(fx_Item&&) {} private: ~fx_Item() {}",
            "has no destructor the generated C++ may call",
        ),
        (
            "fx_Item() {} [[deprecated(\"x\")]] fx_Item(const fx_Item&) {} ~fx_Item() {}",
            "is moved or destroyed by a [[deprecated]] member",
        ),
        (
            "fx_Item() {} fx_Item(fx_Item&&) {} [[deprecated(\"x\")]] ~fx_Item() {}",
            "is moved or destroyed by a [[deprecated]] member",
        ),
        (
            "fx_Item() {} fx_Item& operator=(fx_Item&&) = delete;",
            "has no move constructor anyone may call",
        ),
        (
            "fx_Item() {} private: fx_Item& operator=(fx_Item&&) { return *this; }",
            "has no move constructor anyone may call",
        ),
        (
            "fx_Item() {} ~fx_Item() {} fx_Item& operator=(const fx_Item&) { return *this; } \
             fx_Item& operator=(fx_Item&&) { return *this; }",
            "has no move constructor anyone may call",
        ),
    ] {
        let hdr = format!(
            "#include <vector>\n\
             class fx_Item {{ public: {class} }};\n\
             std::vector<fx_Item> fx_items();\n"
        );
        run_test_expect_fail_with_error(
            "",
            &hdr,
            quote! {},
            &["fx_Item", "fx_items"],
            &[],
            &format!("This function returns a std::vector<fx_Item> {REFUSED}"),
        );
        run_test_expect_fail_with_error("", &hdr, quote! {}, &["fx_Item", "fx_items"], &[], reason);
    }
}

/// A `std::unique_ptr` of such a vector, taken, is refused the same way.
#[test]
fn test_unique_ptr_of_vector_of_unmovable_class_taken_is_refused() {
    let hdr = indoc! {"
        #include <memory>
        #include <vector>
        class fx_Fixed {
        public:
            fx_Fixed() {}
            fx_Fixed(const fx_Fixed&) = delete;
        };
        void fx_take(std::unique_ptr<std::vector<fx_Fixed>> v);
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &["fx_Fixed", "fx_take"],
        &[],
        &format!("This function takes a std::vector<fx_Fixed> {REFUSED}"),
    );
}

/// A Rust subclass gets no override of a virtual method returning such a
/// vector, and the superclass's implementation stands.
#[test]
fn test_subclass_virtual_returning_vector_of_unmovable_class() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <vector>
        class fx_Fixed {
        public:
            fx_Fixed() {}
            fx_Fixed(const fx_Fixed&) = delete;
        };
        class fx_Source {
        public:
            virtual std::vector<fx_Fixed> fx_items() const { return std::vector<fx_Fixed>(2); }
            virtual uint32_t fx_count() const { return 3; }
            virtual ~fx_Source() {}
        };
        inline uint32_t fx_count_of(const fx_Source& s) {
            return s.fx_count() + static_cast<uint32_t>(s.fx_items().size());
        }
    "};
    run_test_ex(
        "",
        hdr,
        quote! {
            let source = MySource::default_rust_owned();
            assert_eq!(ffi::fx_count_of(source.borrow().as_ref()), 5);
        },
        quote! {
            generate!("fx_Fixed")
            generate!("fx_count_of")
            subclass!("fx_Source", MySource)
        },
        None,
        None,
        Some(quote! {
            use autocxx::subclass::prelude::*;
            #[subclass]
            #[derive(Default)]
            pub struct MySource;
            impl ffi::fx_Source_methods for MySource {}
        }),
    );
}

const GUARDED: &str = indoc! {"
    #include <vector>
    struct fx_Part {
        fx_Part() {}
        fx_Part(const fx_Part&) {}
    };
    class fx_Guarded {
    public:
        fx_Guarded() {}
        fx_Guarded(const fx_Guarded& o) : part(o.part) {}
    private:
        fx_Guarded(fx_Guarded&&) = default;
        fx_Part part;
    };
"};

/// A private `= default`ed move constructor is what `std::move` selects, so
/// the public copy constructor does not stand in for it and the class gets
/// no `CxxVector` support, whose C++ would not compile.
#[test]
fn test_class_with_private_defaulted_move_constructor() {
    run_test(
        "",
        GUARDED,
        quote! {
            let _g = ffi::fx_Guarded::new().within_unique_ptr();
        },
        &["fx_Part", "fx_Guarded"],
        &[],
    );
    run_test_expect_fail_with_error(
        "",
        &format!("{GUARDED}std::vector<fx_Guarded> fx_guarded_items();\n"),
        quote! {},
        &["fx_Part", "fx_Guarded", "fx_guarded_items"],
        &[],
        "has no move constructor anyone may call",
    );
}

const ASSIGNED: &str = indoc! {"
    #include <vector>
    struct fx_Assigned {
        ~fx_Assigned() {}
        fx_Assigned& operator=(fx_Assigned&&) = default;
    };
"};

/// The destructor keeps C++ from declaring a move constructor, and the
/// declared move assignment operator deletes the implicit copy constructor,
/// so the class binds with neither and a vector of it is refused.
#[test]
fn test_class_with_move_assignment_and_destructor() {
    run_test("", ASSIGNED, quote! {}, &["fx_Assigned"], &[]);
    run_test_expect_fail_with_error(
        "",
        &format!("{ASSIGNED}std::vector<fx_Assigned> fx_assigned_items();\n"),
        quote! {},
        &["fx_Assigned", "fx_assigned_items"],
        &[],
        "has no move constructor anyone may call",
    );
}

/// A class declaring a destructor and nothing else has no move constructor,
/// and C++ moves it with its implicit copy constructor, which nothing
/// deletes. Alongside it, the same with a polymorphic base whose copy
/// constructor is protected, and with a base declaring only a virtual
/// destructor.
#[test]
fn test_vector_of_class_declaring_a_destructor() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <vector>
        class fx_Item {
        public:
            explicit fx_Item(uint32_t v) : v_(v) {}
            ~fx_Item() {}
            uint32_t value() const { return v_; }
        private:
            uint32_t v_;
        };
        class fx_Base {
        public:
            virtual ~fx_Base() {}
        protected:
            fx_Base() {}
            fx_Base(const fx_Base&) {}
        };
        class fx_Derived : public fx_Base {
        public:
            fx_Derived() {}
            ~fx_Derived() override {}
        };
        class fx_Plain {
        public:
            virtual ~fx_Plain() {}
        };
        class fx_Leaf : public fx_Plain {
        public:
            fx_Leaf() {}
            ~fx_Leaf() override {}
        };
        inline std::vector<fx_Item> fx_items() { return {fx_Item(1), fx_Item(2)}; }
        inline std::vector<fx_Derived> fx_derived() { return std::vector<fx_Derived>(2); }
        inline std::vector<fx_Leaf> fx_leaves() { return std::vector<fx_Leaf>(3); }
    "};
    run_test(
        "",
        hdr,
        quote! {
            let v = ffi::fx_items();
            assert_eq!(v.len(), 2);
            assert_eq!(v.get(1).expect("two elements").value(), 2);
            assert_eq!(ffi::fx_derived().len(), 2);
            assert_eq!(ffi::fx_leaves().len(), 3);
        },
        &[
            "fx_Item",
            "fx_Derived",
            "fx_Leaf",
            "fx_items",
            "fx_derived",
            "fx_leaves",
        ],
        &[],
    );
}

/// A declared copy assignment operator withdraws the implicit move
/// constructor and leaves the implicit copy constructor, which moves the
/// class; so does it beside a declared destructor.
#[test]
fn test_vector_of_class_declaring_copy_assignment() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <vector>
        class fx_Assigned {
        public:
            explicit fx_Assigned(uint32_t v) : v_(v) {}
            fx_Assigned& operator=(const fx_Assigned& other) {
                v_ = other.v_;
                return *this;
            }
            uint32_t value() const { return v_; }
        private:
            uint32_t v_;
        };
        class fx_Both {
        public:
            explicit fx_Both(uint32_t v) : v_(v) {}
            ~fx_Both() {}
            fx_Both& operator=(const fx_Both& other) {
                v_ = other.v_;
                return *this;
            }
            uint32_t value() const { return v_; }
        private:
            uint32_t v_;
        };
        inline std::vector<fx_Assigned> fx_assigned() { return {fx_Assigned(3), fx_Assigned(4)}; }
        inline std::vector<fx_Both> fx_both() { return {fx_Both(5), fx_Both(6), fx_Both(7)}; }
    "};
    run_test(
        "",
        hdr,
        quote! {
            let assigned = ffi::fx_assigned();
            assert_eq!(assigned.get(1).expect("two elements").value(), 4);
            let both = ffi::fx_both();
            assert_eq!(both.len(), 3);
            assert_eq!(both.get(2).expect("three elements").value(), 7);
        },
        &["fx_Assigned", "fx_Both", "fx_assigned", "fx_both"],
        &[],
    );
}

const MOVE_ASSIGNED: &str = indoc! {"
    #include <cstdint>
    #include <vector>
    struct fx_MoveAssigned {
        fx_MoveAssigned& operator=(fx_MoveAssigned&&) = default;
        uint32_t value() const { return 9; }
    };
    inline uint32_t fx_value_of(const fx_MoveAssigned& m) { return m.value(); }
"};

/// A declared move assignment operator deletes the implicit copy constructor
/// and withdraws the implicit move constructor, so the class binds with
/// neither, says why, and a vector of it is refused.
#[test]
fn test_class_declaring_only_move_assignment() {
    run_test_ex(
        "",
        MOVE_ASSIGNED,
        quote! {
            let m = ffi::fx_MoveAssigned::new().within_unique_ptr();
            assert_eq!(ffi::fx_value_of(&m), 9);
        },
        directives_from_lists(&["fx_MoveAssigned", "fx_value_of"], &[], None),
        None,
        Some(make_string_finder(vec![
            "C++ gives this type no copy constructor, because it declares a move assignment \
             operator, which withdraws the copy constructor C++ would otherwise have declared \
             implicitly."
                .to_string(),
        ])),
        None,
    );
    run_test_expect_fail_with_error(
        "",
        &format!("{MOVE_ASSIGNED}std::vector<fx_MoveAssigned> fx_move_assigned_items();\n"),
        quote! {},
        &["fx_MoveAssigned", "fx_move_assigned_items"],
        &[],
        "has no move constructor anyone may call",
    );
}

/// An `operator=` from another type is no copy or move assignment operator and
/// withdraws nothing; one from a typedef of the class is one.
#[test]
fn test_assignment_from_another_type_or_through_a_typedef() {
    let hdr = indoc! {"
        #include <cstdint>
        #include <vector>
        class fx_FromInt {
        public:
            fx_FromInt() : v_(0) {}
            fx_FromInt& operator=(uint32_t v) {
                v_ = v;
                return *this;
            }
            uint32_t value() const { return v_; }
        private:
            uint32_t v_;
        };
        inline std::vector<fx_FromInt> fx_from_int() { return std::vector<fx_FromInt>(2); }
        inline uint32_t fx_take(fx_FromInt f) { return f.value() + 1; }
    "};
    run_test(
        "",
        hdr,
        quote! {
            assert_eq!(ffi::fx_from_int().len(), 2);
            assert_eq!(ffi::fx_take(ffi::fx_FromInt::new().within_unique_ptr()), 1);
        },
        &["fx_FromInt", "fx_from_int", "fx_take"],
        &[],
    );
    let aliased = indoc! {"
        #include <vector>
        class fx_Aliased;
        typedef fx_Aliased fx_Alias;
        class fx_Aliased {
        public:
            fx_Aliased() {}
            fx_Aliased& operator=(fx_Alias&&) = delete;
        };
        std::vector<fx_Aliased> fx_aliased_items();
    "};
    run_test_expect_fail_with_error(
        "",
        aliased,
        quote! {},
        &["fx_Aliased", "fx_aliased_items"],
        &[],
        "has no move constructor anyone may call",
    );
}
