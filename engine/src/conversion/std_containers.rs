// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The standard containers whose bound instantiations get operations with no
//! directive, and what autocxx knows about each, and `std::pair`, whose bound
//! instantiations get accessors for their members.
//!
//! Keyed by the template's name with the standard library's inline
//! namespaces already removed. The element is the first template argument,
//! or for `std::multimap` and `std::unordered_multimap` the pair
//! `std::pair<const arg0, arg1>`; the comparator, hash, key equality and
//! allocator stay part of the instantiation's identity, and iteration never
//! looks at them. The methods taking a key look at the functors, the methods
//! changing the container at the allocator. A pair's members are its two
//! arguments.
//!
//! Not in the table: `std::vector` (cxx's `CxxVector`), `std::array` (an
//! array), `std::map` and `std::unordered_map` (their own surface),
//! `std::tuple`, `std::queue`, `std::stack` and `std::priority_queue` (no `begin` and
//! `end`), `std::basic_string` other than `std::string`, `std::span` and
//! `std::initializer_list` (they do not own what they view, so borrowing one
//! says nothing about the storage), `std::valarray` and `std::optional`.

use indexmap::set::IndexSet as HashSet;
use syn::{GenericArgument, PathArguments, Type};

use super::{
    api::{movable_statement, InsertedValue, MappedClass, WRAPPED_KEY},
    parse::cpp_name_parts,
    type_helpers::unwrap_const,
};
use crate::types::QualifiedName;

/// What autocxx made of the element of a container in the table. See
/// [`super::api::Api::ConcreteType`]'s `std_container`.
#[derive(Debug, Clone)]
pub(crate) struct StdContainerFacts {
    pub(crate) container: StdContainer,
    /// The element as the bridge spells it, or why iteration is withheld.
    /// For a pair, its `first` member, or why `first()` is withheld.
    pub(crate) element: Result<ContainerElement, Withheld>,
    /// For a pair, its `second` member, or why `second()` is withheld; `None`
    /// for a container.
    pub(crate) second: Option<Result<ContainerElement, Withheld>>,
    /// For a keyed container, its key, or why the methods taking one are
    /// withheld; `None` otherwise. Not an element: nothing is kept or
    /// withheld for it but those methods.
    pub(crate) key: Option<Result<LookupKey, Withheld>>,
    /// For a sequence, the element, and for a multimap, the mapped type, as
    /// the methods adding one take it, or why they are withheld; `None`
    /// otherwise.
    pub(crate) value: Option<Result<LookupKey, Withheld>>,
    /// What removing an element destroys, converted: the element, a
    /// multimap's key and mapped type or a pair's members. Kept whatever
    /// becomes of iteration and accessors, and no dependency of anything.
    pub(crate) parts: Vec<Result<ContainerElement, Withheld>>,
    /// Whether the allocator is `std::allocator` of the element, or why
    /// autocxx cannot tell; `Ok` for a pair.
    pub(crate) allocator: Result<(), Withheld>,
    /// Whether C++ may destroy every part, or why autocxx does not know that
    /// it may: settled from [`Self::parts`] before garbage collection, as a
    /// map's mapped class is, and `None` until then.
    pub(crate) destruction: Option<Result<(), Withheld>>,
}

/// The key the methods of a keyed container take, or the element or mapped
/// value the methods adding one take, converted.
#[derive(Debug, Clone)]
pub(crate) struct LookupKey {
    pub(crate) ty: Box<crate::minisyn::Type>,
    /// Whether it is `std::string`, which a Rust string may stand for.
    pub(crate) string: bool,
    /// Every name its conversion met: built-in types, whose C typedefs the
    /// generated C++ may need.
    pub(crate) deps: HashSet<QualifiedName>,
    /// For an element or mapped value which may be a class, what it allows;
    /// `None` for anything else.
    pub(crate) class: Option<Box<ClassValue>>,
}

impl LookupKey {
    /// How the methods adding it take it, once they are generated.
    pub(crate) fn form(&self) -> InsertedValue {
        if self.class.is_some() {
            InsertedValue::Moved
        } else if self.string {
            InsertedValue::ByReference
        } else {
            InsertedValue::ByValue
        }
    }
}

/// An element or mapped value of a class type, which the methods adding one
/// move in from a `UniquePtr` where `movable!` names the class.
#[derive(Debug, Clone)]
pub(crate) struct ClassValue {
    /// The class, as the conversion named it.
    pub(crate) name: QualifiedName,
    /// Its C++ spelling, for messages and `movable!`.
    pub(crate) cpp: String,
    /// Whether it is a sequence's element or a multimap's mapped type.
    pub(crate) role: &'static str,
    /// What `movable!` and its destructor allow, as for a map's mapped
    /// class: settled before garbage collection, and
    /// [`MappedClass::Unsettled`] until then.
    pub(crate) insertion: MappedClass,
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
    /// The element, or each member of a pair, with what an operation over it
    /// is called in Rust.
    pub(crate) fn members(
        &self,
    ) -> impl Iterator<Item = (&'static str, &Result<ContainerElement, Withheld>)> {
        let first = match self.container {
            StdContainer::Pair => "first",
            _ => "iter",
        };
        std::iter::once((first, &self.element))
            .chain(self.second.as_ref().map(|second| ("second", second)))
    }

    /// [`Self::members`], to be withheld.
    pub(crate) fn members_mut(
        &mut self,
    ) -> impl Iterator<Item = &mut Result<ContainerElement, Withheld>> {
        std::iter::once(&mut self.element).chain(self.second.as_mut())
    }

    /// The names iteration or a pair's accessors need, while they stand.
    pub(crate) fn element_deps(&self) -> impl Iterator<Item = &QualifiedName> {
        self.members()
            .filter_map(|(_, member)| member.as_ref().ok())
            .flat_map(|element| element.deps.iter())
    }

    /// The names the methods taking a key need, while they stand.
    pub(crate) fn key_deps(&self) -> impl Iterator<Item = &QualifiedName> {
        self.key
            .iter()
            .filter_map(|key| key.as_ref().ok())
            .flat_map(|key| key.deps.iter())
    }

    /// The names the methods adding an element to a sequence need, while
    /// they stand.
    pub(crate) fn value_deps(&self) -> impl Iterator<Item = &QualifiedName> {
        self.value
            .iter()
            .filter_map(|value| value.as_ref().ok())
            .flat_map(|value| value.deps.iter())
    }

