// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The one speller of the C++ names autocxx writes.
//!
//! A [`CppName`] is an entity's identity as C++ names it: the scopes around
//! it, each a namespace or a class, and its own name. It is rendered for
//! generated C++ by [`CppName::cpp`] and for text a person reads by
//! [`CppName::written`]. No other code joins names with `::`.
//!
//! Text clang printed is not a [`CppName`]: it arrives as a
//! [`ClangSpelling`] and is written as clang printed it.

/// The form a site of generated C++ writes names in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Legacy {
    /// `ns::A`: found by lookup from wherever the text lands.
    Bare,
    /// `::ns::A`: found from the global namespace.
    Qualified,
}

/// The text a name is rendered into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Render {
    /// Generated C++.
    Cpp(Legacy),
    /// Text a person reads, or a key compared with other such text: no
    /// leading `::`.
    Written,
}

/// What a scope around a name is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScopeKind {
    Namespace,
    Class,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Scope {
    kind: ScopeKind,
    name: String,
}

/// A C++ entity as C++ names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CppName {
    scopes: Vec<Scope>,
    item: String,
    /// A fundamental type such as `unsigned long`, which no scope qualifies.
    builtin: bool,
}

/// The words fundamental C++ types are spelled with.
const FUNDAMENTAL_WORDS: &[&str] = &[
    "void", "bool", "char", "wchar_t", "char8_t", "char16_t", "char32_t", "short", "int", "long",
    "signed", "unsigned", "float", "double",
];

impl CppName {
    /// `item` declared at global scope.
    #[must_use]
    pub fn global(item: &str) -> Self {
        Self {
            scopes: Vec::new(),
            item: item.to_string(),
            builtin: false,
        }
    }

    /// A member of the standard library: `std::item`.
    #[must_use]
    pub fn std(item: &str) -> Self {
        Self::global("std").member_of_namespace(item)
    }

    /// A member of cxx's runtime: `rust::item`.
    #[must_use]
    pub fn rust(item: &str) -> Self {
        Self::global("rust").member_of_namespace(item)
    }

    /// A name written as C++ text, `a::b::C` or `int`: each segment before
    /// the last is a scope of `kind`. A fundamental type stays unqualified.
    #[must_use]
    pub fn from_text(text: &str, kind: ScopeKind) -> Self {
        if is_fundamental(text) {
            return Self {
                scopes: Vec::new(),
                item: text.to_string(),
                builtin: true,
            };
        }
        let (scopes, item) = split_scopes(text);
        Self {
            scopes: scopes
                .into_iter()
                .map(|name| Scope {
                    kind,
                    name: name.to_string(),
                })
                .collect(),
            item: item.to_string(),
            builtin: false,
        }
    }

    /// The namespace spelled `namespace` as C++ writes it, with `rest`, a
    /// class or a member of one written as C++ text, inside it. Every segment
    /// of both is kept as written.
    #[must_use]
    pub fn in_namespace(namespace: &str, rest: &str) -> Self {
        if namespace.is_empty() {
            return Self::from_text(rest, ScopeKind::Class);
        }
        let (scopes, item) = split_scopes(rest);
        let mut name = Self {
            scopes: scopes
                .into_iter()
                .map(|segment| Scope {
                    kind: ScopeKind::Class,
                    name: segment.to_string(),
                })
                .collect(),
            item: item.to_string(),
            builtin: false,
        };
        let (mut outer, last) = split_scopes(namespace);
        outer.push(last);
        let outer: Vec<_> = outer
            .into_iter()
            .map(|segment| Scope {
                kind: ScopeKind::Namespace,
                name: segment.to_string(),
            })
            .collect();
        name.scopes.splice(0..0, outer);
        name
    }

    /// `item`, a member of this class.
    #[must_use]
    pub fn member(&self, item: &str) -> Self {
        self.nest(item, ScopeKind::Class)
    }

    fn member_of_namespace(&self, item: &str) -> Self {
        self.nest(item, ScopeKind::Namespace)
    }

    fn nest(&self, item: &str, kind: ScopeKind) -> Self {
        let mut scopes = self.scopes.clone();
        scopes.push(Scope {
            kind,
            name: self.item.clone(),
        });
        Self {
            scopes,
            item: item.to_string(),
            builtin: false,
        }
    }

    /// `item`, a member of this class, named through `{template}<this>::type`
    /// rather than along this name.
    #[must_use]
    pub fn member_through(&self, template: &str, item: &str) -> Self {
        Self::global(&format!("{template}<{}>", self.cpp(Legacy::Qualified)))
            .member("type")
            .member(item)
    }

    /// The name in generated C++.
    #[must_use]
    pub fn cpp(&self, legacy: Legacy) -> String {
        if self.builtin {
            return self.item.clone();
        }
        let mut out = String::new();
        if legacy == Legacy::Qualified {
            out.push_str("::");
        }
        for scope in &self.scopes {
            out.push_str(&scope.name);
            out.push_str("::");
        }
        out.push_str(&self.item);
        out
    }

