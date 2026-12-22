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
//! generated C++ by [`CppName::cpp`], always from the global namespace, and
//! for text a person reads by [`CppName::written`]. No other code joins names
//! with `::`: Rust paths, regular expressions, a declaration quoted from a
//! header and the `C::*` of a member pointer's declarator are not names.
//!
//! Text clang printed is not a [`CppName`]: it arrives as a
//! [`ClangSpelling`] and is written as clang printed it.
//!
//! A class whose plain name a function, variable or enumerator of its own
//! scope hides is still named by its class-key, `struct ::ns::A`, wherever
//! C++ takes a type. Where it takes a class name and no class-key, it is
//! named by the typedef autocxx declares for it, which is also the name cxx
//! is told. A class reached through an anonymous namespace, or one a
//! using-declaration exposes, is named by its typedef everywhere; see
//! [`crate::conversion::codegen_cpp::type_to_cpp::UnshadowingAlias`].

/// Where in generated C++ a class is named.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NamePosition {
    /// Where C++ takes a type: the type of a declaration, a parameter or a
    /// return, a cast's target, a template argument, `sizeof`, a placement
    /// new with a parenthesized initializer. A hidden class is named by its
    /// class-key here.
    Type,
    /// Where C++ takes a class name and no class-key: a functional cast
    /// `A(x)`, a new-expression with a braced initializer (GCC rejects the
    /// class-key there), a base-specifier, a mem-initializer, and before
    /// `::`, and `offsetof`, where MSVC takes the class-key form for the
    /// hiding declaration. A hidden class is named by its typedef here.
    ClassName,
}

/// The text a name is rendered into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Render {
    /// Generated C++, from the global namespace: `::ns::A`.
    Cpp(NamePosition),
    /// Text a person reads, or a key compared with other such text: no
    /// leading `::`.
    Written,
}

/// What a scope around a name is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ScopeKind {
    Namespace,
    Class,
    /// `(anonymous namespace)`, which generated C++ never writes: a name
    /// through it is spelled by a typedef enclosing it.
    AnonymousNamespace,
    /// A scope read from text, which does not say whether it is a namespace
    /// or a class.
    Unestablished,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Scope {
    kind: ScopeKind,
    name: String,
    /// The typedef naming this class in generated C++, where its plain name
    /// is hidden, with the scopes around it: it replaces every scope before
    /// it.
    alias: Option<String>,
}

impl Scope {
    const fn new(kind: ScopeKind, name: String) -> Self {
        Self {
            kind,
            name,
            alias: None,
        }
    }
}

/// Why generated C++ names a class by a typedef autocxx declares for it, in
/// the class's namespace: each kind's typedef carries its own role in its
/// name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AliasKind {
    /// A function, variable or enumerator of the class's scope hides its
    /// plain name: `A_autocxx_unshadowed`.
    Unshadowed,
    /// C++ names the class through a using-declaration which exposes it or
    /// a class enclosing it: `T_autocxx_exposed`.
    Exposed,
    /// An abstract class nested in a class, which cxx can name only at
    /// namespace scope: `Outer_Inner_autocxx_nested`.
    NestedAbstract,
}

impl AliasKind {
    /// Every kind.
    pub const ALL: [Self; 3] = [Self::Unshadowed, Self::Exposed, Self::NestedAbstract];

    /// The role the typedef's name carries.
    #[must_use]
    pub const fn role(self) -> &'static str {
        match self {
            Self::Unshadowed => "unshadowed",
            Self::Exposed => "exposed",
            Self::NestedAbstract => "nested",
        }
    }

    /// The class-key which names a class with an alias of this kind where
    /// C++ takes a type, given `defined_with`, the one C++ defined it with:
    /// only a hidden class is named by one, and not inside an anonymous
    /// namespace, where MSVC finds no class by a qualified elaborated name
    /// through a using-directive. `None` where the alias names it everywhere.
    #[must_use]
    pub const fn class_key(
        self,
        defined_with: Option<&'static str>,
        in_anonymous_namespace: bool,
    ) -> Option<&'static str> {
        match self {
            Self::Unshadowed if !in_anonymous_namespace => defined_with,
            Self::Unshadowed | Self::Exposed | Self::NestedAbstract => None,
        }
    }

    /// Whether names inside an exposed class are spelled through an alias of
    /// this kind enclosing them: one which stands for its class itself, not
    /// for a hidden name.
    #[must_use]
    pub const fn encloses_exposed_names(self) -> bool {
        !matches!(self, Self::Unshadowed)
    }
}