    /// What the methods taking a key or an element take: the key of a keyed
    /// container, the element of a sequence.
    pub(crate) fn operand(&self) -> Option<&Result<LookupKey, Withheld>> {
        self.key.as_ref().or(self.value.as_ref())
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
    /// The element is a template instantiation, spelled so, which nothing
    /// else in the block binds.
    UnboundInstantiation(String),
    /// Binding the element would bind this template instantiation, spelled
    /// so, which nothing else in the block binds.
    ElementNeedsInstantiation(String, String),
    /// A standard container cannot store the element.
    UnstorableElement(String, &'static str),
    /// The container has no `size()`.
    NoSize(&'static str),
    /// A template argument is only declared.
    IncompleteArgument(String),
    /// The `unsafe_references_wrapped` safety policy.
    WrappedReferences,
    /// The `unsafe_references_wrapped` safety policy, for a method taking a
    /// key.
    WrappedKey,
    /// The type already has something of this name in Rust.
    MethodClash(&'static str),
    /// Another item already has the name the iterator type would take.
    IteratorNameClash(String),
    /// A pair's member is a reference.
    ReferenceMember,
    /// A pair's member is `volatile`.
    VolatileMember,
    /// This, about the pair's member of this name rather than a container's
    /// element.
    PairMember(&'static str, Box<Withheld>),
    /// The key is not a type the methods taking a key take.
    UnsupportedKey(String),
    /// autocxx turned the key down, for this reason.
    KeyNotGenerated(String, String),
    /// The comparator, hasher or key equality, by its role and spelled so, is
    /// not the standard library's `std::<default>` of the key.
    UserFunctor {
        role: &'static str,
        functor: String,
        default: &'static str,
    },
    /// Whether the comparator, hasher or key equality, by its role and
    /// spelled so, is `std::<default>` of the key cannot be read.
    UnreadableFunctor {
        role: &'static str,
        functor: String,
        default: &'static str,
    },
    /// `iter`, which this walks the container through, is withheld, for this
    /// reason.
    NeedsIter(Box<Withheld>),
    /// The comparator or key equality, by its role, is the transparent
    /// `std::<default><void>`.
    TransparentFunctor {
        role: &'static str,
        default: &'static str,
    },
    /// The allocator, spelled so, is not `std::allocator` of the element.
    UserAllocator(String),
    /// Whether the allocator, spelled so, is `std::allocator` of the element
    /// cannot be read.
    UnreadableAllocator(String),
    /// Removing an element destroys this type, which autocxx does not know
    /// C++ may destroy, for this reason.
    Undestroyable(String, String),
    /// Removing an element destroys this class, which C++ gives no
    /// destructor anyone may call, for this reason: unlike
    /// [`Self::Undestroyable`], known not to compile.
    NoDestructor(String, String),
    /// The `unsafe_references_wrapped` safety policy, for a method changing
    /// the container.
    WrappedMutation,
    /// The element is not a type the methods adding one take.
    UnsupportedValue(String),
    /// A multimap's mapped type is not a type `insert` takes.
    UnsupportedMapped(String),
    /// The element or mapped value, a `role`, is a class no `movable!`
    /// names.
    UnnamedClassValue {
        role: &'static str,
        class: String,
    },
    /// The element or mapped value is a class `movable!` names, which
    /// autocxx cannot move in, for this reason.
    UnmovableClassValue {
        role: &'static str,
        class: String,
        why: String,
    },
    /// The element or mapped value is a class no `movable!` names, which
    /// autocxx could not move in either, for this reason.
    UninsertableClassValue {
        role: &'static str,
        class: String,
        why: String,
    },
    /// The element or mapped value is a class `movable!` names, which
    /// nothing else in the block binds.
    UnboundClassValue {
        role: &'static str,
        class: String,
    },
}

impl Withheld {
    /// `why`, about a pair's member `member`: what is wrong with one member
    /// is said of that member, anything else as it is.
    pub(crate) fn of_pair_member(member: &'static str, why: Withheld) -> Withheld {
        match why {
            Self::PairMember(..)
            | Self::IncompleteArgument(_)
            | Self::WrappedReferences
            | Self::MethodClash(_) => why,
            _ => Self::PairMember(member, Box::new(why)),
        }
    }

    fn fmt_pair_member(&self, member: &str, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EnumElement(element) => write!(
                f,
                "its member {member}, {element}, is an enum, and a Rust reference to an enum must point at one of its variants, which C++ does not promise"
            ),
            Self::PointerElement => write!(f, "its member {member} is a pointer"),
            Self::ArrayElement => write!(f, "its member {member} is an array"),
            Self::CharacterElement => write!(f, "its member {member} is a character"),
            Self::IncompleteElement(element) => write!(
                f,
                "its member {member}, {element}, is only declared by the headers this block includes"
            ),
            Self::ElementNotGenerated(element, why) => write!(
                f,
                "autocxx could not generate bindings for its member {member}, {element}: {why}"
            ),
            Self::NonPublicElement => write!(
                f,
                "its member {member} is of a protected or private member type of a class"
            ),
            Self::UnsupportedElement(element) => write!(
                f,
                "its member {member}, {element}, is not a type autocxx hands out a reference to"
            ),
            Self::UnboundElement(element) => write!(
                f,
                "its member {member}, {element}, is not otherwise bound by this include_cpp! block: name it in generate!, or take it from another block with extern_cpp_type!"
            ),
            Self::ElementNeedsUnbound(element, needs) => write!(
                f,
                "its member {member}, {element}, needs {needs}, which is not otherwise bound by this include_cpp! block: name it in generate!, or take it from another block with extern_cpp_type!"
            ),
            Self::UnboundInstantiation(element) => write!(
                f,
                "its member {member}, {element}, is not otherwise bound by this include_cpp! block: name it in concrete!"
            ),
            Self::ElementNeedsInstantiation(element, needs) => write!(
                f,
                "its member {member}, {element}, needs {needs}, which is not otherwise bound by this include_cpp! block: name it in concrete!"
            ),
            Self::UnstorableElement(element, why) => write!(
                f,
                "its member {member}, {element}, {why}, so a pair cannot hold one"
            ),
            Self::ReferenceMember => write!(
                f,
                "its member {member} is a reference, and borrowing the pair says nothing about what that refers to"
            ),
            Self::VolatileMember => write!(
                f,
                "its member {member} is volatile, which a Rust reference cannot refer to"
            ),
            Self::NoSize(_)
            | Self::IncompleteArgument(_)
            | Self::WrappedReferences
            | Self::WrappedKey
            | Self::MethodClash(_)
            | Self::IteratorNameClash(_)
            | Self::PairMember(..)
            | Self::UnsupportedKey(_)
            | Self::KeyNotGenerated(..)
            | Self::UserFunctor { .. }
            | Self::UnreadableFunctor { .. }
            | Self::NeedsIter(_)
            | Self::TransparentFunctor { .. }
            | Self::UserAllocator(_)
            | Self::UnreadableAllocator(_)
            | Self::Undestroyable(..)
            | Self::NoDestructor(..)
            | Self::WrappedMutation
            | Self::UnsupportedValue(_)
            | Self::UnsupportedMapped(_)
            | Self::UnnamedClassValue { .. }
            | Self::UnmovableClassValue { .. }
            | Self::UninsertableClassValue { .. }
            | Self::UnboundClassValue { .. } => std::fmt::Display::fmt(self, f),
        }
    }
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
            Self::UnboundInstantiation(element) => write!(
                f,
                "its element {element} is not otherwise bound by this include_cpp! block: name it in concrete!"
            ),
            Self::ElementNeedsInstantiation(element, needs) => write!(
                f,
                "its element {element} needs {needs}, which is not otherwise bound by this include_cpp! block: name it in concrete!"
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
            Self::WrappedKey => f.write_str(WRAPPED_KEY),
            Self::MethodClash(method) => write!(f, "it already has a method called {method} in Rust"),
            Self::IteratorNameClash(name) => write!(
                f,
                "the iterator type would be called {name}, which another item is already called"
            ),
            Self::ReferenceMember => write!(f, "a member is a reference"),
            Self::VolatileMember => write!(f, "a member is volatile"),
            Self::PairMember(member, why) => why.fmt_pair_member(member, f),
            Self::UnsupportedKey(key) => write!(
                f,
                "its key {key} is none of bool, std::string and the integer types other than char"
            ),
            Self::KeyNotGenerated(key, why) => write!(
                f,
                "autocxx could not generate bindings for its key {key}: {why}"
            ),
            Self::UserFunctor {
                role,
                functor,
                default,
            } => write!(
                f,
                "its {role} {functor} is not std::{default} of the key type, the only one autocxx knows cannot throw"
            ),
            Self::UnreadableFunctor {
                role,
                functor,
                default,
            } => write!(
                f,
                "autocxx cannot tell whether its {role} {functor} is std::{default} of the key type, the only one autocxx knows cannot throw"
            ),
            Self::NeedsIter(why) => write!(
                f,
                "it needs iter, which autocxx has not generated, because {why}"
            ),
            Self::TransparentFunctor { role, default } => write!(
                f,
                "its {role} is the transparent std::{default}<void>, and keys are looked up only through std::{default} of the key type"
            ),
            Self::UserAllocator(allocator) => write!(
                f,
                "its allocator {allocator} is not std::allocator of its element type, and changing the container runs the allocator's code, which autocxx cannot see"
            ),
            Self::UnreadableAllocator(allocator) => write!(
                f,
                "autocxx cannot tell whether its allocator {allocator} is std::allocator of its element type"
            ),
            Self::Undestroyable(ty, why) | Self::NoDestructor(ty, why) => write!(
                f,
                "removing an element destroys a value of type {ty}, which autocxx does not know C++ may destroy: {why}"
            ),
            Self::WrappedMutation => write!(
                f,
                "the unsafe_references_wrapped safety policy can hand the container out as a CppMutRef, which does not borrow it exclusively, so the methods changing it are withheld, as a map's are"
            ),
            Self::UnsupportedValue(element) => write!(
                f,
                "its element {element} is none of bool, float, double, std::string and the integer types other than char"
            ),
            Self::UnsupportedMapped(mapped) => write!(
                f,
                "its mapped type {mapped} is none of bool, float, double, std::string and the integer types other than char"
            ),
            Self::UnnamedClassValue { role, class } => write!(
                f,
                "its {role} `{class}` is a class, which autocxx moves into the container from a UniquePtr only where {}",
                movable_statement(class, false)
            ),
            Self::UnmovableClassValue { role, class, why } => write!(
                f,
                "its {role} `{class}` is named by movable!, but autocxx cannot move it into the container: {why}"
            ),
            Self::UninsertableClassValue { role, class, why } => write!(
                f,
                "its {role} `{class}` is a class autocxx cannot move into the container: {why}"
            ),
            Self::UnboundClassValue { role, class } => write!(
                f,
                "its {role} `{class}` is named by movable!, but nothing else in this block binds the class, and a container never binds one by itself: name it in generate!"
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
    /// Elements are `std::pair<const arg0, arg1>`.
    Multimap,
    UnorderedMultimap,
    /// Gets `first` and `second`, not a container's operations.
    Pair,
}

const TABLE: &[(StdContainer, &str)] = &[
    (StdContainer::Set, "std::set"),
    (StdContainer::Multiset, "std::multiset"),
    (StdContainer::UnorderedSet, "std::unordered_set"),
    (StdContainer::UnorderedMultiset, "std::unordered_multiset"),
    (StdContainer::List, "std::list"),
    (StdContainer::Deque, "std::deque"),
    (StdContainer::ForwardList, "std::forward_list"),
    (StdContainer::Multimap, "std::multimap"),
    (StdContainer::UnorderedMultimap, "std::unordered_multimap"),
    (StdContainer::Pair, "std::pair"),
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

    /// Whether it is a sequence: `std::list`, `std::deque` and
    /// `std::forward_list`.
    pub(crate) fn is_sequence(self) -> bool {
        matches!(self, Self::List | Self::Deque | Self::ForwardList)
    }

    /// Whether its element pairs a key with a mapped value: the multimaps.
    pub(crate) fn has_mapped(self) -> bool {
        matches!(self, Self::Multimap | Self::UnorderedMultimap)
    }

    /// Whether it finds elements by key: the sets and the multimaps.
    pub(crate) fn is_keyed(self) -> bool {
        matches!(
            self,
            Self::Set
                | Self::Multiset
                | Self::UnorderedSet
                | Self::UnorderedMultiset
                | Self::Multimap
                | Self::UnorderedMultimap
        )
    }

    /// Whether it may hold several elements with one key.
    pub(crate) fn is_multi(self) -> bool {
        matches!(
            self,
            Self::Multiset | Self::UnorderedMultiset | Self::Multimap | Self::UnorderedMultimap
        )
    }

    /// Whether it finds a key by its hash and key equality rather than by
    /// ordering.
    pub(crate) fn is_hashed(self) -> bool {
        matches!(
            self,
            Self::UnorderedSet | Self::UnorderedMultiset | Self::UnorderedMultimap
        )
    }

    /// The template argument holding the comparator, or the hasher with the
    /// key equality after it: after the key, and a multimap's mapped type.
    fn first_functor(self) -> usize {
        match self {
            Self::Multimap | Self::UnorderedMultimap => 2,
            _ => 1,
        }
    }

    /// The template argument holding the allocator: after the element, or
    /// the comparator, or the hasher and key equality.
    fn allocator_index(self) -> usize {
        match self {
            Self::List | Self::Deque | Self::ForwardList => 1,
            _ if self.is_hashed() => self.first_functor() + 2,
            _ => self.first_functor() + 1,
        }
    }

    /// The methods changing the container it gets, in the order its
    /// documentation lists them.
    pub(crate) fn mutators(self) -> &'static [Mutator] {
        match self {
            Self::Set | Self::UnorderedSet => &[Mutator::TryInsert, Mutator::Erase, Mutator::Clear],
            Self::Multiset | Self::UnorderedMultiset => {
                &[Mutator::Insert, Mutator::Erase, Mutator::Clear]
            }
            Self::Multimap | Self::UnorderedMultimap => {
                &[Mutator::Insert, Mutator::Erase, Mutator::Clear]
            }
            Self::List | Self::Deque => &[
                Mutator::PushBack,
                Mutator::PushFront,
                Mutator::PopBack,
                Mutator::PopFront,
                Mutator::Clear,
            ],
            Self::ForwardList => &[Mutator::PushFront, Mutator::PopFront, Mutator::Clear],
            Self::Pair => &[],
        }
    }

    /// Why a shared borrow of the container keeps the references iteration
    /// hands out valid, beyond the borrow itself: what could otherwise move
    /// or free an element, and why it cannot run.
    pub(crate) fn storage_note(self) -> &'static str {
        match self {
            Self::Deque => {
                "No operation invalidating element storage or iterators can run during the borrow."
            }
            Self::UnorderedSet | Self::UnorderedMultiset | Self::UnorderedMultimap => {
                "A rehash would invalidate the cursor, not the references, and cannot run \
                 during the borrow either."
            }
            Self::Set | Self::Multiset | Self::Multimap | Self::List | Self::ForwardList => {
                "Each element stays in its node until it is erased, which cannot happen \
                 during the borrow."
            }
            Self::Pair => "Its members are subobjects of it.",
        }
    }
}

/// A method changing a container in the table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mutator {
    /// A key no element has yet, into a set.
    TryInsert,
    /// A key, into a container which may hold it more than once.
    Insert,
    /// Every element with a key.
    Erase,
    Clear,
    /// An element, at one end of a sequence.
    PushBack,
    PushFront,
    /// The element at one end of a sequence, if there is one.
    PopBack,
    PopFront,
}

/// How a [`Mutator`] takes the key or the element.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Operand {
    /// By value, a `std::string` as any `autocxx::StringParam`.
    Inserted,
    /// By reference, a `std::string` as any `autocxx::StringParam`.
    Looked,
}

impl Mutator {
    /// The Rust method.
    pub(crate) fn method(self) -> &'static str {
        match self {
            Self::TryInsert => "try_insert",
            Self::Insert => "insert",
            Self::Erase => "erase",
            Self::Clear => "clear",
            Self::PushBack => "push_back",
            Self::PushFront => "push_front",
            Self::PopBack => "pop_back",
            Self::PopFront => "pop_front",
        }
    }

    /// How it takes the key or the element, if it takes one.
    pub(crate) fn operand(self) -> Option<Operand> {
        match self {
            Self::TryInsert | Self::Insert | Self::PushBack | Self::PushFront => {
                Some(Operand::Inserted)
            }
            Self::Erase => Some(Operand::Looked),
            Self::Clear | Self::PopBack | Self::PopFront => None,
        }
    }

    /// Whether it destroys elements.
    pub(crate) fn destroys(self) -> bool {
        matches!(
            self,
            Self::Erase | Self::Clear | Self::PopBack | Self::PopFront
        )
    }
}

/// The template argument `index` of `rs_definition`, an instantiation of a
/// template in the table as autocxx named it, and its C++ spelling for
/// messages: the argument without a top-level `const`, `std::string` as the
/// typedef autocxx recognises. The first is a container's element. Arguments
/// are `__bindgen_marker_CppName`s where the instantiation was completed and
/// plain types where it was written in full.
pub(crate) fn argument_of(rs_definition: &Type, index: usize) -> Option<(Type, String)> {
    Some(normalized(raw_argument(rs_definition, index)?))
}

/// The template argument `argument` as [`argument_of`] reads it.
fn normalized(argument: &Type) -> (Type, String) {
    let mut element = argument;
    let mut spelling = None;
    loop {
        if let Some((ty, written)) = cpp_name_parts(element) {
            spelling = Some(written);
            element = ty;
            continue;
        }
        match element {
            Type::Path(path) => match unwrap_const(path) {
                Some(inner) => {
                    spelling = spelling.map(|written| without_top_level_const(&written));
                    element = inner;
                }
                None => break,
            },
            _ => break,
        }
    }
    let spelling = match (spelling, element) {
        (Some(spelling), ty) if is_std_string(ty, &spelling) => {
            return (
                syn::parse_quote! { root::std::string },
                "std::string".into(),
            )
        }
        (Some(spelling), _) => spelling,
        (None, Type::Path(path)) if path.qself.is_none() => {
            QualifiedName::from_type_path(path).to_cpp_name()
        }
        (None, _) => quote::ToTokens::to_token_stream(element).to_string(),
    };
    (element.clone(), spelling)
}

/// The Rust primitives a converted key may be: `bool`, and the integers
/// bindgen names the fixed-width integer types by.
const KEY_PRIMITIVES: &[&str] = &[
    "bool", "i8", "u8", "i16", "u16", "i32", "u32", "i64", "u64", "isize", "usize",
];

/// The integers `std::os::raw` and `autocxx` name by their C++ type, but
/// `c_char`.
pub(crate) const C_INTEGERS: &[&str] = &[
    "c_schar",
    "c_uchar",
    "c_short",
    "c_ushort",
    "c_int",
    "c_uint",
    "c_long",
    "c_ulong",
    "c_longlong",
    "c_ulonglong",
];

/// What a converted key is, if the methods taking a key take it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyKind {
    Bool,
    /// An integer bindgen named by a fixed-width Rust primitive, whose C++
    /// type the name does not say.
    FixedWidth,
    /// An integer named by its C++ type.
    CInteger,
    String,
}

