// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Which standard library type a name or a spelling denotes.
//!
//! One table for the whole engine. Names arrive in three forms: a path bindgen
//! wrote (inline namespaces already flattened), a spelling bindgen reported
//! (`std::basic_string<char, std::char_traits<char>, std::allocator<char>>`)
//! and a spelling clang printed, which may keep the library's inline namespace
//! (`std::__1::`, `std::__cxx11::`), may drop default arguments
//! (`std::basic_string<char>`) and, where libc++ declares a preferred name,
//! may print that instead (`std::string`). All three classify alike.

use crate::conversion::CppName;
use syn::Type;

use super::{api::MapContainer, std_containers::StdContainer};
use crate::types::QualifiedName;

/// A standard library type autocxx treats specially somewhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StdKind {
    /// `std::string`, or `std::basic_string` over `char` with the default
    /// traits and allocator.
    String,
    /// `std::string_view`, or `std::basic_string_view` over `char` with the
    /// default traits.
    StringView,
    /// Any other `std::basic_string`, or the template itself.
    BasicString,
    /// Any other `std::basic_string_view`, or the template itself.
    BasicStringView,
    CharTraits,
    Allocator,
    UniquePtr,
    SharedPtr,
    WeakPtr,
    Vector,
    Array,
    /// A container in the container table, or `std::pair`.
    Container(StdContainer),
    Map(MapContainer),
    Tuple,
    Variant,
    Optional,
    Function,
    Atomic,
    /// One of the standard streams, under its template's or a typedef's name.
    Stream,
    Functor(StdFunctor),
}

/// A standard function object a container takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StdFunctor {
    Less,
    Greater,
    LessEqual,
    GreaterEqual,
    EqualTo,
    Hash,
}

/// The inline namespaces standard libraries keep their names in: libc++'s
/// ABI namespaces (`__1`, `__2`, Android's `__ndk1`), libstdc++'s dual-ABI
/// `__cxx11`, versioned-namespace `__8` and debug-mode `__debug`. MSVC's
/// library has none.
const INLINE_NAMESPACES: &[&str] = &["__1", "__2", "__ndk1", "__cxx11", "__8", "__debug"];

/// Whether `segment`, a namespace within `std`, is one of the
/// [`INLINE_NAMESPACES`].
#[must_use]
pub fn is_inline_namespace(segment: &str) -> bool {
    INLINE_NAMESPACES.contains(&segment)
}

/// Whether `name` is declared in `std` or in any namespace within it.
#[must_use]
pub fn is_within_std(name: &QualifiedName) -> bool {
    name.ns_segment_iter().next() == Some("std")
}

impl StdKind {
    /// The kind a name declared directly in `std`, or in one of its
    /// [`INLINE_NAMESPACES`], has.
    #[must_use]
    pub fn of(name: &QualifiedName) -> Option<Self> {
        let mut ns = name.ns_segment_iter();
        (ns.next() == Some("std") && ns.all(is_inline_namespace))
            .then(|| Self::of_item(name.get_final_item()))
            .flatten()
    }

    /// The kind `name` has by the C++ name autocxx gives it, which for a
    /// type autocxx knows is the standard one it stands for (`cxx::WeakPtr`
    /// is `std::weak_ptr`).
    #[must_use]
    pub fn of_cpp_name(name: &QualifiedName) -> Option<Self> {
        Self::of(&QualifiedName::new_from_cpp_name(&name.to_cpp_name()))
    }

    /// The kind of `ty`, a path bindgen wrote for a C++ type (`root::std::..`).
    #[must_use]
    pub fn of_type(ty: &Type) -> Option<Self> {
        match ty {
            Type::Path(typ)
                if typ.qself.is_none()
                    && typ
                        .path
                        .segments
                        .first()
                        .is_some_and(|root| root.ident == "root") =>
            {
                Self::of(&QualifiedName::from_type_path(typ))
            }
            _ => None,
        }
    }

    /// The kind of `name` by its last segment, where it is declared anywhere
    /// within `std`, nested namespaces included (libstdc++'s debug-mode
    /// containers derive from `std::__cxx1998` ones).
    #[must_use]
    pub fn within_std(name: &QualifiedName) -> Option<Self> {
        is_within_std(name)
            .then(|| Self::of_item(name.get_final_item()))
            .flatten()
    }

