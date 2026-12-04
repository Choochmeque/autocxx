// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The standard containers whose bound instantiations get operations with no
//! directive, and what autocxx knows about each.
//!
//! Keyed by the template's name with the standard library's inline
//! namespaces already removed. The element is the first template argument;
//! the comparator, hash, key equality and allocator are never looked at and
//! stay part of the instantiation's identity.
//!
//! Not in the table: `std::vector` (cxx's `CxxVector`), `std::array` (an
//! array), `std::map` and `std::unordered_map` (their own surface),
//! `std::multimap` and `std::unordered_multimap` (their elements are pairs),
//! `std::queue`, `std::stack` and `std::priority_queue` (no `begin` and
//! `end`), `std::basic_string` other than `std::string`, `std::span` and
//! `std::initializer_list` (they do not own what they view, so borrowing one
//! says nothing about the storage), `std::valarray` and `std::optional`.

use indexmap::set::IndexSet as HashSet;
use syn::{GenericArgument, PathArguments, Type};

use super::{parse::cpp_name_parts, type_helpers::unwrap_const};
use crate::types::QualifiedName;

/// What autocxx made of the element of a container in the table. See
/// [`super::api::Api::ConcreteType`]'s `std_container`.
#[derive(Debug, Clone)]
pub(crate) struct StdContainerFacts {
    pub(crate) container: StdContainer,
    /// The element as the bridge spells it, or why iteration is withheld.
    pub(crate) element: Result<ContainerElement, Withheld>,
}

/// A container's element, converted.
#[derive(Debug, Clone)]
pub(crate) struct ContainerElement {
    pub(crate) ty: Box<crate::minisyn::Type>,
    /// Its C++ spelling, for messages.
    pub(crate) cpp: String,
    /// Every name its conversion met. Not a dependency of the container:
    /// see [`super::analysis::gc`].
    pub(crate) deps: HashSet<QualifiedName>,
}

impl StdContainerFacts {
    /// The names iteration needs, while it stands.
    pub(crate) fn element_deps(&self) -> impl Iterator<Item = &QualifiedName> {
        self.element.iter().flat_map(|element| element.deps.iter())
    }
}

/// Why an operation autocxx adds to a container in the table is not there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Withheld {
    /// The element is an enum, which a Rust reference may not point at
    /// unless the value is one of its variants.
    EnumElement(String),
    PointerElement,
    ArrayElement,
    CharacterElement,
    /// The element is only declared.
    IncompleteElement(String),
    /// The element is one autocxx turned down, for this reason.
    ElementNotGenerated(String, String),
    /// The element is a protected or private member of a class.
    NonPublicElement,
    /// The element is some other type iteration does not hand out.
    UnsupportedElement(String),
    /// The element is a class nothing else in the block binds.
    UnboundElement(String),
    /// Binding the element would bind this class, which nothing else in the
    /// block binds.
    ElementNeedsUnbound(String, String),
    /// A standard container cannot store the element.
    UnstorableElement(String, &'static str),
    /// The container has no `size()`.
    NoSize(&'static str),
    /// A template argument is only declared.
    IncompleteArgument(String),
    /// The `unsafe_references_wrapped` safety policy.
    WrappedReferences,
    /// The type already has something of this name in Rust.
    MethodClash(&'static str),
    /// Another item already has the name the iterator type would take.
    IteratorNameClash(String),
}

impl std::fmt::Display for Withheld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EnumElement(element) => write!(
                f,
                "its element {element} is an enum, and a Rust reference to an enum must point at one of its variants, which C++ does not promise"
            ),
            Self::PointerElement => write!(f, "its elements are pointers"),
            Self::ArrayElement => write!(f, "its elements are arrays"),
            Self::CharacterElement => write!(f, "its elements are characters"),
            Self::IncompleteElement(element) => write!(
                f,
                "its element {element} is only declared by the headers this block includes"
            ),
            Self::ElementNotGenerated(element, why) => write!(
                f,
                "autocxx could not generate bindings for its element {element}: {why}"
            ),
            Self::NonPublicElement => write!(
                f,
                "its element is a protected or private member of a class"
            ),
            Self::UnsupportedElement(element) => write!(
                f,
                "its element {element} is not a type iteration hands out"
            ),
            Self::UnboundElement(element) => write!(
                f,
                "its element {element} is not otherwise bound by this include_cpp! block: name it in generate!, or take it from another block with extern_cpp_type!"
            ),
            Self::ElementNeedsUnbound(element, needs) => write!(
                f,
                "its element {element} needs {needs}, which is not otherwise bound by this include_cpp! block: name it in generate!, or take it from another block with extern_cpp_type!"
            ),
            Self::UnstorableElement(element, why) => write!(
                f,
                "its element {element} {why}, so a standard container cannot hold one"
            ),
            Self::NoSize(container) => write!(
                f,
                "{container} has no size(): counting its elements means walking them all"
            ),
            Self::IncompleteArgument(argument) => write!(
                f,
                "its template argument {argument} is only declared by the headers this block includes"
            ),
            Self::WrappedReferences => write!(
                f,
                "the unsafe_references_wrapped safety policy hands out no plain references"
            ),
            Self::MethodClash(method) => write!(f, "it already has a method called {method} in Rust"),
            Self::IteratorNameClash(name) => write!(
                f,
                "the iterator type would be called {name}, which another item is already called"
            ),
        }
    }
}