fn key_kind(key: &Type) -> Option<KeyKind> {
    let Type::Path(typ) = key else {
        return None;
    };
    if !is_plain_path(key) {
        return None;
    }
    let idents: Vec<String> = typ
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect();
    match idents
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["bool"] if typ.path.leading_colon.is_none() => Some(KeyKind::Bool),
        [primitive] if typ.path.leading_colon.is_none() && KEY_PRIMITIVES.contains(primitive) => {
            Some(KeyKind::FixedWidth)
        }
        ["autocxx", integer] if C_INTEGERS.contains(integer) => Some(KeyKind::CInteger),
        ["cxx", "CxxString"] => Some(KeyKind::String),
        _ => None,
    }
}

/// Whether `ty` is a path with no template arguments, which converting
/// manufactures nothing for.
fn is_plain_path(ty: &Type) -> bool {
    matches!(ty, Type::Path(typ) if typ.qself.is_none()
        && typ.path.segments.iter().all(|s| s.arguments.is_empty()))
}

/// The key of `rs_definition`, an instantiation of the keyed `container` as
/// autocxx named it, converted, and whether it is `std::string`; or why the
/// methods taking a key are withheld. A key is `bool`, an integer but plain
/// `char`, or `std::string`, found through the standard library's own
/// `std::less`, or `std::hash` and `std::equal_to`, of it, none of which
/// throws. An omitted functor is that default.
///
/// The key and each functor's argument are judged as `convert` converts
/// them, typedefs followed: the key is then the type iteration hands it out
/// as, and an instantiation completed reads as one written in full does.
pub(crate) fn lookup_key(
    rs_definition: &Type,
    container: StdContainer,
    convert: &mut dyn FnMut(&Type) -> Result<Type, String>,
) -> Result<(Type, bool), Withheld> {
    let (key, cpp) = argument_of(rs_definition, 0).ok_or_else(|| {
        Withheld::UnsupportedKey(quote::ToTokens::to_token_stream(rs_definition).to_string())
    })?;
    if !is_plain_path(&key) {
        return Err(Withheld::UnsupportedKey(cpp));
    }
    let key = convert(&key).map_err(|why| Withheld::KeyNotGenerated(cpp.clone(), why))?;
    let Some(kind) = key_kind(&key) else {
        return Err(Withheld::UnsupportedKey(cpp));
    };
    let functors: &[(&'static str, &'static str)] = if container.is_hashed() {
        &[("hasher", "hash"), ("key equality", "equal_to")]
    } else {
        &[("comparator", "less")]
    };
    for (offset, (role, default)) in functors.iter().enumerate() {
        if let Some(functor) = raw_argument(rs_definition, container.first_functor() + offset) {
            check_functor(functor, role, default, (&key, kind), convert)?;
        }
    }
    Ok((key, kind == KeyKind::String))
}