    /// The kind of the type a C++ `spelling` names, with or without its
    /// template arguments, leading `::` and inline namespaces.
    #[must_use]
    pub fn of_spelling(spelling: &str) -> Option<Self> {
        let spelling = spelling.trim();
        let (template, arguments) = match spelling.split_once('<') {
            Some((template, rest)) => (template.trim_end(), Some(rest.strip_suffix('>')?)),
            None => (spelling, None),
        };
        let kind = Self::of(&QualifiedName::new_from_cpp_name(
            template.trim_start_matches("::"),
        ))?;
        let Some(arguments) = arguments else {
            return Some(kind);
        };
        let arguments: Vec<String> = split_arguments(arguments)
            .into_iter()
            .map(|argument| without_inline_namespaces(argument.trim()))
            .collect();
        let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
        Some(match (kind, arguments.as_slice()) {
            (
                Self::BasicString,
                ["char"]
                | ["char", "std::char_traits<char>"]
                | ["char", "std::char_traits<char>", "std::allocator<char>"],
            ) => Self::String,
            (Self::BasicStringView, ["char"] | ["char", "std::char_traits<char>"]) => {
                Self::StringView
            }
            _ => kind,
        })
    }

    /// The kind of `item`, an unqualified name declared in `std`.
    #[must_use]
    pub fn of_item(item: &str) -> Option<Self> {
        Some(match item {
            "string" => Self::String,
            "string_view" => Self::StringView,
            "basic_string" => Self::BasicString,
            "basic_string_view" => Self::BasicStringView,
            "char_traits" => Self::CharTraits,
            "allocator" => Self::Allocator,
            "unique_ptr" => Self::UniquePtr,
            "shared_ptr" => Self::SharedPtr,
            "weak_ptr" => Self::WeakPtr,
            "vector" => Self::Vector,
            "array" => Self::Array,
            "set" => Self::Container(StdContainer::Set),
            "multiset" => Self::Container(StdContainer::Multiset),
            "unordered_set" => Self::Container(StdContainer::UnorderedSet),
            "unordered_multiset" => Self::Container(StdContainer::UnorderedMultiset),
            "list" => Self::Container(StdContainer::List),
            "deque" => Self::Container(StdContainer::Deque),
            "forward_list" => Self::Container(StdContainer::ForwardList),
            "multimap" => Self::Container(StdContainer::Multimap),
            "unordered_multimap" => Self::Container(StdContainer::UnorderedMultimap),
            "pair" => Self::Container(StdContainer::Pair),
            "map" => Self::Map(MapContainer::Ordered),
            "unordered_map" => Self::Map(MapContainer::Unordered),
            "tuple" => Self::Tuple,
            "variant" => Self::Variant,
            "optional" => Self::Optional,
            "function" => Self::Function,
            "atomic" => Self::Atomic,
            "ostream" | "istream" | "iostream" | "basic_ostream" | "basic_istream"
            | "basic_iostream" | "wostream" | "wistream" | "wiostream" => Self::Stream,
            "less" => Self::Functor(StdFunctor::Less),
            "greater" => Self::Functor(StdFunctor::Greater),
            "less_equal" => Self::Functor(StdFunctor::LessEqual),
            "greater_equal" => Self::Functor(StdFunctor::GreaterEqual),
            "equal_to" => Self::Functor(StdFunctor::EqualTo),
            "hash" => Self::Functor(StdFunctor::Hash),
            _ => return None,
        })
    }