/// A template in the table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StdContainer {
    Set,
    Multiset,
    UnorderedSet,
    UnorderedMultiset,
    List,
    Deque,
    ForwardList,
}

const TABLE: &[(StdContainer, &str)] = &[
    (StdContainer::Set, "std::set"),
    (StdContainer::Multiset, "std::multiset"),
    (StdContainer::UnorderedSet, "std::unordered_set"),
    (StdContainer::UnorderedMultiset, "std::unordered_multiset"),
    (StdContainer::List, "std::list"),
    (StdContainer::Deque, "std::deque"),
    (StdContainer::ForwardList, "std::forward_list"),
];

/// `std::string` as a completed specialization's argument spells it.
pub(crate) const STD_STRING: &str =
    "std::basic_string<char, std::char_traits<char>, std::allocator<char>>";

/// Whether `ty`, a completed specialization's argument spelled `spelling`, is
/// exactly `std::string`: `std::basic_string` over `char` with the standard
/// traits and allocator, in whichever inline namespace the library keeps it.
pub(crate) fn is_std_string(ty: &Type, spelling: &str) -> bool {
    let Type::Path(typ) = ty else {
        return false;
    };
    let idents: Vec<String> = typ
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect();
    typ.qself.is_none()
        && matches!(idents.as_slice(), [root, std, .., last]
            if root == "root" && std == "std" && last == "basic_string")
        && spelling == STD_STRING
}

impl StdContainer {
    /// The table's entry for `template`, if it has one.
    pub(crate) fn of(template: &QualifiedName) -> Option<Self> {
        let name = template.to_cpp_name();
        TABLE
            .iter()
            .find(|(_, cpp)| *cpp == name)
            .map(|(container, _)| *container)
    }

    /// The template's C++ name.
    pub(crate) fn cpp_name(self) -> &'static str {
        TABLE
            .iter()
            .find(|(container, _)| *container == self)
            .map(|(_, cpp)| *cpp)
            .expect("every container is in the table")
    }

    /// Whether it has `size()`: every one but `std::forward_list`.
    pub(crate) fn has_size(self) -> bool {
        self != Self::ForwardList
    }

    /// Why a shared borrow of the container keeps the references iteration
    /// hands out valid, beyond the borrow itself: what could otherwise move
    /// or free an element, and why it cannot run.
    pub(crate) fn storage_note(self) -> &'static str {
        match self {
            Self::Deque => {
                "No operation invalidating element storage or iterators can run during the borrow."
            }
            Self::UnorderedSet | Self::UnorderedMultiset => {
                "A rehash would invalidate the cursor, not the references, and cannot run \
                 during the borrow either."
            }
            Self::Set | Self::Multiset | Self::List | Self::ForwardList => {
                "Each element stays in its node until it is erased, which cannot happen \
                 during the borrow."
            }
        }
    }
}