/// How generated C++ writes a name in one position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Spelling {
    /// Its scopes and its own name.
    Plain,
    /// Elaborated by a class-key: `struct ::ns::A`.
    ClassKey(&'static str),
    /// By the typedef autocxx declares for it.
    Alias,
}

/// How generated C++ names a class whose plain name a declaration of its
/// scope hides, or which it names by a typedef for another reason.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Hidden {
    /// `struct`, `class`, `union` or `enum`, as C++ defined it. `None` where
    /// generated C++ names the class by its typedef in every position.
    tag: Option<&'static str>,
    /// The typedef autocxx declares for it, in the class's namespace, with
    /// that namespace and no leading `::`.
    alias: String,
}

impl Hidden {
    /// How generated C++ writes the class at `position`.
    const fn spelling(&self, position: NamePosition) -> Spelling {
        match (self.tag, position) {
            (Some(tag), NamePosition::Type) => Spelling::ClassKey(tag),
            (Some(_), NamePosition::ClassName) | (None, _) => Spelling::Alias,
        }
    }
}

/// A C++ entity as C++ names it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CppName {
    scopes: Vec<Scope>,
    item: String,
    /// A fundamental type such as `unsigned long`, which no scope qualifies.
    builtin: bool,
    hidden: Option<Hidden>,
}

/// The words fundamental C++ types are spelled with.
const FUNDAMENTAL_WORDS: &[&str] = &[
    "void", "bool", "char", "wchar_t", "char8_t", "char16_t", "char32_t", "short", "int", "long",
    "signed", "unsigned", "float", "double", "__int128",
];

