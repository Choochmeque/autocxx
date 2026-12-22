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

use super::cpp_type::Builtin;
use super::entity::{EntityId, EntityKind, Segment};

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

/// The name of every anonymous namespace, as clang writes it.
pub const ANONYMOUS_NAMESPACE: &str = "(anonymous namespace)";

/// How generated C++ writes one scope of a name other than by its own name.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Respelling {
    /// In no rendering: an anonymous namespace C++ finds what it declares
    /// through, by the scope enclosing it.
    Omitted,
    /// In generated C++ only, the typedef naming this hidden class, with the
    /// scopes around it: it replaces every scope before it.
    Alias(String),
    /// In every rendering, the typedef naming this exposed class in its
    /// namespace: it replaces the classes of that namespace up to this one.
    Exposed(String),
    /// In every rendering, a text naming this scope from the global
    /// namespace, `autocxx_scope<::ns::A>::type`: it replaces every scope
    /// before it.
    Through(String),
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

/// A C++ entity as C++ names it: its [`EntityId`] and how generated C++
/// writes it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CppName {
    id: EntityId,
    /// Per scope of `id`, in order.
    respelled: Vec<Option<Respelling>>,
    /// A fundamental type such as `unsigned long` as written, which no scope
    /// qualifies.
    builtin: Option<String>,
    hidden: Option<Hidden>,
}

/// The words fundamental C++ types are spelled with.
const FUNDAMENTAL_WORDS: &[&str] = &[
    "void", "bool", "char", "wchar_t", "char8_t", "char16_t", "char32_t", "short", "int", "long",
    "signed", "unsigned", "float", "double", "__int128",
];

impl CppName {
    /// The name of `id`, written by its own scopes and name.
    #[must_use]
    pub fn of(id: EntityId) -> Self {
        Self {
            respelled: vec![None; id.scopes().len()],
            builtin: (id.kind() == EntityKind::Fundamental).then(|| id.name().to_string()),
            id,
            hidden: None,
        }
    }