/// The element of `rs_definition`, an instantiation of a template in the
/// table as autocxx named it, and its C++ spelling for messages: the first
/// template argument without a top-level `const`, `std::string` as the
/// typedef autocxx recognises. Arguments are `__bindgen_marker_CppName`s where
/// the instantiation was completed and plain types where it was written in
/// full.
pub(crate) fn element_of(rs_definition: &Type) -> Option<(Type, String)> {
    let Type::Path(typ) = rs_definition else {
        return None;
    };
    let PathArguments::AngleBracketed(args) = &typ.path.segments.last()?.arguments else {
        return None;
    };
    let GenericArgument::Type(first) = args.args.first()? else {
        return None;
    };
    let (element, spelling) = match cpp_name_parts(first) {
        Some((ty, spelling)) if is_std_string(ty, &spelling) => {
            return Some((
                syn::parse_quote! { root::std::string },
                "std::string".into(),
            ))
        }
        Some((ty, spelling)) => (ty, Some(spelling)),
        None => (first, None),
    };
    let element = match element {
        Type::Path(path) => unwrap_const(path).unwrap_or(element),
        _ => element,
    };
    let spelling = match (spelling, element) {
        (Some(spelling), _) => spelling
            .strip_prefix("const ")
            .map(str::to_string)
            .unwrap_or(spelling),
        (None, Type::Path(path)) if path.qself.is_none() => {
            QualifiedName::from_type_path(path).to_cpp_name()
        }
        (None, _) => quote::ToTokens::to_token_stream(element).to_string(),
    };
    Some((element.clone(), spelling))
}

#[cfg(test)]
mod tests {
    use super::{element_of, StdContainer};
    use crate::types::QualifiedName;
    use quote::ToTokens;
    use syn::{parse_quote, Type};

    fn element(ty: Type) -> String {
        element_of(&ty).unwrap().0.to_token_stream().to_string()
    }

    #[test]
    fn table_is_keyed_by_template() {
        for name in [
            "std::set",
            "std::multiset",
            "std::unordered_set",
            "std::unordered_multiset",
            "std::list",
            "std::deque",
            "std::forward_list",
        ] {
            let container = StdContainer::of(&QualifiedName::new_from_cpp_name(name)).unwrap();
            assert_eq!(container.cpp_name(), name);
        }
        for name in [
            "std::vector",
            "std::map",
            "std::multimap",
            "std::queue",
            "std::basic_string",
            "set",
            "a::std::set",
        ] {
            assert!(StdContainer::of(&QualifiedName::new_from_cpp_name(name)).is_none());
        }
    }

    #[test]
    fn element_of_a_completed_instantiation() {
        assert_eq!(
            element(parse_quote! {
                root::std::set<
                    __bindgen_marker_CppName<root::Item, "Item">,
                    __bindgen_marker_CppName<root::std::less<__bindgen_marker_CppName<root::Item, "Item">>, "std::less<Item>">,
                    __bindgen_marker_CppName<root::std::allocator<__bindgen_marker_CppName<root::Item, "Item">>, "std::allocator<Item>">
                >
            }),
            "root :: Item"
        );
        assert_eq!(
            element(parse_quote! {
                root::std::list<
                    __bindgen_marker_CppName<__bindgen_marker_Const<::std::os::raw::c_int>, "const int">,
                    __bindgen_marker_CppName<root::std::allocator<__bindgen_marker_CppName<::std::os::raw::c_int, "int">>, "std::allocator<const int>">
                >
            }),
            ":: std :: os :: raw :: c_int"
        );
    }

    #[test]
    fn std_string_only_with_its_own_arguments() {
        let string = |spelling: &str| -> Type {
            let spelling = syn::LitStr::new(spelling, proc_macro2::Span::call_site());
            parse_quote! {
                root::std::deque<
                    __bindgen_marker_CppName<root::std::__cxx11::basic_string<
                        __bindgen_marker_CppName<::std::os::raw::c_char, "char">
                    >, #spelling>
                >
            }
        };
        assert_eq!(
            element(string(
                "std::basic_string<char, std::char_traits<char>, std::allocator<char>>"
            )),
            "root :: std :: string"
        );
        assert_eq!(
            element(string(
                "std::basic_string<char, Traits, std::allocator<char>>"
            )),
            "root :: std :: __cxx11 :: basic_string < __bindgen_marker_CppName < :: std :: os :: raw :: c_char , \"char\" > >"
        );
    }

    #[test]
    fn element_of_an_instantiation_written_in_full() {
        assert_eq!(
            element(parse_quote! {
                root::std::deque<root::Item, root::std::allocator<root::Item>>
            }),
            "root :: Item"
        );
        assert_eq!(
            element(parse_quote! {
                root::std::list<root::std::string>
            }),
            "root :: std :: string"
        );
        assert!(element_of(&parse_quote! { root::std::list }).is_none());
    }
}