impl CppName {
    /// `item` declared at global scope.
    #[must_use]
    pub fn global(item: &str) -> Self {
        Self {
            scopes: Vec::new(),
            item: item.to_string(),
            builtin: false,
            hidden: None,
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
                hidden: None,
            };
        }
        let (scopes, item) = split_scopes(text);
        Self {
            scopes: scopes
                .into_iter()
                .map(|name| Scope::new(kind, name.to_string()))
                .collect(),
            item: item.to_string(),
            builtin: false,
            hidden: None,
        }
    }

    /// `item` inside `scopes`, outermost first, each a scope of `kind` kept
    /// as written.
    #[must_use]
    pub fn in_scopes<S: AsRef<str>>(
        kind: ScopeKind,
        scopes: impl IntoIterator<Item = S>,
        item: &str,
    ) -> Self {
        Self::in_scopes_of(scopes.into_iter().map(|name| (kind, name)), item)
    }

    /// `item` inside `scopes`, outermost first, each of its own kind and
    /// kept as written.
    #[must_use]
    pub fn in_scopes_of<S: AsRef<str>>(
        scopes: impl IntoIterator<Item = (ScopeKind, S)>,
        item: &str,
    ) -> Self {
        Self {
            scopes: scopes
                .into_iter()
                .map(|(kind, name)| Scope::new(kind, name.as_ref().to_string()))
                .collect(),
            item: item.to_string(),
            builtin: false,
            hidden: None,
        }
    }

    /// The name whose segments are `segments`, outermost first, each kept as
    /// written: every one before the last a scope of `kind`. `None` for no
    /// segments.
    #[must_use]
    pub fn from_segments<S: AsRef<str>>(
        kind: ScopeKind,
        segments: impl IntoIterator<Item = S>,
    ) -> Option<Self> {
        let mut segments: Vec<S> = segments.into_iter().collect();
        let item = segments.pop()?;
        Some(Self::in_scopes(kind, segments, item.as_ref()))
    }

    /// `segments` written as one path, `a::b::c`: empty for none.
    #[must_use]
    pub fn written_path<S: AsRef<str>>(segments: impl IntoIterator<Item = S>) -> String {
        Self::from_segments(ScopeKind::Namespace, segments)
            .map_or_else(String::new, |name| name.written())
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
                .map(|segment| Scope::new(ScopeKind::Class, segment.to_string()))
                .collect(),
            item: item.to_string(),
            builtin: false,
            hidden: None,
        };
        let (mut outer, last) = split_scopes(namespace);
        outer.push(last);
        let outer: Vec<_> = outer
            .into_iter()
            .map(|segment| Scope::new(ScopeKind::Namespace, segment.to_string()))
            .collect();
        name.scopes.splice(0..0, outer);
        name
    }

    /// `item`, a member of this class.
    #[must_use]
    pub fn member(&self, item: &str) -> Self {
        self.nest(item, ScopeKind::Class)
    }

    /// `item`, a member of this namespace.
    #[must_use]
    pub fn member_of_namespace(&self, item: &str) -> Self {
        self.nest(item, ScopeKind::Namespace)
    }

    fn nest(&self, item: &str, kind: ScopeKind) -> Self {
        let mut scopes = self.scopes.clone();
        scopes.push(Scope {
            kind,
            name: self.item.clone(),
            alias: self.hidden.as_ref().map(|hidden| hidden.alias.clone()),
        });
        Self {
            scopes,
            item: item.to_string(),
            builtin: false,
            hidden: None,
        }
    }

    /// `item`, a member of this class, named through `{template}<this>::type`
    /// rather than along this name.
    #[must_use]
    pub fn member_through(&self, template: &str, item: &str) -> Self {
        Self::global(&format!("{template}<{}>", self.cpp()))
            .member("type")
            .member(item)
    }

    /// This class, which autocxx declares the typedef `alias`, a name such as
    /// `ns::A_autocxx_unshadowed`, for: C++ defined it with the class-key
    /// `tag`, or `None` where generated C++ names it by `alias` everywhere.
    #[must_use]
    pub fn hidden(mut self, tag: Option<&'static str>, alias: String) -> Self {
        self.hidden = Some(Hidden { tag, alias });
        self
    }

    /// The name in generated C++ where C++ takes a type; see [`Self::render`].
    #[must_use]
    pub fn cpp(&self) -> String {
        self.render(Render::Cpp(NamePosition::Type))
    }

    /// The name as a person writes it, in messages and directives: no
    /// leading `::`, and a hidden class by its own name.
    #[must_use]
    pub fn written(&self) -> String {
        let mut out = String::new();
        for scope in &self.scopes {
            out.push_str(&scope.name);
            out.push_str("::");
        }
        out.push_str(&self.item);
        out
    }

    /// Its scopes' names, outermost first, then its own.
    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.scopes
            .iter()
            .map(|scope| scope.name.as_str())
            .chain(std::iter::once(self.item.as_str()))
    }

    /// The name as written inside its innermost namespace: `Outer::Inner`
    /// for `ns::Outer::Inner`. An unestablished scope counts as a class.
    #[must_use]
    pub fn in_its_namespace(&self) -> String {
        let classes = self
            .scopes
            .iter()
            .rposition(|scope| {
                matches!(
                    scope.kind,
                    ScopeKind::Namespace | ScopeKind::AnonymousNamespace
                )
            })
            .map_or(&self.scopes[..], |last| &self.scopes[last + 1..]);
        classes
            .iter()
            .map(|scope| scope.name.as_str())
            .chain(std::iter::once(self.item.as_str()))
            .collect::<Vec<_>>()
            .join("::")
    }

    /// The scopes and name as generated C++ spells them, without the leading
    /// `::`: a hidden class as a scope, and the name itself where `alias`,
    /// by its typedef.
    fn spelled(&self, alias: bool) -> String {
        let mut out = String::new();
        for scope in &self.scopes {
            match &scope.alias {
                Some(path) => out.clone_from(path),
                None => out.push_str(&scope.name),
            }
            out.push_str("::");
        }
        match &self.hidden {
            Some(hidden) if alias => hidden.alias.clone(),
            _ => {
                out.push_str(&self.item);
                out
            }
        }
    }

    /// Whether generated C++ would write an anonymous namespace in this
    /// name at `position`: one no typedef after it stands for.
    #[must_use]
    pub fn through_anonymous_namespace(&self, position: NamePosition) -> bool {
        let by_alias = self
            .hidden
            .as_ref()
            .is_some_and(|hidden| hidden.spelling(position) == Spelling::Alias);
        let written = self
            .scopes
            .iter()
            .rposition(|scope| scope.alias.is_some())
            .map_or(&self.scopes[..], |aliased| &self.scopes[aliased + 1..]);
        !self.builtin
            && !by_alias
            && written
                .iter()
                .any(|scope| scope.kind == ScopeKind::AnonymousNamespace)
    }

    /// The qualified name of a member being defined, `Peer::f`, for the
    /// declarator of an out-of-line definition: it directly follows the
    /// return type, which a leading `::` would extend (`::R ::Peer::f` is
    /// `::R::Peer::f`). The definition is at global scope, where this finds
    /// the same entity.
    #[must_use]
    pub fn declarator(&self) -> String {
        self.written()
    }

    /// The name `cxx::type_id!` takes, a hidden class by its typedef as cxx
    /// is told it. cxx drops a leading `::`, so none is written.
    #[must_use]
    pub fn type_id(&self) -> String {
        self.spelled(true)
    }

    /// The name rendered for `render`. In generated C++ it is written from
    /// the global namespace, `::ns::A`, so that no declaration of the same
    /// name in a scope the text lands in can take its place; a hidden class
    /// is `struct ::ns::A` in [`NamePosition::Type`] and its typedef
    /// `::ns::A_autocxx_unshadowed` in [`NamePosition::ClassName`]. One with
    /// no class-key is its typedef in both.
    #[must_use]
    pub fn render(&self, render: Render) -> String {
        match render {
            Render::Written => self.written(),
            Render::Cpp(_) if self.builtin => self.item.clone(),
            Render::Cpp(position) => {
                let spelling = self
                    .hidden
                    .as_ref()
                    .map_or(Spelling::Plain, |hidden| hidden.spelling(position));
                let spelled = self.spelled(spelling == Spelling::Alias);
                match spelling {
                    Spelling::ClassKey(tag) => format!("{tag} ::{spelled}"),
                    Spelling::Plain | Spelling::Alias => format!("::{spelled}"),
                }
            }
        }
    }
}