    /// `item` declared at global scope.
    #[must_use]
    pub fn global(item: &str) -> Self {
        Self::in_scopes(ScopeKind::Namespace, Vec::<&str>::new(), item)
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
            let name = Builtin::named(text).map_or(text, |builtin| builtin.spelling());
            return Self {
                builtin: Some(text.to_string()),
                ..Self::of(EntityId::new(
                    Vec::new(),
                    name.to_string(),
                    EntityKind::Fundamental,
                ))
            };
        }
        let (scopes, item) = split_scopes(text);
        Self::in_scopes(kind, scopes, item)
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
        Self::of(EntityId::new(
            scopes
                .into_iter()
                .map(|(kind, name)| Segment::new(kind, name.as_ref().to_string()))
                .collect(),
            item.to_string(),
            EntityKind::Named,
        ))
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
        let (mut outer, last) = split_scopes(namespace);
        outer.push(last);
        let (classes, item) = split_scopes(rest);
        let scopes = outer
            .into_iter()
            .map(|segment| Segment::new(ScopeKind::Namespace, segment.to_string()))
            .chain(
                classes
                    .into_iter()
                    .map(|segment| Segment::new(ScopeKind::Class, segment.to_string())),
            )
            .collect();
        Self::of(EntityId::new(scopes, item.to_string(), EntityKind::Named))
    }

    /// The entity this names.
    #[must_use]
    pub const fn id(&self) -> &EntityId {
        &self.id
    }

    /// This name, of the Rust primitive which C++ writes this way.
    #[must_use]
    pub fn of_rust_builtin(mut self) -> Self {
        self.id = self.id.with_kind(EntityKind::RustBuiltin);
        self
    }

    /// This name inside the anonymous namespaces `anonymous`, each given as
    /// the number of the name's scopes outside it, outermost first.
    #[must_use]
    pub fn in_anonymous_namespaces(mut self, anonymous: &[usize]) -> Self {
        let mut scopes = self.id.scopes().to_vec();
        for (inserted, &outside) in anonymous.iter().enumerate() {
            let at = (outside + inserted).min(scopes.len());
            scopes.insert(
                at,
                Segment::new(
                    ScopeKind::AnonymousNamespace,
                    ANONYMOUS_NAMESPACE.to_string(),
                ),
            );
            self.respelled.insert(at, Some(Respelling::Omitted));
        }
        self.id = EntityId::new(scopes, self.id.name().to_string(), self.id.kind());
        self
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
        let mut respelled = self.respelled.clone();
        respelled.push(
            self.hidden
                .as_ref()
                .map(|hidden| Respelling::Alias(hidden.alias.clone())),
        );
        Self {
            id: self.id.nest(item, kind),
            respelled,
            builtin: None,
            hidden: None,
        }
    }

    /// `item`, a member of this class, named through `{template}<this>::type`
    /// rather than along this name.
    #[must_use]
    pub fn member_through(&self, template: &str, item: &str) -> Self {
        let through = format!("{template}<{}>::type", self.cpp());
        let mut name = self.member(item);
        if let Some(last) = name.respelled.last_mut() {
            *last = Some(Respelling::Through(through));
        }
        name
    }

    /// This name with each of its scopes from the one at `from` on named
    /// through `{template}<scope>::type`, as [`Self::member_through`] names
    /// a member.
    #[must_use]
    pub fn scopes_through(mut self, from: usize, template: &str) -> Self {
        for at in from..self.respelled.len() {
            let scopes = self.id.scopes();
            let (Some(outer), Some(scope), Some(respelled)) =
                (scopes.get(..at), scopes.get(at), self.respelled.get(..at))
            else {
                break;
            };
            let prefix = Self {
                id: EntityId::new(outer.to_vec(), scope.name.clone(), EntityKind::Named),
                respelled: respelled.to_vec(),
                builtin: None,
                hidden: None,
            };
            let through = format!("{template}<{}>::type", prefix.cpp());
            if let Some(scope) = self.respelled.get_mut(at) {
                *scope = Some(Respelling::Through(through));
            }
        }
        self
    }

    /// This name with the class among its scopes at `at` written as `alias`,
    /// a typedef in the class's namespace, in every rendering.
    #[must_use]
    pub fn scope_exposed_as(mut self, at: usize, alias: &str) -> Self {
        if let Some(scope) = self.respelled.get_mut(at) {
            *scope = Some(Respelling::Exposed(alias.to_string()));
        }
        self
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
        let mut out = self.scopes_spelled(Render::Written, false);
        out.push_str(self.item());
        out
    }

    /// The names of all its scopes, outermost first, an anonymous namespace
    /// [`Self::scope_names`] omits included, then its own as written.
    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.id
            .scopes()
            .iter()
            .map(|scope| scope.name.as_str())
            .chain(std::iter::once(self.item()))
    }

    /// The scopes a name of this entity writes, outermost first, each by
    /// its own name.
    pub fn scope_names(&self) -> impl Iterator<Item = &str> {
        self.id
            .scopes()
            .iter()
            .zip(&self.respelled)
            .filter(|(_, respelled)| !matches!(respelled, Some(Respelling::Omitted)))
            .map(|(scope, _)| scope.name.as_str())
    }

    /// The name as written inside its innermost namespace: `Outer::Inner`
    /// for `ns::Outer::Inner`. An unestablished scope counts as a class.
    #[must_use]
    pub fn in_its_namespace(&self) -> String {
        let mut out = self.scopes_spelled(Render::Written, true);
        out.push_str(self.item());
        out
    }

    /// The name's last segment as written: a fundamental type as spelled.
    fn item(&self) -> &str {
        self.builtin.as_deref().unwrap_or_else(|| self.id.name())
    }

    /// The scopes, each followed by `::`, as `render` writes them: a hidden
    /// class's alias only in generated C++. Where `in_namespace`, only those
    /// inside the innermost namespace.
    fn scopes_spelled(&self, render: Render, in_namespace: bool) -> String {
        let mut out = String::new();
        let mut classes_from = 0;
        for (scope, respelled) in self.id.scopes().iter().zip(&self.respelled) {
            match respelled {
                Some(Respelling::Omitted) => continue,
                Some(Respelling::Alias(path)) if render != Render::Written => {
                    out.clone_from(path);
                    classes_from = 0;
                }
                Some(Respelling::Through(path)) => {
                    out.clone_from(path);
                    classes_from = 0;
                }
                Some(Respelling::Exposed(alias)) => {
                    out.truncate(classes_from);
                    out.push_str(alias);
                }
                Some(Respelling::Alias(_)) | None => out.push_str(&scope.name),
            }
            out.push_str("::");
            if matches!(
                scope.kind,
                ScopeKind::Namespace | ScopeKind::AnonymousNamespace
            ) {
                if in_namespace {
                    out.clear();
                }
                classes_from = out.len();
            }
        }
        out
    }

    /// The scopes and name as generated C++ spells them, without the leading
    /// `::`: a hidden class as a scope, and the name itself where `alias`,
    /// by its typedef.
    fn spelled(&self, alias: bool) -> String {
        match &self.hidden {
            Some(hidden) if alias => hidden.alias.clone(),
            _ => {
                let mut out = self.scopes_spelled(Render::Cpp(NamePosition::Type), false);
                out.push_str(self.item());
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
        let scopes = self.id.scopes().iter().zip(&self.respelled);
        let written = scopes
            .clone()
            .rposition(|(_, respelled)| {
                matches!(
                    respelled,
                    Some(Respelling::Alias(_) | Respelling::Through(_))
                )
            })
            .map_or(0, |replaced| replaced + 1);
        self.builtin.is_none()
            && !by_alias
            && scopes.skip(written).any(|(scope, respelled)| {
                scope.kind == ScopeKind::AnonymousNamespace
                    && !matches!(respelled, Some(Respelling::Omitted))
            })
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
        match (render, &self.builtin) {
            (Render::Written, _) => self.written(),
            (Render::Cpp(_), Some(spelling)) => spelling.clone(),
            (Render::Cpp(position), None) => {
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