/// What [`inserted_value`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InsertedKind {
    /// `bool`, an integer but plain `char`, `float` or `double`.
    Scalar,
    String,
    /// A path outside `std` which may name a class, spelled so in C++; what
    /// it names is settled against the block's items.
    Class(String),
}

/// The element of `rs_definition`, a sequence as autocxx named it, or its
/// mapped type for a multimap, as the methods adding one take it: converted
/// as iteration's element is, and what kind of type it is; or why they are
/// withheld. It is `bool`, an integer but plain `char`, `float`, `double`,
/// `std::string` or a path which may name a class.
pub(crate) fn inserted_value(
    rs_definition: &Type,
    container: StdContainer,
    convert: &mut dyn FnMut(&Type) -> Result<Type, String>,
) -> Result<(Type, InsertedKind), Withheld> {
    let (index, unsupported): (usize, fn(String) -> Withheld) = if container.has_mapped() {
        (1, Withheld::UnsupportedMapped)
    } else {
        (0, Withheld::UnsupportedValue)
    };
    let (value, cpp) = argument_of(rs_definition, index)
        .ok_or_else(|| unsupported(quote::ToTokens::to_token_stream(rs_definition).to_string()))?;
    if !is_plain_path(&value) {
        return Err(unsupported(cpp));
    }
    let value = convert(&value).map_err(|why| Withheld::ElementNotGenerated(cpp.clone(), why))?;
    let floating = matches!(&value, Type::Path(typ) if typ.path.leading_colon.is_none()
        && (typ.path.is_ident("f32") || typ.path.is_ident("f64")));
    let outside_std = matches!(&value, Type::Path(typ) if typ.path.leading_colon.is_none()
        && typ.path.segments.len() > 1
        && typ.path.segments.first().is_some_and(|s| s.ident == "root" || s.ident == "output")
        && typ.path.segments.iter().nth(1).is_some_and(|s| s.ident != "std"));
    match key_kind(&value) {
        Some(KeyKind::String) => Ok((value, InsertedKind::String)),
        Some(_) => Ok((value, InsertedKind::Scalar)),
        None if floating => Ok((value, InsertedKind::Scalar)),
        None if outside_std => Ok((value, InsertedKind::Class(cpp))),
        None => Err(unsupported(cpp)),
    }
}

/// Whether `functor`, the `role` argument, is `std::<default><key>`, its
/// argument converted as the key was.
fn check_functor(
    functor: &Type,
    role: &'static str,
    default: &'static str,
    (key, kind): (&Type, KeyKind),
    convert: &mut dyn FnMut(&Type) -> Result<Type, String>,
) -> Result<(), Withheld> {
    let (unmarked, spelling) = spelled(functor);
    let user = || Withheld::UserFunctor {
        role,
        functor: spelling.clone(),
        default,
    };
    let unreadable = || Withheld::UnreadableFunctor {
        role,
        functor: spelling.clone(),
        default,
    };
    let Some(arguments) = std_arguments(unmarked, default) else {
        return Err(user());
    };
    // bindgen may drop an argument it found unused, so a missing one says
    // nothing.
    let [argument] = arguments.as_slice() else {
        return Err(unreadable());
    };
    let (argument, _) = normalized(argument);
    if is_void(&argument) {
        return Err(match default {
            "hash" => user(),
            _ => Withheld::TransparentFunctor { role, default },
        });
    }
    if !is_plain_path(&argument) {
        return Err(unreadable());
    }
    let argument = convert(&argument).map_err(|_| unreadable())?;
    match same_type(&argument, key, Some(kind)) {
        Some(true) => Ok(()),
        Some(false) => Err(user()),
        None => Err(unreadable()),
    }
}