    /// The name as written inside its innermost namespace: `Outer::Inner`
    /// for `ns::Outer::Inner`.
    #[must_use]
    pub fn in_its_namespace(&self) -> String {
        let classes = self
            .scopes
            .iter()
            .rposition(|scope| scope.kind == ScopeKind::Namespace)
            .map_or(&self.scopes[..], |last| &self.scopes[last + 1..]);
        classes
            .iter()
            .map(|scope| scope.name.as_str())
            .chain(std::iter::once(self.item.as_str()))
            .collect::<Vec<_>>()
            .join("::")
    }

    /// The name as a person writes it, in messages and directives: no
    /// leading `::`.
    #[must_use]
    pub fn written(&self) -> String {
        self.cpp(Legacy::Bare)
    }

    /// The name `cxx::type_id!` takes. cxx drops a leading `::`, so none is
    /// written.
    #[must_use]
    pub fn type_id(&self) -> String {
        self.written()
    }

    /// The name rendered for `render`.
    #[must_use]
    pub fn render(&self, render: Render) -> String {
        match render {
            Render::Cpp(legacy) => self.cpp(legacy),
            Render::Written => self.written(),
        }
    }
}

/// Whether `text` is a fundamental type: `int`, `unsigned long long`.
fn is_fundamental(text: &str) -> bool {
    let mut words = text.split(' ').peekable();
    words.peek().is_some() && words.all(|word| FUNDAMENTAL_WORDS.contains(&word))
}

/// `text` split at each `::` outside template arguments and parentheses: the
/// segments before the last, and the last.
pub fn split_scopes(text: &str) -> (Vec<&str>, &str) {
    let mut segments = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        match c {
            '<' | '(' => depth += 1,
            '>' | ')' => depth = depth.saturating_sub(1),
            ':' if depth == 0 && chars.peek().is_some_and(|&(_, next)| next == ':') => {
                segments.push(&text[start..at]);
                chars.next();
                start = at + 2;
            }
            _ => {}
        }
    }
    (segments, &text[start..])
}

/// C++ text clang or bindgen printed, written into generated C++ as it was
/// printed.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ClangSpelling(String);

impl ClangSpelling {
    #[must_use]
    pub const fn new(text: String) -> Self {
        Self(text)
    }

    /// The text as clang printed it.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::{CppName, Legacy, ScopeKind};

    #[test]
    fn renders_each_form() {
        let name = CppName::in_namespace("a::b", "Outer::Inner");
        assert_eq!(name.cpp(Legacy::Bare), "a::b::Outer::Inner");
        assert_eq!(name.cpp(Legacy::Qualified), "::a::b::Outer::Inner");
        assert_eq!(name.written(), "a::b::Outer::Inner");
        assert_eq!(name.in_its_namespace(), "Outer::Inner");
        assert_eq!(CppName::in_namespace("a", "A").in_its_namespace(), "A");
        assert_eq!(CppName::in_namespace("", "O::I").in_its_namespace(), "O::I");
        assert_eq!(
            name.member("f").cpp(Legacy::Qualified),
            "::a::b::Outer::Inner::f"
        );
    }

    #[test]
    fn global_names_and_libraries() {
        assert_eq!(CppName::global("A").cpp(Legacy::Qualified), "::A");
        assert_eq!(CppName::in_namespace("", "A").cpp(Legacy::Bare), "A");
        assert_eq!(CppName::in_namespace("", "::A").cpp(Legacy::Bare), "::A");
        assert_eq!(
            CppName::in_namespace("ns", "::A").cpp(Legacy::Bare),
            "ns::::A"
        );
        assert_eq!(
            CppName::in_namespace("ns", "unsigned long").cpp(Legacy::Bare),
            "ns::unsigned long"
        );
        assert_eq!(CppName::std("move").cpp(Legacy::Qualified), "::std::move");
        assert_eq!(CppName::rust("Str").cpp(Legacy::Bare), "rust::Str");
    }

    #[test]
    fn fundamental_types_are_never_qualified() {
        for text in ["int", "unsigned long long", "void", "char16_t"] {
            let name = CppName::from_text(text, ScopeKind::Namespace);
            assert_eq!(name.cpp(Legacy::Qualified), text);
        }
        assert_eq!(
            CppName::from_text("uint32_t", ScopeKind::Namespace).cpp(Legacy::Qualified),
            "::uint32_t"
        );
    }

    #[test]
    fn template_arguments_hold_no_scope() {
        let name = CppName::from_text("std::pair<a::B, c::D>::first", ScopeKind::Namespace);
        assert_eq!(
            name.member("x").written(),
            "std::pair<a::B, c::D>::first::x"
        );
        assert_eq!(
            name.cpp(Legacy::Qualified),
            "::std::pair<a::B, c::D>::first"
        );
    }
}