    /// The C++ name of the kind's template, or of the type for `String`,
    /// `StringView` and `Stream` (`std::ostream`).
    #[must_use]
    pub const fn cpp_name(self) -> &'static str {
        match self {
            Self::String => "std::string",
            Self::StringView => "std::string_view",
            Self::BasicString => "std::basic_string",
            Self::BasicStringView => "std::basic_string_view",
            Self::CharTraits => "std::char_traits",
            Self::Allocator => "std::allocator",
            Self::UniquePtr => "std::unique_ptr",
            Self::SharedPtr => "std::shared_ptr",
            Self::WeakPtr => "std::weak_ptr",
            Self::Vector => "std::vector",
            Self::Array => "std::array",
            Self::Container(container) => match container {
                StdContainer::Set => "std::set",
                StdContainer::Multiset => "std::multiset",
                StdContainer::UnorderedSet => "std::unordered_set",
                StdContainer::UnorderedMultiset => "std::unordered_multiset",
                StdContainer::List => "std::list",
                StdContainer::Deque => "std::deque",
                StdContainer::ForwardList => "std::forward_list",
                StdContainer::Multimap => "std::multimap",
                StdContainer::UnorderedMultimap => "std::unordered_multimap",
                StdContainer::Pair => "std::pair",
            },
            Self::Map(MapContainer::Ordered) => "std::map",
            Self::Map(MapContainer::Unordered) => "std::unordered_map",
            Self::Tuple => "std::tuple",
            Self::Variant => "std::variant",
            Self::Optional => "std::optional",
            Self::Function => "std::function",
            Self::Atomic => "std::atomic",
            Self::Stream => "std::ostream",
            Self::Functor(functor) => match functor {
                StdFunctor::Less => "std::less",
                StdFunctor::Greater => "std::greater",
                StdFunctor::LessEqual => "std::less_equal",
                StdFunctor::GreaterEqual => "std::greater_equal",
                StdFunctor::EqualTo => "std::equal_to",
                StdFunctor::Hash => "std::hash",
            },
        }
    }

    /// How autocxx treats an instantiation of this kind.
    #[must_use]
    pub const fn policy(self) -> StdPolicy {
        StdPolicy {
            arguments_are_uses: matches!(
                self,
                Self::UniquePtr | Self::SharedPtr | Self::WeakPtr | Self::Vector
            ),
        }
    }
}

/// How autocxx treats the instantiations of one [`StdKind`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StdPolicy {
    /// Whether each template argument is a type of its own, which cxx names in
    /// the bridge, rather than text written out in the instantiation's C++
    /// name: true of the templates cxx has a type for.
    pub arguments_are_uses: bool,
}

/// `spelling` with every inline namespace after a `std::` removed.
fn without_inline_namespaces(spelling: &str) -> String {
    // Each as the start of a name inside it.
    let inside = |ns: CppName| ns.member_of_namespace("").written();
    let std = inside(CppName::global("std"));
    let mut out = spelling.to_string();
    for inline in INLINE_NAMESPACES {
        out = out.replace(&inside(CppName::std(inline)), &std);
    }
    out
}