/// Whether `ty`, converted, is `other`, of kind `kind`: `None` where that
/// cannot be told, as `u32` and `c_uint` may or may not be one C++ type.
fn same_type(ty: &Type, other: &Type, kind: Option<KeyKind>) -> Option<bool> {
    let tokens = |ty: &Type| quote::ToTokens::to_token_stream(ty).to_string();
    if tokens(ty) == tokens(other) {
        return Some(true);
    }
    match (kind, key_kind(ty)) {
        (Some(KeyKind::FixedWidth), Some(KeyKind::CInteger))
        | (Some(KeyKind::CInteger), Some(KeyKind::FixedWidth)) => None,
        _ => Some(false),
    }
}

/// `ty` without the markers naming it in C++, and its first C++ spelling, or
/// its path's where it has none.
fn spelled(ty: &Type) -> (&Type, String) {
    let mut unmarked = ty;
    let mut spelling = None;
    while let Some((ty, written)) = cpp_name_parts(unmarked) {
        spelling.get_or_insert(written);
        unmarked = ty;
    }
    let spelling = spelling.unwrap_or_else(|| match unmarked {
        Type::Path(path) if path.qself.is_none() => {
            QualifiedName::from_type_path(path).to_cpp_name()
        }
        _ => quote::ToTokens::to_token_stream(unmarked).to_string(),
    });
    (unmarked, spelling)
}

/// The type arguments of `ty`, if it is `std::<template>` with or without
/// any.
pub(crate) fn std_arguments<'a>(ty: &'a Type, template: &str) -> Option<Vec<&'a Type>> {
    let Type::Path(typ) = ty else {
        return None;
    };
    if typ.qself.is_some()
        || !typ
            .path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .eq(["root", "std", template])
    {
        return None;
    }
    Some(template_arguments(ty))
}