/// Whether `text` is a fundamental type: `int`, `unsigned long long`.
fn is_fundamental(text: &str) -> bool {
    let mut words = text.split(' ').peekable();
    words.peek().is_some() && words.all(|word| FUNDAMENTAL_WORDS.contains(&word))
}

/// `text` split at each `::` outside template arguments and parentheses: the
/// segments before the last, and the last. A leading `::` names the global
/// namespace, which is no segment.
pub fn split_scopes(text: &str) -> (Vec<&str>, &str) {
    let text = text.strip_prefix("::").unwrap_or(text);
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
    /// The text, which is checked where it reaches the engine: see
    /// [`super::clang_type_text::observe`].
    #[must_use]
    #[track_caller]
    pub fn new(text: String) -> Self {
        super::clang_type_text::observe(&text);
        Self(text)
    }

    /// A part of a text checked as a whole, which reading it kept as text.
    #[must_use]
    pub const fn part_of_checked(text: String) -> Self {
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
    use super::{AliasKind, CppName, NamePosition, Render, ScopeKind};

    #[test]
    fn renders_each_form() {
        let name = CppName::in_namespace("a::b", "Outer::Inner");
        assert_eq!(name.cpp(), "::a::b::Outer::Inner");
        assert_eq!(name.written(), "a::b::Outer::Inner");
        assert_eq!(name.in_its_namespace(), "Outer::Inner");
        assert_eq!(CppName::in_namespace("a", "A").in_its_namespace(), "A");
        assert_eq!(CppName::in_namespace("", "O::I").in_its_namespace(), "O::I");
        assert_eq!(name.declarator(), "a::b::Outer::Inner");
        assert_eq!(name.member("f").cpp(), "::a::b::Outer::Inner::f");
    }

    #[test]
    fn global_names_and_libraries() {
        assert_eq!(CppName::global("A").cpp(), "::A");
        assert_eq!(CppName::global("A").written(), "A");
        assert_eq!(CppName::in_namespace("", "A").cpp(), "::A");
        assert_eq!(CppName::in_namespace("", "::A").cpp(), "::A");
        assert_eq!(CppName::in_namespace("ns", "::A").cpp(), "::ns::A");
        assert_eq!(
            CppName::from_text("::ns::A", ScopeKind::Namespace).written(),
            "ns::A"
        );
        assert_eq!(
            CppName::in_namespace("ns", "unsigned long").cpp(),
            "::ns::unsigned long"
        );
        assert_eq!(CppName::std("move").cpp(), "::std::move");
        assert_eq!(CppName::rust("Str").cpp(), "::rust::Str");
        assert_eq!(CppName::rust("Str").written(), "rust::Str");
    }

    /// Only a hidden class outside every anonymous namespace is named by its
    /// class-key; every other alias names its class everywhere.
    #[test]
    fn each_alias_kind_decides_its_class_key() {
        assert_eq!(
            AliasKind::Unshadowed.class_key(Some("union"), false),
            Some("union")
        );
        assert_eq!(AliasKind::Unshadowed.class_key(Some("union"), true), None);
        assert_eq!(AliasKind::Exposed.class_key(Some("class"), false), None);
        assert_eq!(AliasKind::NestedAbstract.class_key(None, false), None);
        assert_eq!(
            [
                AliasKind::Unshadowed,
                AliasKind::Exposed,
                AliasKind::NestedAbstract
            ]
            .map(AliasKind::role),
            ["unshadowed", "exposed", "nested"]
        );
        assert!(!AliasKind::Unshadowed.encloses_exposed_names());
        assert!(AliasKind::Exposed.encloses_exposed_names());
    }

    /// Segments are kept as written, whatever text they hold.
    #[test]
    fn segments_are_joined_as_written() {
        assert_eq!(
            CppName::in_scopes(ScopeKind::Namespace, ["a", "b"], "c").written(),
            "a::b::c"
        );
        assert_eq!(
            CppName::in_scopes(ScopeKind::Namespace, Vec::<String>::new(), "c").written(),
            "c"
        );
        assert_eq!(
            CppName::in_scopes(ScopeKind::Class, [""], "c").written(),
            "::c"
        );
        assert_eq!(
            CppName::in_scopes(ScopeKind::Class, ["V<a::b>"], "c").written(),
            "V<a::b>::c"
        );
        assert_eq!(CppName::written_path(["a", "loop_"]), "a::loop_");
        assert_eq!(CppName::written_path(Vec::<&str>::new()), "");
        assert_eq!(
            CppName::from_segments(ScopeKind::Namespace, ["a"]).map(|name| name.cpp()),
            Some("::a".to_string())
        );
        assert_eq!(
            CppName::global("std").member_of_namespace("").written(),
            "std::"
        );
    }

    #[test]
    fn fundamental_types_are_never_qualified() {
        for text in [
            "int",
            "unsigned long long",
            "void",
            "char16_t",
            "__int128",
            "unsigned __int128",
        ] {
            let name = CppName::from_text(text, ScopeKind::Namespace);
            assert_eq!(name.cpp(), text);
        }
        assert_eq!(
            CppName::from_text("uint32_t", ScopeKind::Namespace).cpp(),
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
        assert_eq!(name.cpp(), "::std::pair<a::B, c::D>::first");
    }

    #[test]
    fn a_hidden_class_by_position() {
        let name = CppName::in_namespace("ns", "A")
            .hidden(Some("class"), "ns::A_autocxx_unshadowed".into());
        assert_eq!(name.cpp(), "class ::ns::A");
        assert_eq!(
            name.render(Render::Cpp(NamePosition::ClassName)),
            "::ns::A_autocxx_unshadowed"
        );
        assert_eq!(name.written(), "ns::A");
        assert_eq!(name.type_id(), "ns::A_autocxx_unshadowed");
        let member = name.member("f");
        assert_eq!(member.cpp(), "::ns::A_autocxx_unshadowed::f");
        assert_eq!(
            member.render(Render::Cpp(NamePosition::ClassName)),
            "::ns::A_autocxx_unshadowed::f"
        );
        assert_eq!(member.written(), "ns::A::f");
        let nested = CppName::in_namespace("ns", "Outer::Inner")
            .hidden(Some("struct"), "ns::Outer_Inner_autocxx_unshadowed".into());
        assert_eq!(nested.cpp(), "struct ::ns::Outer::Inner");
        assert_eq!(
            nested.render(Render::Cpp(NamePosition::ClassName)),
            "::ns::Outer_Inner_autocxx_unshadowed"
        );
        assert_eq!(
            nested.member("f").cpp(),
            "::ns::Outer_Inner_autocxx_unshadowed::f"
        );
    }

    #[test]
    fn an_untagged_class_by_its_typedef_everywhere() {
        let name = CppName::in_namespace("n", "A").hidden(None, "n::A_autocxx_unshadowed".into());
        assert_eq!(name.cpp(), "::n::A_autocxx_unshadowed");
        assert_eq!(
            name.render(Render::Cpp(NamePosition::ClassName)),
            "::n::A_autocxx_unshadowed"
        );
        assert_eq!(name.type_id(), "n::A_autocxx_unshadowed");
        assert_eq!(name.written(), "n::A");
        assert_eq!(name.member("f").cpp(), "::n::A_autocxx_unshadowed::f");
    }

    /// A class nothing hides but generated C++ names by its typedef is that
    /// typedef in every position, and its own name in text a person reads.
    #[test]
    fn an_untagged_alias_in_every_position() {
        let nested = CppName::in_namespace("ns", "Outer")
            .member("Inner")
            .hidden(None, "ns::Outer_Inner_autocxx_nested".into());
        assert_eq!(nested.cpp(), "::ns::Outer_Inner_autocxx_nested");
        assert_eq!(
            nested.render(Render::Cpp(NamePosition::ClassName)),
            "::ns::Outer_Inner_autocxx_nested"
        );
        assert_eq!(nested.type_id(), "ns::Outer_Inner_autocxx_nested");
        assert_eq!(nested.written(), "ns::Outer::Inner");
    }
}