/// The comma-separated `arguments` of a template, split at the top level.
fn split_arguments(arguments: &str) -> Vec<&str> {
    let mut depth = 0_usize;
    let mut start = 0;
    let mut out = Vec::new();
    for (index, c) in arguments.char_indices() {
        match c {
            '<' | '(' => depth += 1,
            '>' | ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                out.push(&arguments[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    out.push(&arguments[start..]);
    out
}

#[cfg(test)]
mod tests {
    use super::{StdFunctor, StdKind};
    use crate::conversion::{api::MapContainer, std_containers::StdContainer};
    use crate::types::QualifiedName;

    fn name(cpp: &str) -> Option<StdKind> {
        StdKind::of(&QualifiedName::new_from_cpp_name(cpp))
    }

    /// Every kind, for the round trips below.
    const ALL: &[StdKind] = &[
        StdKind::String,
        StdKind::StringView,
        StdKind::BasicString,
        StdKind::BasicStringView,
        StdKind::CharTraits,
        StdKind::Allocator,
        StdKind::UniquePtr,
        StdKind::SharedPtr,
        StdKind::WeakPtr,
        StdKind::Vector,
        StdKind::Array,
        StdKind::Container(StdContainer::Set),
        StdKind::Container(StdContainer::Multiset),
        StdKind::Container(StdContainer::UnorderedSet),
        StdKind::Container(StdContainer::UnorderedMultiset),
        StdKind::Container(StdContainer::List),
        StdKind::Container(StdContainer::Deque),
        StdKind::Container(StdContainer::ForwardList),
        StdKind::Container(StdContainer::Multimap),
        StdKind::Container(StdContainer::UnorderedMultimap),
        StdKind::Container(StdContainer::Pair),
        StdKind::Map(MapContainer::Ordered),
        StdKind::Map(MapContainer::Unordered),
        StdKind::Tuple,
        StdKind::Variant,
        StdKind::Optional,
        StdKind::Function,
        StdKind::Atomic,
        StdKind::Stream,
        StdKind::Functor(StdFunctor::Less),
        StdKind::Functor(StdFunctor::Greater),
        StdKind::Functor(StdFunctor::LessEqual),
        StdKind::Functor(StdFunctor::GreaterEqual),
        StdKind::Functor(StdFunctor::EqualTo),
        StdKind::Functor(StdFunctor::Hash),
    ];

    #[test]
    fn every_kind_is_found_by_its_cpp_name() {
        for kind in ALL {
            assert_eq!(name(kind.cpp_name()), Some(*kind), "{kind:?}");
            assert_eq!(
                StdKind::of_spelling(kind.cpp_name()),
                Some(*kind),
                "{kind:?}"
            );
        }
    }

    /// Spellings of the same types as each library reaches autocxx. libc++
    /// and libstdc++: printed by libclang 21 for the canonical type of an
    /// alias on this host (`c-index-test -test-print-type`), libc++ from the
    /// macOS SDK and libstdc++ from GCC 16. The bindgen marker spelling and
    /// the inline-namespace forms are what bindgen reports and what older
    /// libclang prints. MSVC: no inline namespace and no preferred names;
    /// clang prints its defaults suppressed as for libstdc++.
    #[test]
    fn golden_spellings_of_the_three_libraries() {
        let cases: &[(&str, &str, Option<StdKind>)] = &[
            // std::string
            ("libc++", "std::string", Some(StdKind::String)),
            ("libc++", "std::__1::basic_string<char, std::__1::char_traits<char>, std::__1::allocator<char>>", Some(StdKind::String)),
            ("libstdc++", "std::basic_string<char>", Some(StdKind::String)),
            ("libstdc++", "std::__cxx11::basic_string<char, std::char_traits<char>, std::allocator<char>>", Some(StdKind::String)),
            ("msvc", "std::basic_string<char>", Some(StdKind::String)),
            ("marker", "std::basic_string<char, std::char_traits<char>, std::allocator<char>>", Some(StdKind::String)),
            ("any", "std::basic_string<char16_t>", Some(StdKind::BasicString)),
            ("any", "std::basic_string<char, MyTraits>", Some(StdKind::BasicString)),
            // std::string_view
            ("libc++", "std::string_view", Some(StdKind::StringView)),
            ("libc++", "std::__1::basic_string_view<char, std::__1::char_traits<char>>", Some(StdKind::StringView)),
            ("libstdc++", "std::basic_string_view<char>", Some(StdKind::StringView)),
            ("any", "std::basic_string_view<wchar_t>", Some(StdKind::BasicStringView)),
            // Containers and the rest: the same text from both hosts.
            ("libc++/libstdc++", "std::unique_ptr<int>", Some(StdKind::UniquePtr)),
            ("libc++/libstdc++", "std::shared_ptr<int>", Some(StdKind::SharedPtr)),
            ("libc++/libstdc++", "std::weak_ptr<int>", Some(StdKind::WeakPtr)),
            ("libc++/libstdc++", "std::vector<int>", Some(StdKind::Vector)),
            ("libc++", "std::__1::vector<int, std::__1::allocator<int>>", Some(StdKind::Vector)),
            ("libstdc++ debug", "std::__debug::vector<int>", Some(StdKind::Vector)),
            ("libc++/libstdc++", "std::array<int, 2>", Some(StdKind::Array)),
            ("libc++/libstdc++", "std::pair<int, int>", Some(StdKind::Container(StdContainer::Pair))),
            ("libc++/libstdc++", "std::tuple<int>", Some(StdKind::Tuple)),
            ("libc++/libstdc++", "std::variant<int>", Some(StdKind::Variant)),
            ("libc++/libstdc++", "std::optional<int>", Some(StdKind::Optional)),
            ("libc++/libstdc++", "std::set<int>", Some(StdKind::Container(StdContainer::Set))),
            ("libc++/libstdc++", "std::multiset<int>", Some(StdKind::Container(StdContainer::Multiset))),
            ("libc++/libstdc++", "std::unordered_set<int>", Some(StdKind::Container(StdContainer::UnorderedSet))),
            ("libc++/libstdc++", "std::unordered_multiset<int>", Some(StdKind::Container(StdContainer::UnorderedMultiset))),
            ("libc++/libstdc++", "std::map<int, int>", Some(StdKind::Map(MapContainer::Ordered))),
            ("libc++/libstdc++", "std::unordered_map<int, int>", Some(StdKind::Map(MapContainer::Unordered))),
            ("libc++/libstdc++", "std::multimap<int, int>", Some(StdKind::Container(StdContainer::Multimap))),
            ("libc++/libstdc++", "std::unordered_multimap<int, int>", Some(StdKind::Container(StdContainer::UnorderedMultimap))),
            ("libc++/libstdc++", "std::list<int>", Some(StdKind::Container(StdContainer::List))),
            ("libstdc++", "std::__cxx11::list<int, std::allocator<int>>", Some(StdKind::Container(StdContainer::List))),
            ("libc++/libstdc++", "std::deque<int>", Some(StdKind::Container(StdContainer::Deque))),
            ("libc++/libstdc++", "std::forward_list<int>", Some(StdKind::Container(StdContainer::ForwardList))),
            ("libc++/libstdc++", "std::function<void ()>", Some(StdKind::Function)),
            ("marker", "std::function", Some(StdKind::Function)),
            ("libc++/libstdc++", "std::atomic<int>", Some(StdKind::Atomic)),
            ("libc++", "std::ostream", Some(StdKind::Stream)),
            ("libstdc++", "std::basic_ostream<char>", Some(StdKind::Stream)),
            ("libc++", "std::istream", Some(StdKind::Stream)),
            ("libstdc++", "std::basic_istream<char>", Some(StdKind::Stream)),
            ("libc++", "std::iostream", Some(StdKind::Stream)),
            ("libstdc++", "std::basic_iostream<char>", Some(StdKind::Stream)),
            ("libc++", "std::wostream", Some(StdKind::Stream)),
            ("libstdc++", "std::basic_ostream<wchar_t>", Some(StdKind::Stream)),
            ("libc++/libstdc++", "std::hash<int>", Some(StdKind::Functor(StdFunctor::Hash))),
            ("libc++/libstdc++", "std::less<int>", Some(StdKind::Functor(StdFunctor::Less))),
            ("libc++/libstdc++", "std::equal_to<int>", Some(StdKind::Functor(StdFunctor::EqualTo))),
            ("marker", "std::allocator<std::pair<const int, int>>", Some(StdKind::Allocator)),
            ("any", "::std::vector<int>", Some(StdKind::Vector)),
            // Implementation names are no kind.
            ("libc++", "std::__1::__tree<int, std::__1::less<int>, std::__1::allocator<int>>", None),
            ("libstdc++", "std::_Rb_tree<int, int>", None),
            ("msvc", "std::_Tree<std::_Tset_traits<int>>", None),
            ("msvc", "std::_Func_class<void>", None),
            ("msvc", "std::_Get_function_impl<void ()>", None),
            // Nor are names outside std, or in a namespace std nests that is
            // not inline.
            ("any", "mylib::vector<int>", None),
            ("any", "vector<int>", None),
            ("any", "std::inner::function<void ()>", None),
            ("libstdc++ debug", "std::__cxx1998::vector<int>", None),
        ];
        for (library, spelling, expected) in cases {
            assert_eq!(
                StdKind::of_spelling(spelling),
                *expected,
                "{library}: {spelling}"
            );
        }
    }

    #[test]
    fn names_classify_by_namespace() {
        assert_eq!(name("std::function"), Some(StdKind::Function));
        assert_eq!(name("std::__1::function"), Some(StdKind::Function));
        assert_eq!(name("function"), None);
        assert_eq!(name("mylib::function"), None);
        assert_eq!(name("std::inner::function"), None);
        let nested = QualifiedName::new_from_cpp_name("std::__cxx1998::vector");
        assert_eq!(StdKind::of(&nested), None);
        assert_eq!(StdKind::within_std(&nested), Some(StdKind::Vector));
        let outside = QualifiedName::new_from_cpp_name("mylib::std::vector");
        assert_eq!(StdKind::within_std(&outside), None);
        // A stand-in autocxx knows has the kind of the type it stands for.
        let stand_in = QualifiedName::new_from_cpp_name("cxx::WeakPtr");
        assert_eq!(StdKind::of(&stand_in), None);
        assert_eq!(StdKind::of_cpp_name(&stand_in), Some(StdKind::WeakPtr));
    }

    #[test]
    fn arguments_are_uses_where_cxx_has_the_template() {
        use crate::known_types::{known_types, CxxGenericType};
        for kind in ALL {
            let cxx_has_it = matches!(
                known_types()
                    .cxx_generic_behavior(&QualifiedName::new_from_cpp_name(kind.cpp_name())),
                CxxGenericType::CppUniquePtr
                    | CxxGenericType::CppSharedPtr
                    | CxxGenericType::CppVector
            );
            assert_eq!(kind.policy().arguments_are_uses, cxx_has_it, "{kind:?}");
        }
    }
}