/// The type arguments of the last segment of `ty`.
pub(crate) fn template_arguments(ty: &Type) -> Vec<&Type> {
    let Type::Path(typ) = ty else {
        return Vec::new();
    };
    match typ.path.segments.last().map(|s| &s.arguments) {
        Some(PathArguments::AngleBracketed(args)) => args
            .args
            .iter()
            .filter_map(|arg| match arg {
                GenericArgument::Type(ty) => Some(ty),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Whether the allocator of `rs_definition`, an instantiation of
/// `container` as autocxx named it, is `std::allocator` of the element:
/// omitted, or spelled so over the element, `std::pair<const K, V>` for a
/// multimap. Arguments are judged as `convert` converts them, typedefs
/// followed, as for a key's functors.
pub(crate) fn check_allocator(
    rs_definition: &Type,
    container: StdContainer,
    convert: &mut dyn FnMut(&Type) -> Result<Type, String>,
) -> Result<(), Withheld> {
    let Some(allocator) = raw_argument(rs_definition, container.allocator_index()) else {
        return Ok(());
    };
    let (unmarked, spelling) = spelled(allocator);
    let user = || Withheld::UserAllocator(spelling.clone());
    let unreadable = || Withheld::UnreadableAllocator(spelling.clone());
    let Some(arguments) = std_arguments(unmarked, "allocator") else {
        return Err(user());
    };
    let [argument] = arguments.as_slice() else {
        return Err(unreadable());
    };
    let mut same = |argument: &Type, index: usize| -> Result<(), Withheld> {
        let element = raw_argument(rs_definition, index).ok_or_else(unreadable)?;
        let (element, _) = normalized(element);
        let (argument, _) = normalized(argument);
        let element = convert(&element).map_err(|_| unreadable())?;
        let argument = convert(&argument).map_err(|_| unreadable())?;
        match same_type(&argument, &element, key_kind(&element)) {
            Some(true) => Ok(()),
            Some(false) => Err(user()),
            None => Err(unreadable()),
        }
    };
    match container {
        StdContainer::Multimap | StdContainer::UnorderedMultimap => {
            let (pair, _) = spelled(argument);
            let Some(members) = std_arguments(pair, "pair") else {
                return Err(user());
            };
            let [key, value] = members.as_slice() else {
                return Err(unreadable());
            };
            same(key, 0)?;
            same(value, 1)
        }
        _ => same(argument, 0),
    }
}

/// Whether `ty` is the builtin `void`, not a class named `c_void`.
pub(crate) fn is_void(ty: &Type) -> bool {
    matches!(ty, Type::Path(typ) if typ.qself.is_none()
        && typ.path.segments.iter().map(|s| s.ident.to_string()).eq(["std", "os", "raw", "c_void"]))
}

/// `spelling` without the `const` clang writes for a type `const` in its own
/// right: before it, or after a pointer.
fn without_top_level_const(spelling: &str) -> String {
    match spelling.strip_prefix("const ") {
        Some(rest) => rest.to_string(),
        None => spelling
            .strip_suffix("const")
            .map_or(spelling, str::trim_end)
            .to_string(),
    }
}

/// The element of the multimap `rs_definition`, `std::pair<const arg0, arg1>`,
/// as a signature spelling that pair names it, and its C++ spelling for
/// messages. `std::string` is spelled so, as a signature spells it. Marked as
/// completed wherever the multimap's arguments are. The key's `const` is a
/// marker around it, which C++ is written from as for any other type.
pub(crate) fn multimap_element(rs_definition: &Type) -> Option<(Type, String)> {
    let side = |index| -> Option<(Type, String, bool)> {
        let argument = raw_argument(rs_definition, index)?;
        let (converted, spelling) = argument_of(rs_definition, index)?;
        let argument = match cpp_name_parts(argument) {
            Some((ty, written)) if is_std_string(ty, &written) => {
                syn::parse_quote! { __bindgen_marker_CppName<root::std::string, "std::string"> }
            }
            _ => argument.clone(),
        };
        Some((argument, spelling, matches!(converted, Type::Ptr(_))))
    };
    let ((key, key_spelling, pointer_key), (value, value_spelling, _)) = (side(0)?, side(1)?);
    let key_spelling = if pointer_key {
        format!("{key_spelling} const")
    } else {
        format!("const {key_spelling}")
    };
    Some((
        syn::parse_quote! { root::std::pair<__bindgen_marker_Const<#key>, #value> },
        format!("std::pair<{key_spelling}, {value_spelling}>"),
    ))
}

/// The template argument `index` of `rs_definition`, as bindgen wrote it.
pub(crate) fn raw_argument(rs_definition: &Type, index: usize) -> Option<&Type> {
    let Type::Path(typ) = rs_definition else {
        return None;
    };
    let PathArguments::AngleBracketed(args) = &typ.path.segments.last()?.arguments else {
        return None;
    };
    match args.args.iter().nth(index)? {
        GenericArgument::Type(argument) => Some(argument),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        argument_of, check_allocator, inserted_value, lookup_key, multimap_element, InsertedKind,
        Mutator, StdContainer, Withheld,
    };
    use crate::types::QualifiedName;
    use quote::ToTokens;
    use syn::{parse_quote, Type};

    fn element(ty: Type) -> String {
        argument_of(&ty, 0).unwrap().0.to_token_stream().to_string()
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
            "std::multimap",
            "std::unordered_multimap",
            "std::pair",
        ] {
            let container = StdContainer::of(&QualifiedName::new_from_cpp_name(name)).unwrap();
            assert_eq!(container.cpp_name(), name);
        }
        for name in [
            "std::vector",
            "std::map",
            "std::unordered_map",
            "std::queue",
            "std::tuple",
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
        assert!(argument_of(&parse_quote! { root::std::list }, 0).is_none());
    }

    #[test]
    fn members_of_a_pair() {
        let completed: Type = parse_quote! {
            root::std::pair<
                __bindgen_marker_CppName<__bindgen_marker_Const<::std::os::raw::c_int>, "const int">,
                __bindgen_marker_CppName<root::Item, "Item">
            >
        };
        let read = |ty: &Type, index| {
            let (ty, spelling) = argument_of(ty, index).unwrap();
            (ty.to_token_stream().to_string(), spelling)
        };
        assert_eq!(
            read(&completed, 0),
            (":: std :: os :: raw :: c_int".into(), "int".into())
        );
        assert_eq!(read(&completed, 1), ("root :: Item".into(), "Item".into()));
        assert!(argument_of(&completed, 2).is_none());
        let constant: Type = parse_quote! {
            root::std::pair<
                __bindgen_marker_CppName<__bindgen_marker_Const<*mut ::std::os::raw::c_int>, "int *const">,
                __bindgen_marker_Const<__bindgen_marker_CppName<root::std::__cxx11::basic_string<
                    __bindgen_marker_CppName<::std::os::raw::c_char, "char">
                >, "std::basic_string<char, std::char_traits<char>, std::allocator<char>>">>
            >
        };
        assert_eq!(
            read(&constant, 0),
            ("* mut :: std :: os :: raw :: c_int".into(), "int *".into())
        );
        assert_eq!(
            read(&constant, 1),
            ("root :: std :: string".into(), "std::string".into())
        );
    }

    #[test]
    fn element_of_a_multimap() {
        let element = |ty: Type| {
            let (ty, spelling) = multimap_element(&ty).unwrap();
            (ty.to_token_stream().to_string(), spelling)
        };
        let (completed, spelling) = element(parse_quote! {
            root::std::multimap<
                __bindgen_marker_CppName<::std::os::raw::c_int, "int">,
                __bindgen_marker_CppName<root::Item, "Item">,
                __bindgen_marker_CppName<root::Descending, "Descending">
            >
        });
        assert_eq!(spelling, "std::pair<const int, Item>");
        assert_eq!(
            completed,
            "root :: std :: pair < __bindgen_marker_Const < __bindgen_marker_CppName < :: std :: os :: raw :: c_int , \"int\" > > , __bindgen_marker_CppName < root :: Item , \"Item\" > >"
        );
        let (_, spelling) = element(parse_quote! {
            root::std::multimap<
                __bindgen_marker_CppName<*mut ::std::os::raw::c_int, "int *">,
                __bindgen_marker_CppName<*const ::std::os::raw::c_int, "const int *">
            >
        });
        assert_eq!(spelling, "std::pair<int * const, const int *>");
        let string: Type = parse_quote! {
            __bindgen_marker_CppName<root::std::__cxx11::basic_string<
                __bindgen_marker_CppName<::std::os::raw::c_char, "char">
            >, "std::basic_string<char, std::char_traits<char>, std::allocator<char>>">
        };
        let (named, spelling) =
            element(parse_quote! { root::std::unordered_multimap<#string, #string> });
        assert_eq!(spelling, "std::pair<const std::string, std::string>");
        assert_eq!(
            named,
            "root :: std :: pair < __bindgen_marker_Const < __bindgen_marker_CppName < root :: std :: string , \"std::string\" > > , __bindgen_marker_CppName < root :: std :: string , \"std::string\" > >"
        );
        let (written, spelling) =
            element(parse_quote! { root::std::multimap<::std::os::raw::c_int, root::Item> });
        assert_eq!(spelling, "std::pair<const int, Item>");
        assert_eq!(
            written,
            "root :: std :: pair < __bindgen_marker_Const < :: std :: os :: raw :: c_int > , root :: Item >"
        );
    }

    /// As autocxx converts: builtin integers to its own, `std::string` to
    /// `CxxString`, the typedefs `Key` and `KeyKey` to what they name.
    fn convert(ty: &Type) -> Result<Type, String> {
        let tokens = ty.to_token_stream().to_string();
        if let Some(integer) = tokens.strip_prefix(":: std :: os :: raw :: ") {
            let integer = crate::types::make_ident(integer);
            return Ok(parse_quote! { autocxx::#integer });
        }
        Ok(match tokens.as_str() {
            "root :: std :: string" => parse_quote! { cxx::CxxString },
            "root :: Key" | "root :: KeyKey" => parse_quote! { autocxx::c_int },
            "root :: Unconvertible" => return Err("it cannot be converted".into()),
            _ => ty.clone(),
        })
    }

    fn key(ty: Type, container: StdContainer) -> Result<String, Withheld> {
        lookup_key(&ty, container, &mut convert).map(|(key, _)| key.to_token_stream().to_string())
    }

    const INT: &str = "autocxx :: c_int";

    #[test]
    fn typedef_keys_read_as_what_they_name() {
        for key_type in [quote::quote! { root::Key }, quote::quote! { root::KeyKey }] {
            assert_eq!(
                key(
                    parse_quote! { root::std::multiset<#key_type, root::std::less<::std::os::raw::c_int>> },
                    StdContainer::Multiset
                ),
                Ok(INT.into())
            );
            assert_eq!(
                key(
                    parse_quote! { root::std::set<::std::os::raw::c_int, root::std::less<#key_type>> },
                    StdContainer::Set
                ),
                Ok(INT.into())
            );
        }
        assert_eq!(
            key(
                parse_quote! { root::std::set<root::Colour> },
                StdContainer::Set
            ),
            Err(Withheld::UnsupportedKey("Colour".into()))
        );
        assert_eq!(
            key(
                parse_quote! { root::std::set<root::Unconvertible> },
                StdContainer::Set
            ),
            Err(Withheld::KeyNotGenerated(
                "Unconvertible".into(),
                "it cannot be converted".into()
            ))
        );
    }

    #[test]
    fn integers_spelled_two_ways_are_not_taken_for_one() {
        let unreadable = |functor: &str| {
            Err(Withheld::UnreadableFunctor {
                role: "comparator",
                functor: functor.into(),
                default: "less",
            })
        };
        assert_eq!(
            key(
                parse_quote! { root::std::set<u32, root::std::less<::std::os::raw::c_uint>> },
                StdContainer::Set
            ),
            unreadable("std::less")
        );
        assert_eq!(
            key(
                parse_quote! {
                    root::std::set<
                        __bindgen_marker_CppName<::std::os::raw::c_uint, "unsigned int">,
                        __bindgen_marker_CppName<root::std::less<u32>, "std::less<uint32_t>">
                    >
                },
                StdContainer::Set
            ),
            unreadable("std::less<uint32_t>")
        );
        assert_eq!(
            key(
                parse_quote! { root::std::set<u32, root::std::less<u64>> },
                StdContainer::Set
            ),
            Err(Withheld::UserFunctor {
                role: "comparator",
                functor: "std::less".into(),
                default: "less",
            })
        );
    }

    #[test]
    fn keys_of_completed_instantiations() {
        assert_eq!(
            key(
                parse_quote! {
                    root::std::multiset<
                        __bindgen_marker_CppName<::std::os::raw::c_int, "int">,
                        __bindgen_marker_CppName<root::std::less<__bindgen_marker_CppName<::std::os::raw::c_int, "int">>, "std::less<int>">,
                        __bindgen_marker_CppName<root::std::allocator<__bindgen_marker_CppName<::std::os::raw::c_int, "int">>, "std::allocator<int>">
                    >
                },
                StdContainer::Multiset
            ),
            Ok(INT.into())
        );
        let string = quote::quote! {
            __bindgen_marker_CppName<root::std::__cxx11::basic_string<
                __bindgen_marker_CppName<::std::os::raw::c_char, "char">
            >, "std::basic_string<char, std::char_traits<char>, std::allocator<char>>">
        };
        assert_eq!(
            key(
                parse_quote! {
                    root::std::unordered_set<
                        #string,
                        __bindgen_marker_CppName<root::std::hash<#string>, "std::hash<std::basic_string<char, std::char_traits<char>, std::allocator<char>>>">,
                        __bindgen_marker_CppName<root::std::equal_to<#string>, "std::equal_to<std::basic_string<char, std::char_traits<char>, std::allocator<char>>>">
                    >
                },
                StdContainer::UnorderedSet
            ),
            Ok("cxx :: CxxString".into())
        );
        // A multimap's comparator follows its mapped type.
        assert_eq!(
            key(
                parse_quote! {
                    root::std::multimap<
                        __bindgen_marker_CppName<::std::os::raw::c_int, "int">,
                        __bindgen_marker_CppName<root::Item, "Item">,
                        __bindgen_marker_CppName<root::Descending, "Descending">
                    >
                },
                StdContainer::Multimap
            ),
            Err(Withheld::UserFunctor {
                role: "comparator",
                functor: "Descending".into(),
                default: "less",
            })
        );
        assert_eq!(
            key(
                parse_quote! {
                    root::std::set<
                        __bindgen_marker_CppName<::std::os::raw::c_int, "int">,
                        __bindgen_marker_CppName<root::std::less<__bindgen_marker_CppName<::std::os::raw::c_void, "void">>, "std::less<void>">
                    >
                },
                StdContainer::Set
            ),
            Err(Withheld::TransparentFunctor {
                role: "comparator",
                default: "less",
            })
        );
    }

    #[test]
    fn keys_of_instantiations_written_in_full() {
        assert_eq!(
            key(
                parse_quote! { root::std::set<::std::os::raw::c_int> },
                StdContainer::Set
            ),
            Ok(INT.into())
        );
        assert_eq!(
            key(
                parse_quote! { root::std::multimap<::std::os::raw::c_int, root::Unbound> },
                StdContainer::Multimap
            ),
            Ok(INT.into())
        );
        assert_eq!(
            key(
                parse_quote! { root::std::set<u32, root::std::less<u32>> },
                StdContainer::Set
            ),
            Ok("u32".into())
        );
        assert_eq!(
            key(
                parse_quote! { root::std::set<root::std::string, root::std::less<root::std::string>> },
                StdContainer::Set
            ),
            Ok("cxx :: CxxString".into())
        );
        assert_eq!(
            key(
                parse_quote! { root::std::multiset<::std::os::raw::c_int, root::std::less> },
                StdContainer::Multiset
            ),
            Err(Withheld::UnreadableFunctor {
                role: "comparator",
                functor: "std::less".into(),
                default: "less",
            })
        );
        assert_eq!(
            key(
                parse_quote! { root::std::set<::std::os::raw::c_int, root::std::less<::std::os::raw::c_void>> },
                StdContainer::Set
            ),
            Err(Withheld::TransparentFunctor {
                role: "comparator",
                default: "less",
            })
        );
        // A comparator over another type than the key is not the default.
        assert_eq!(
            key(
                parse_quote! { root::std::set<::std::os::raw::c_int, root::std::less<::std::os::raw::c_long>> },
                StdContainer::Set
            ),
            Err(Withheld::UserFunctor {
                role: "comparator",
                functor: "std::less".into(),
                default: "less",
            })
        );
    }

    #[test]
    fn hasher_and_key_equality_are_checked_apart() {
        let hashed = |hasher: Type, equality: Type| {
            key(
                parse_quote! { root::std::unordered_multiset<::std::os::raw::c_int, #hasher, #equality> },
                StdContainer::UnorderedMultiset,
            )
        };
        assert_eq!(
            hashed(
                parse_quote! { root::std::hash<::std::os::raw::c_int> },
                parse_quote! { root::std::equal_to<::std::os::raw::c_int> }
            ),
            Ok(INT.into())
        );
        assert_eq!(
            hashed(
                parse_quote! { root::IntHash },
                parse_quote! { root::std::equal_to<::std::os::raw::c_int> }
            ),
            Err(Withheld::UserFunctor {
                role: "hasher",
                functor: "IntHash".into(),
                default: "hash",
            })
        );
        assert_eq!(
            hashed(
                parse_quote! { root::std::hash<::std::os::raw::c_int> },
                parse_quote! { root::SameParity }
            ),
            Err(Withheld::UserFunctor {
                role: "key equality",
                functor: "SameParity".into(),
                default: "equal_to",
            })
        );
        assert_eq!(
            hashed(
                parse_quote! { root::std::hash<::std::os::raw::c_int> },
                parse_quote! { root::std::equal_to<::std::os::raw::c_void> }
            ),
            Err(Withheld::TransparentFunctor {
                role: "key equality",
                default: "equal_to",
            })
        );
        // A key equality alone, the hasher omitted, is impossible in C++;
        // the hasher alone leaves the key equality the default.
        assert_eq!(
            key(
                parse_quote! { root::std::unordered_set<::std::os::raw::c_int, root::std::hash<::std::os::raw::c_int>> },
                StdContainer::UnorderedSet
            ),
            Ok(INT.into())
        );
    }

    #[test]
    fn keys_other_than_bool_integers_and_strings_are_refused() {
        for (ty, spelling) in [
            (quote::quote! { ::std::os::raw::c_char }, "char"),
            (quote::quote! { f64 }, "double"),
            (quote::quote! { root::Item }, "Item"),
            (quote::quote! { root::Colour }, "Colour"),
            (quote::quote! { *mut ::std::os::raw::c_int }, "int *"),
        ] {
            let spelling = syn::LitStr::new(spelling, proc_macro2::Span::call_site());
            assert_eq!(
                key(
                    parse_quote! { root::std::set<__bindgen_marker_CppName<#ty, #spelling>> },
                    StdContainer::Set
                ),
                Err(Withheld::UnsupportedKey(spelling.value()))
            );
        }
        assert_eq!(
            key(parse_quote! { root::std::set<bool> }, StdContainer::Set),
            Ok("bool".into())
        );
        assert_eq!(
            key(
                parse_quote! { root::std::set<root::bool> },
                StdContainer::Set
            ),
            Err(Withheld::UnsupportedKey("bool".into()))
        );
    }

    fn allocator(ty: Type, container: StdContainer) -> Result<(), Withheld> {
        check_allocator(&ty, container, &mut convert)
    }

    #[test]
    fn std_allocator_of_the_element_in_either_spelling() {
        assert_eq!(
            allocator(
                parse_quote! {
                    root::std::set<
                        __bindgen_marker_CppName<::std::os::raw::c_int, "int">,
                        __bindgen_marker_CppName<root::std::less<__bindgen_marker_CppName<::std::os::raw::c_int, "int">>, "std::less<int>">,
                        __bindgen_marker_CppName<root::std::allocator<__bindgen_marker_CppName<::std::os::raw::c_int, "int">>, "std::allocator<int>">
                    >
                },
                StdContainer::Set
            ),
            Ok(())
        );
        assert_eq!(
            allocator(
                parse_quote! { root::std::set<::std::os::raw::c_int> },
                StdContainer::Set
            ),
            Ok(())
        );
        assert_eq!(
            allocator(
                parse_quote! { root::std::list<root::Item, root::std::allocator<root::Item>> },
                StdContainer::List
            ),
            Ok(())
        );
        assert_eq!(
            allocator(
                parse_quote! { root::std::deque<root::Key, root::std::allocator<::std::os::raw::c_int>> },
                StdContainer::Deque
            ),
            Ok(())
        );
        assert_eq!(
            allocator(
                parse_quote! {
                    root::std::unordered_multiset<
                        ::std::os::raw::c_int,
                        root::std::hash<::std::os::raw::c_int>,
                        root::std::equal_to<::std::os::raw::c_int>,
                        root::std::allocator<::std::os::raw::c_int>
                    >
                },
                StdContainer::UnorderedMultiset
            ),
            Ok(())
        );
        let string = quote::quote! {
            __bindgen_marker_CppName<root::std::__cxx11::basic_string<
                __bindgen_marker_CppName<::std::os::raw::c_char, "char">
            >, "std::basic_string<char, std::char_traits<char>, std::allocator<char>>">
        };
        assert_eq!(
            allocator(
                parse_quote! {
                    root::std::forward_list<
                        #string,
                        __bindgen_marker_CppName<root::std::allocator<#string>, "std::allocator<std::basic_string<char, std::char_traits<char>, std::allocator<char>>>">
                    >
                },
                StdContainer::ForwardList
            ),
            Ok(())
        );
    }

    #[test]
    fn a_multimaps_allocator_is_of_its_pair() {
        assert_eq!(
            allocator(
                parse_quote! {
                    root::std::multimap<
                        __bindgen_marker_CppName<::std::os::raw::c_int, "int">,
                        __bindgen_marker_CppName<root::Item, "Item">,
                        __bindgen_marker_CppName<root::std::less<__bindgen_marker_CppName<::std::os::raw::c_int, "int">>, "std::less<int>">,
                        __bindgen_marker_CppName<root::std::allocator<
                            __bindgen_marker_CppName<root::std::pair<
                                __bindgen_marker_CppName<__bindgen_marker_Const<::std::os::raw::c_int>, "const int">,
                                __bindgen_marker_CppName<root::Item, "Item">
                            >, "std::pair<const int, Item>">
                        >, "std::allocator<std::pair<const int, Item>>">
                    >
                },
                StdContainer::Multimap
            ),
            Ok(())
        );
        assert_eq!(
            allocator(
                parse_quote! {
                    root::std::unordered_multimap<
                        ::std::os::raw::c_int,
                        root::Item,
                        root::std::hash<::std::os::raw::c_int>,
                        root::std::equal_to<::std::os::raw::c_int>,
                        root::std::allocator<root::std::pair<__bindgen_marker_Const<::std::os::raw::c_int>, root::Item>>
                    >
                },
                StdContainer::UnorderedMultimap
            ),
            Ok(())
        );
        assert_eq!(
            allocator(
                parse_quote! {
                    root::std::multimap<
                        ::std::os::raw::c_int,
                        root::Item,
                        root::std::less<::std::os::raw::c_int>,
                        root::std::allocator<::std::os::raw::c_int>
                    >
                },
                StdContainer::Multimap
            ),
            Err(Withheld::UserAllocator("std::allocator".into()))
        );
    }

    #[test]
    fn other_allocators_are_refused() {
        assert_eq!(
            allocator(
                parse_quote! { root::std::list<::std::os::raw::c_int, root::Pool<::std::os::raw::c_int>> },
                StdContainer::List
            ),
            Err(Withheld::UserAllocator("Pool".into()))
        );
        assert_eq!(
            allocator(
                parse_quote! {
                    root::std::set<
                        __bindgen_marker_CppName<::std::os::raw::c_int, "int">,
                        __bindgen_marker_CppName<root::std::less<__bindgen_marker_CppName<::std::os::raw::c_int, "int">>, "std::less<int>">,
                        __bindgen_marker_CppName<root::Pool<__bindgen_marker_CppName<::std::os::raw::c_int, "int">>, "Pool<int>">
                    >
                },
                StdContainer::Set
            ),
            Err(Withheld::UserAllocator("Pool<int>".into()))
        );
        assert_eq!(
            allocator(
                parse_quote! { root::std::deque<::std::os::raw::c_int, root::std::allocator<::std::os::raw::c_long>> },
                StdContainer::Deque
            ),
            Err(Withheld::UserAllocator("std::allocator".into()))
        );
        // bindgen may drop an argument it found unused.
        assert_eq!(
            allocator(
                parse_quote! { root::std::deque<::std::os::raw::c_int, root::std::allocator> },
                StdContainer::Deque
            ),
            Err(Withheld::UnreadableAllocator("std::allocator".into()))
        );
        assert_eq!(
            allocator(
                parse_quote! { root::std::list<u32, root::std::allocator<::std::os::raw::c_uint>> },
                StdContainer::List
            ),
            Err(Withheld::UnreadableAllocator("std::allocator".into()))
        );
        // The comparator is not taken for the allocator.
        assert_eq!(
            allocator(
                parse_quote! { root::std::set<::std::os::raw::c_int, root::Descending> },
                StdContainer::Set
            ),
            Ok(())
        );
    }

    #[test]
    fn mutators_by_container() {
        assert_eq!(
            StdContainer::Set.mutators(),
            [Mutator::TryInsert, Mutator::Erase, Mutator::Clear]
        );
        assert_eq!(
            StdContainer::UnorderedMultiset.mutators(),
            [Mutator::Insert, Mutator::Erase, Mutator::Clear]
        );
        assert_eq!(
            StdContainer::UnorderedMultimap.mutators(),
            [Mutator::Insert, Mutator::Erase, Mutator::Clear]
        );
        assert_eq!(
            StdContainer::ForwardList.mutators(),
            [Mutator::PushFront, Mutator::PopFront, Mutator::Clear]
        );
        assert!(StdContainer::Pair.mutators().is_empty());
    }

    fn value(ty: Type) -> Result<(String, bool), Withheld> {
        inserted_value(&ty, StdContainer::List, &mut convert).map(|(value, kind)| {
            (
                value.to_token_stream().to_string(),
                kind == InsertedKind::String,
            )
        })
    }

    #[test]
    fn sequences_take_numbers_bools_and_strings() {
        assert_eq!(
            value(parse_quote! { root::std::list<__bindgen_marker_CppName<f64, "double">> }),
            Ok(("f64".into(), false))
        );
        assert_eq!(
            value(parse_quote! { root::std::deque<f32, root::std::allocator<f32>> }),
            Ok(("f32".into(), false))
        );
        assert_eq!(
            value(parse_quote! { root::std::forward_list<root::Key> }),
            Ok((INT.into(), false))
        );
        assert_eq!(
            value(parse_quote! { root::std::list<root::std::string> }),
            Ok(("cxx :: CxxString".into(), true))
        );
        assert_eq!(
            value(parse_quote! { root::std::list<bool> }),
            Ok(("bool".into(), false))
        );
        for (ty, spelling) in [
            (quote::quote! { ::std::os::raw::c_char }, "char"),
            (quote::quote! { *mut ::std::os::raw::c_int }, "int *"),
            (
                quote::quote! { root::std::list<::std::os::raw::c_int> },
                "std::list<int>",
            ),
        ] {
            let spelling = syn::LitStr::new(spelling, proc_macro2::Span::call_site());
            assert_eq!(
                value(parse_quote! { root::std::list<__bindgen_marker_CppName<#ty, #spelling>> }),
                Err(Withheld::UnsupportedValue(spelling.value()))
            );
        }
    }

    fn mapped(ty: Type) -> Result<(String, bool), Withheld> {
        inserted_value(&ty, StdContainer::Multimap, &mut convert).map(|(value, kind)| {
            (
                value.to_token_stream().to_string(),
                kind == InsertedKind::String,
            )
        })
    }

    /// A path outside `std` may name a class, which the block's items settle.
    #[test]
    fn paths_outside_std_may_be_classes() {
        let kind = |ty: Type, container| {
            inserted_value(&ty, container, &mut convert)
                .map(|(value, kind)| (value.to_token_stream().to_string(), kind))
        };
        assert_eq!(
            kind(
                parse_quote! { root::std::list<__bindgen_marker_CppName<root::ns::Item, "ns::Outer::Item">> },
                StdContainer::List
            ),
            Ok((
                "root :: ns :: Item".into(),
                InsertedKind::Class("ns::Outer::Item".into())
            ))
        );
        assert_eq!(
            kind(
                parse_quote! { root::std::unordered_multimap<::std::os::raw::c_int, root::Item> },
                StdContainer::UnorderedMultimap
            ),
            Ok(("root :: Item".into(), InsertedKind::Class("Item".into())))
        );
        // `root::Key` names `int`.
        assert_eq!(
            kind(
                parse_quote! { root::std::deque<root::Key> },
                StdContainer::Deque
            ),
            Ok((INT.into(), InsertedKind::Scalar))
        );
    }

    #[test]
    fn multimaps_insert_numbers_bools_and_strings() {
        assert_eq!(
            mapped(parse_quote! {
                root::std::multimap<
                    __bindgen_marker_CppName<root::std::string, "std::string">,
                    __bindgen_marker_CppName<f64, "double">
                >
            }),
            Ok(("f64".into(), false))
        );
        assert_eq!(
            mapped(parse_quote! { root::std::unordered_multimap<root::Key, root::std::string> }),
            Ok(("cxx :: CxxString".into(), true))
        );
        assert_eq!(
            mapped(parse_quote! {
                root::std::multimap<
                    __bindgen_marker_CppName<::std::os::raw::c_int, "int">,
                    __bindgen_marker_CppName<::std::os::raw::c_char, "char">
                >
            }),
            Err(Withheld::UnsupportedMapped("char".into()))
        );
    }
}
