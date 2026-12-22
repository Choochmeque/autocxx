// Copyright 2020 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use super::scope_prelude::SCOPE;
use crate::conversion::analysis::fun::function_wrapper::DeclaredCppType;
use crate::conversion::cpp_name::{
    split_scopes, AliasKind, ClangSpelling, CppName, NamePosition, Render, ScopeKind,
};
use crate::conversion::entity::{self, EntityId};
use crate::conversion::generated_names;
use crate::{
    conversion::{
        api::Api,
        apivec::ApiVec,
        name_index::{Entry, Kind, NameIndex, Phase, Scope},
        type_helpers::{is_pointer, ptr_is_mut, unwrap_const, unwrap_reference, unwrap_volatile},
        AnalysisPhase, ConvertErrorFromCpp,
    },
    parse_callbacks::CppOriginalName,
    types::{Namespace, NamespaceSpellings, QualifiedName},
};
use indexmap::map::IndexMap as HashMap;
use indexmap::set::IndexSet as HashSet;
use itertools::Itertools;
use quote::ToTokens;
use syn::Type;

/// The alias of each of `shadowed`, the types C++ won't look up by name, as
/// `names` allocates it from `<type>_autocxx_unshadowed`, past every item of
/// `apis` in the type's namespace and every namespace there
/// `is_declared_namespace` names. bindgen reports a C++ item of any such name.
/// Each of `exposed` not among them is given `<type>_autocxx_exposed`
/// likewise.
pub fn unshadowing_alias_names<P: AnalysisPhase>(
    apis: &ApiVec<P>,
    names: &mut NameIndex,
    is_declared_namespace: impl Fn(&Namespace, &str) -> bool,
    shadowed: HashSet<QualifiedName>,
    exposed: &HashSet<QualifiedName>,
) -> HashMap<QualifiedName, String> {
    names.forget_items();
    names.note_items(apis.iter(), Phase::Aliases);
    names.note_namespaces(apis.iter(), Phase::Aliases);
    // An item of an alias's shape stays in the way of the aliases named after
    // the parse, which may come after it is garbage collected.
    let roles = AliasKind::ALL.map(AliasKind::role);
    for api in apis.iter() {
        let name = api.name();
        let item = name.get_final_item();
        if generated_names::is_companion(item, &roles) {
            names.give(
                &Scope::Aliases(name.get_namespace().clone()),
                item,
                Entry::from_cpp(Kind::Type, Phase::Aliases, item, Some(item)),
            );
        }
    }
    let exposed: Vec<(QualifiedName, AliasKind)> = exposed
        .iter()
        .filter(|name| !shadowed.contains(*name))
        .map(|name| (name.clone(), AliasKind::Exposed))
        .collect();
    shadowed
        .into_iter()
        .map(|name| (name, AliasKind::Unshadowed))
        .chain(exposed)
        .map(|(name, kind)| {
            let ns = name.get_namespace();
            let stem = generated_names::companion(name.get_final_item(), kind.role());
            let alias =
                names.allocate_alias(ns, &stem, |candidate| is_declared_namespace(ns, candidate));
            (name, alias)
        })
        .collect()
}

/// The alias of each of `classes`, abstract classes nested in other classes
/// which have no alias of another kind, as `names` allocates it from
/// `<type>_autocxx_nested`. See [`CppNameMap::with_nested_abstract_aliases`].
pub fn nested_abstract_alias_names<'c>(
    classes: impl IntoIterator<Item = &'c QualifiedName>,
    names: &mut NameIndex,
) -> HashMap<QualifiedName, String> {
    classes
        .into_iter()
        .map(|name| {
            let stem =
                generated_names::companion(name.get_final_item(), AliasKind::NestedAbstract.role());
            let alias = names.allocate_alias(name.get_namespace(), &stem, |_| false);
            (name.clone(), alias)
        })
        .collect()
}

/// A pattern matching every alias name of each [`AliasKind`], for bindgen's
/// allowlist: bindgen reports a C++ item of such a name, which the alias is
/// numbered past.
pub fn unshadowing_alias_pattern() -> String {
    generated_names::companion_pattern(&AliasKind::ALL.map(AliasKind::role))
}

/// A typedef we generate so that a type whose name is hidden by a same-named
/// variable, function or enumerator can still be named where C++ takes a
/// class name and no class-key. The other kinds of [`AliasKind`] are typedefs
/// of the same shape: an exposed type's, below, and an abstract nested
/// class's, see [`CppNameMap::with_nested_abstract_aliases`].
///
/// C++ lets a variable hide a type of the same name in the same scope, which
/// POSIX does all over the place (`struct stat` and `extern struct stat stat`,
/// `struct timeval`, `struct timezone`...), and a function or an enumerator
/// hides a type in exactly the same way (`struct foo {...}; void foo();`).
/// Once hidden, the type can only be named with an elaborated type specifier -
/// `struct stat` rather than `stat` - and that is how the C++ we generate
/// names it wherever C++ takes a type: see [`CppName::render`].
///
/// It is not allowed everywhere. `cxx` generates its own C++ referring to
/// `::stat`, and an elaborated specifier can't appear in the `#[cxx_name]`
/// attribute through which we'd have to ask for something else, because
/// `cxx` requires that to be a single identifier. Nor can one be a functional
/// cast, a base-specifier, a mem-initializer, the type of a new-expression
/// with a braced initializer (GCC rejects it) or a scope before `::`. So we
/// emit, once, a typedef which uses the elaborated specifier:
///
/// ```cpp
/// typedef struct stat stat_autocxx_unshadowed;
/// ```
///
/// and use `stat_autocxx_unshadowed` in those places: in the
/// `#[cxx_name]`/`#[namespace]` pair and `type_id!` string which decide what
/// `cxx` generates, and in [`NamePosition::ClassName`] in our own C++. A
/// typedef name is not hidden by the declaration which hid the type.
///
/// The typedef is emitted in the type's own namespace so that only the final
/// segment of the name changes; everything else about how `cxx` and the rest of
/// the engine see the type is unaffected. In particular the alias is a pure
/// type alias, so layout, size and alignment are those of the original type and
/// no `ExternType::Kind` obligation changes.
///
/// The alias does change the `type_id!` string, which is how `cxx` decides that
/// two bridges are talking about the same C++ type. A hand-written
/// `cxx::bridge` sharing one of these types would have to name the alias too,
/// and so would another `include_cpp!` block importing it with
/// `extern_cpp_type!`, which spells it by its own name. A mismatch is a compile
/// error rather than anything worse.
///
/// A class, union, enum or typedef C++ names through a public
/// using-declaration which exposes it or a class enclosing it, `D::T` for a
/// `T` its base keeps protected, gets such a typedef too, with no class-key,
/// and so does each one inside it, spelled through the alias of the type enclosing it. MSVC
/// checks access along a nested-name-specifier passing through `D::T` as if
/// it passed through the base's `T`, so `D::T::Inner` and `&D::T::f` do not
/// compile there; through an alias they do, on every compiler. A name inside
/// such a type which gets no alias is spelled through the enclosing one's.
pub struct UnshadowingAlias {
    /// `struct`, `class`, `union` or `enum`: the class-key C++ defined the type
    /// with. `struct` and `class` are interchangeable here, but the other one
    /// draws `-Wmismatched-tags` from clang and C4099 from MSVC, which the
    /// typedef's pragmas silence only for a header that mixes the two itself.
    /// `None` where the type's own name is not hidden, and so needs no tag:
    /// a type exposed through a using-declaration, or an abstract class
    /// nested in a class.
    pub(crate) tag: Option<&'static str>,
    /// The type as it would be named without the alias, e.g. `ns::bar` or
    /// `ns::Outer::Inner`.
    pub(crate) original: CppName,
    /// The final segment of the alias, e.g. `bar_autocxx_unshadowed`.
    pub(crate) alias: String,
    /// The anonymous namespaces enclosing the type, per
    /// [`crate::parse_callbacks::ParseCallbackResults::anonymous_namespaces_enclosing`].
    /// The typedef goes inside them and names the type unqualified, and
    /// generated C++ names the type by the alias in every position: MSVC
    /// finds no class by a qualified elaborated name through a
    /// using-directive where a value of the named scope hides it.
    pub(crate) anonymous_namespaces: Vec<usize>,
}

/// What a `cxx::bridge` tells cxx of a type: the `#[namespace]` and
/// `#[cxx_name]` it declares the type by, and the name `cxx::type_id!` takes
/// for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CxxDecl {
    /// The entity declared.
    entity: EntityId,
    /// Empty for the global namespace. cxx names no class, so a class
    /// enclosing the type is a namespace here.
    pub namespace: String,
    /// `None` where cxx is told the Rust name.
    pub cxx_name: Option<String>,
    pub type_id: String,
}

impl entity::Derived for CxxDecl {
    fn entity(&self) -> &EntityId {
        &self.entity
    }

    fn verdict(&self, legacy: &Self) -> String {
        let renderings: [(&str, entity::Rendering<Self>); 3] = [
            ("namespace", |decl| decl.namespace.clone()),
            ("cxx_name", |decl| decl.cxx_name.clone().unwrap_or_default()),
            ("type_id", |decl| decl.type_id.clone()),
        ];
        entity::first_difference(self, legacy, &renderings)
    }
}

/// Map from `QualifiedName` to original C++ name. Original C++ name does not
/// include the namespace, which is the namespace in the `QualifiedName`, spelled
/// as C++ does by the [`NamespaceSpellings`] given.
/// The "original C++ name" is mostly relevant in the case of nested types,
/// where the typename might be `A::B` within a namespace `C::D`.
pub struct CppNameMap {
    original_names: HashMap<QualifiedName, CppOriginalName>,
    /// Types whose plain C++ name is hidden by a variable, function or
    /// enumerator, and the typedef we generate to get at them anyway.
    unshadowing_aliases: HashMap<QualifiedName, UnshadowingAlias>,
    /// The types C++ names through a using-declaration which exposes them or
    /// a type enclosing them, spelled through the nearest alias enclosing
    /// them: see [`UnshadowingAlias`].
    exposed: HashSet<QualifiedName>,
    namespace_spellings: NamespaceSpellings,
}

impl CppNameMap {
    /// Look through the APIs we've found to assemble the original name
    /// map. `shadowed_types` holds the names which C++ won't look up as
    /// types, per [`crate::conversion::parse::find_shadowed_types`], each with
    /// its alias, per [`unshadowing_alias_names`], and `shadowed_classes`
    /// those of them C++ defined as a `class`. `exposed` holds the types C++
    /// names through a using-declaration, whose aliases `shadowed_types`
    /// holds too.
    pub(crate) fn new_from_apis<T: AnalysisPhase>(
        apis: &ApiVec<T>,
        shadowed_types: &HashMap<QualifiedName, String>,
        shadowed_classes: &HashSet<QualifiedName>,
        exposed: &HashSet<QualifiedName>,
    ) -> Self {
        let original_names: HashMap<_, _> = apis
            .iter()
            .filter_map(|api| {
                api.cpp_name()
                    .map(|cpp_name| (api.name().clone(), cpp_name.clone()))
            })
            .collect();
        let unshadowing_aliases = apis
            .iter()
            .filter_map(|api| {
                let alias = shadowed_types.get(api.name())?;
                // Only a class, struct, union or enum can be named with an
                // elaborated type specifier, so those are the only kinds we can
                // rescue. A typedef whose name is shadowed cannot be named at
                // all. Those are also the kinds a name may be nested in. An
                // exposed name needs no class-key, so an exposed typedef gets
                // an alias too, which cxx and the bindings then both name.
                let tag = match api {
                    Api::Struct { .. }
                    | Api::ForwardDeclaration { .. }
                    | Api::Enum { .. }
                    | Api::Typedef { .. }
                    | Api::OpaqueTypedef { .. }
                        if exposed.contains(api.name()) =>
                    {
                        None
                    }
                    // A class declared in a class template is a template too,
                    // which no typedef can name without its arguments.
                    Api::Struct { details, .. } if !details.item.generics.params.is_empty() => {
                        return None
                    }
                    Api::Struct { details, .. } if is_union(&details.item) => Some("union"),
                    Api::Struct { .. } | Api::ForwardDeclaration { .. }
                        if shadowed_classes.contains(api.name()) =>
                    {
                        Some("class")
                    }
                    Api::Struct { .. } | Api::ForwardDeclaration { .. } => Some("struct"),
                    Api::Enum { .. } => Some("enum"),
                    _ => return None,
                };
                let name = api.name();
                Some((
                    name.clone(),
                    UnshadowingAlias {
                        tag,
                        original: unaliased_cpp_name(
                            &original_names,
                            &NamespaceSpellings::default(),
                            name,
                        ),
                        alias: alias.clone(),
                        anonymous_namespaces: Vec::new(),
                    },
                ))
            })
            .collect();
        Self {
            original_names,
            unshadowing_aliases,
            exposed: exposed.clone(),
            namespace_spellings: NamespaceSpellings::default(),
        }
        .aim_aliases()
    }

    /// Spell namespaces bindgen renamed as C++ does.
    pub(crate) fn with_namespace_spellings(mut self, spellings: NamespaceSpellings) -> Self {
        self.namespace_spellings = spellings;
        self.aim_aliases()
    }

    /// Point each alias at its type, spelled through the alias of the type
    /// exposed through a using-declaration which encloses it, if one does.
    fn aim_aliases(mut self) -> Self {
        let targets: Vec<(QualifiedName, CppName)> = self
            .unshadowing_aliases
            .keys()
            .map(|name| {
                let target = self.in_its_anonymous_namespaces(
                    name,
                    self.exposed_scopes(name, self.unaliased(name)),
                );
                entity::check(&target, || {
                    self.legacy_exposed_spelling(name)
                        .unwrap_or_else(|| self.unaliased(name))
                });
                (name.clone(), target)
            })
            .collect();
        for (name, target) in targets {
            if let Some(alias) = self.unshadowing_aliases.get_mut(&name) {
                alias.original = target;
            }
        }
        self
    }

    /// Place each alias inside the anonymous namespaces `enclosing` gives
    /// for its type.
    pub(crate) fn with_anonymous_namespaces(
        mut self,
        enclosing: &HashMap<QualifiedName, Vec<usize>>,
    ) -> Self {
        for (name, alias) in &mut self.unshadowing_aliases {
            if let Some(anonymous) = enclosing.get(name) {
                alias.anonymous_namespaces.clone_from(anonymous);
            }
        }
        self.aim_aliases()
    }

    /// `name`, a name of `qual_name`, inside the anonymous namespaces its
    /// alias records around it. Every name this map gives a type is placed
    /// here.
    fn in_its_anonymous_namespaces(&self, qual_name: &QualifiedName, name: CppName) -> CppName {
        match self.unshadowing_aliases.get(qual_name) {
            Some(alias) => name.in_anonymous_namespaces(&alias.anonymous_namespaces),
            None => name,
        }
    }

    /// Name each of `classes`, abstract classes nested in other classes, by a
    /// typedef at namespace scope as well, the way [`UnshadowingAlias`] names
    /// a hidden type: the one `aliases` gives it, per
    /// [`nested_abstract_alias_names`]. A class with none keeps its own name. cxx names a type through `#[namespace]` and
    /// `#[cxx_name]`, which cannot say that a scope is a class. The other way
    /// to declare a type to cxx, an alias of the bindgen type, lets cxx
    /// construct the type in its `UniquePtr` support, which C++ refuses for
    /// an abstract class.
    pub(crate) fn with_nested_abstract_aliases(
        mut self,
        classes: &HashSet<QualifiedName>,
        aliases: &HashMap<QualifiedName, String>,
    ) -> Self {
        for name in classes {
            if self.unshadowing_aliases.contains_key(name) {
                continue;
            }
            let Some(alias) = aliases.get(name) else {
                continue;
            };
            let alias = UnshadowingAlias {
                tag: None,
                original: unaliased_cpp_name(&self.original_names, &self.namespace_spellings, name),
                alias: alias.clone(),
                anonymous_namespaces: Vec::new(),
            };
            self.unshadowing_aliases.insert(name.clone(), alias);
        }
        self
    }

    /// `name`, the name of `qual_name`, a type C++ names through a
    /// using-declaration, with the alias of the nearest type enclosing it
    /// which has one written for that type, and each scope inside it, or
    /// inside its outermost class where none does, through [`SCOPE`]: a
    /// class enclosing it which has no binding has no alias. `name` as it is
    /// for any other type, and for one no class encloses.
    fn exposed_scopes(&self, qual_name: &QualifiedName, name: CppName) -> CppName {
        if !self.exposed.contains(qual_name) || !self.original_names.contains_key(qual_name) {
            return name;
        }
        let ns = qual_name.get_namespace();
        let scopes = name.id().scopes();
        let enclosing = self
            .unshadowing_aliases
            .iter()
            .filter(|(enclosing, alias)| {
                self.alias_kind(enclosing, alias).encloses_exposed_names()
                    && *enclosing != qual_name
                    && enclosing.get_namespace() == ns
                    && self.original_names.contains_key(*enclosing)
            })
            .filter_map(|(enclosing, alias)| {
                let id = self.unaliased(enclosing).id().clone();
                let depth = id.scopes().len();
                let encloses = scopes.get(..depth) == Some(id.scopes())
                    && scopes
                        .get(depth)
                        .is_some_and(|scope| scope.name == id.name());
                encloses.then_some((depth, alias.alias.as_str()))
            })
            .max_by_key(|(depth, _)| *depth);
        match enclosing {
            Some((depth, alias)) => name
                .scope_exposed_as(depth, alias)
                .scopes_through(depth + 1, SCOPE),
            None => {
                let classes = scopes
                    .iter()
                    .position(|scope| scope.kind == ScopeKind::Class);
                match classes {
                    Some(outermost) => name.scopes_through(outermost + 1, SCOPE),
                    None => name,
                }
            }
        }
    }

    /// What [`Self::exposed_scopes`] gives, spelled from the text of the C++
    /// names: `None` where that gives the name unchanged.
    fn legacy_exposed_spelling(&self, qual_name: &QualifiedName) -> Option<CppName> {
        if !self.exposed.contains(qual_name) {
            return None;
        }
        let cpp_name = self.original_names.get(qual_name)?.for_original_name_map();
        let ns = qual_name.get_namespace();
        let enclosing = self
            .unshadowing_aliases
            .iter()
            .filter(|(name, alias)| {
                self.alias_kind(name, alias).encloses_exposed_names()
                    && *name != qual_name
                    && name.get_namespace() == ns
            })
            .filter_map(|(name, alias)| {
                let enclosing = self.original_names.get(name)?.for_original_name_map();
                let rest = cpp_name.strip_prefix(enclosing)?.strip_prefix("::")?;
                Some((enclosing.len(), alias.alias.as_str(), rest))
            })
            .max_by_key(|(len, _, _)| *len);
        let (outermost, rest) = match enclosing {
            Some((_, alias, rest)) => (alias, rest),
            None => {
                let outermost = *split_scopes(cpp_name).0.first()?;
                (outermost, cpp_name.get(outermost.len() + 2..)?)
            }
        };
        let (mut segments, item) = split_scopes(rest);
        segments.push(item);
        let (first, inner) = segments.split_first()?;
        let named = self
            .namespace_spellings
            .cpp_name_with_final_item(qual_name, outermost)
            .member(first);
        Some(
            inner
                .iter()
                .fold(named, |scope, segment| scope.member_through(SCOPE, segment)),
        )
    }

    /// Whether a name may be spelled through [`SCOPE`], whose prelude must
    /// then precede it.
    pub(crate) fn names_through_scopes(&self) -> bool {
        !self.exposed.is_empty()
    }

    /// The name of `qual_name` without its alias.
    fn unaliased(&self, qual_name: &QualifiedName) -> CppName {
        unaliased_cpp_name(&self.original_names, &self.namespace_spellings, qual_name)
    }

    /// [`Self::cpp_name`] of `qual_name` if it is a type C++ names through a
    /// using-declaration, whose own spelling may not reach inside it.
    pub(crate) fn exposed_name(&self, qual_name: &QualifiedName) -> Option<CppName> {
        self.exposed
            .contains(qual_name)
            .then(|| self.cpp_name(qual_name))
    }

    /// Also spell the names in `parsed` of items no longer among the APIs,
    /// which an instantiation's arguments may still name.
    pub(crate) fn with_discarded_names(
        mut self,
        parsed: &HashMap<QualifiedName, CppOriginalName>,
    ) -> Self {
        for (name, cpp_name) in parsed {
            self.original_names
                .entry(name.clone())
                .or_insert_with(|| cpp_name.clone());
        }
        self
    }

    /// `ns` as C++ writes it.
    pub(crate) fn namespace(&self, ns: &Namespace) -> String {
        self.namespace_spellings.cpp_path(ns)
    }

    /// `rest`, already spelled as C++ does, inside `ns`.
    pub(crate) fn name_in(&self, ns: &Namespace, rest: &str) -> CppName {
        CppName::in_namespace(&self.namespace(ns), rest)
    }

    /// The name bindgen gave the item, with its namespace spelled as C++
    /// does: nested classes stay flattened.
    pub(crate) fn respelled(&self, name: &QualifiedName) -> CppName {
        respell_namespace(&self.namespace_spellings, name)
    }

    /// Build a name map for use during the analysis phases, which spell C++
    /// type names only to use them as lookup keys - never to emit them. The
    /// unshadowing aliases don't exist yet at that point and would only make
    /// those keys harder to match up.
    pub(crate) fn new_for_analysis<T: AnalysisPhase>(apis: &ApiVec<T>) -> Self {
        Self::new_from_apis(apis, &HashMap::new(), &HashSet::new(), &HashSet::new())
    }

    /// The aliases we need to emit typedefs for, in the order the types were
    /// found, each after the one it is spelled through.
    pub(crate) fn unshadowing_aliases(
        &self,
    ) -> impl Iterator<Item = (&QualifiedName, &UnshadowingAlias)> {
        self.unshadowing_aliases.iter().sorted_by_key(|(name, _)| {
            self.original_names.get(*name).map_or(0, |cpp_name| {
                cpp_name.for_original_name_map().matches("::").count()
            })
        })
    }

    /// Which kind `alias`, the alias of `name`, is: a hidden class's carries
    /// the class-key it was defined with, and of the others an exposed
    /// type's is the one [`Self::exposed`] holds.
    fn alias_kind(&self, name: &QualifiedName, alias: &UnshadowingAlias) -> AliasKind {
        if alias.tag.is_some() {
            AliasKind::Unshadowed
        } else if self.exposed.contains(name) {
            AliasKind::Exposed
        } else {
            AliasKind::NestedAbstract
        }
    }

    /// The unshadowing alias for this type, if it has one. This is the name
    /// `cxx` must use, via `#[cxx_name]`, since the type's real name is hidden.
    pub(crate) fn unshadowing_alias(&self, qual_name: &QualifiedName) -> Option<&str> {
        self.unshadowing_aliases
            .get(qual_name)
            .map(|alias| alias.alias.as_str())
    }

    /// Imagine a nested struct in `namespace::outer::inner`
    /// This function converts from the bindgen name, `namespace::outer_inner`,
    /// to `namespace::outer::inner`. A type with an alias carries it; see
    /// [`CppName::render`]. A type inside an anonymous namespace is named by
    /// its alias in every position: MSVC finds no class by a qualified
    /// elaborated name through a using-directive where a value of the named
    /// scope hides it.
    #[track_caller]
    pub(crate) fn cpp_name(&self, qual_name: &QualifiedName) -> CppName {
        let name = self.derived_name(qual_name);
        entity::check(&name, || self.legacy_cpp_name(qual_name));
        name
    }

    /// [`Self::cpp_name`], built from the structure of the names this map
    /// holds: the type's scopes, the anonymous namespaces around it and how
    /// generated C++ writes each.
    fn derived_name(&self, qual_name: &QualifiedName) -> CppName {
        let name = self.unaliased(qual_name);
        let Some(alias) = self.unshadowing_aliases.get(qual_name) else {
            return self.exposed_scopes(qual_name, name);
        };
        let class_key = self
            .alias_kind(qual_name, alias)
            .class_key(alias.tag, !alias.anonymous_namespaces.is_empty());
        self.in_its_anonymous_namespaces(qual_name, name).hidden(
            class_key,
            self.namespace_spellings
                .cpp_name_with_final_item(qual_name, &alias.alias)
                .written(),
        )
    }

    /// What [`Self::derived_name`] gives, spelled from the text of the C++
    /// names.
    fn legacy_cpp_name(&self, qual_name: &QualifiedName) -> CppName {
        let Some(alias) = self.unshadowing_aliases.get(qual_name) else {
            return self
                .legacy_exposed_spelling(qual_name)
                .unwrap_or_else(|| self.unaliased(qual_name));
        };
        let class_key = self
            .alias_kind(qual_name, alias)
            .class_key(alias.tag, !alias.anonymous_namespaces.is_empty());
        unaliased_cpp_name(&self.original_names, &self.namespace_spellings, qual_name).hidden(
            class_key,
            self.namespace_spellings
                .cpp_name_with_final_item(qual_name, &alias.alias)
                .written(),
        )
    }

    /// The name of the type `typ` names: a Rust primitive's is an entity of
    /// its own kind, named in C++ by the type it stands for.
    #[track_caller]
    fn path_name(&self, typ: &syn::TypePath) -> CppName {
        let name = self.cpp_name(&QualifiedName::from_type_path(typ));
        if QualifiedName::is_rust_path(typ) {
            name.of_rust_builtin()
        } else {
            name
        }
    }

    /// What cxx is told of `qual_name`, a type: a hidden one by its typedef
    /// in its namespace, one C++ names inside classes by the innermost
    /// segment of that name in a namespace of every scope around it, any
    /// other by its own name in its namespace.
    #[track_caller]
    pub(crate) fn cxx_decl(&self, qual_name: &QualifiedName) -> CxxDecl {
        let name = self.derived_name(qual_name);
        let entity = name.id();
        let namespace = self.namespace(qual_name.get_namespace());
        let (namespace, cxx_name) = match self.unshadowing_alias(qual_name) {
            Some(alias) => (namespace, Some(alias.to_string())),
            None if self.original_names.contains_key(qual_name) => (
                CppName::written_path(name.scope_names()),
                Some(entity.name().to_string()),
            ),
            None => (namespace, None),
        };
        let decl = CxxDecl {
            entity: entity.clone(),
            namespace,
            cxx_name,
            type_id: name.type_id(),
        };
        entity::check(&decl, || self.legacy_cxx_decl(qual_name));
        decl
    }

    /// What [`Self::cxx_decl`] gives, spelled from the text of the C++
    /// names.
    fn legacy_cxx_decl(&self, qual_name: &QualifiedName) -> CxxDecl {
        let ns = qual_name.get_namespace();
        let mut ns_components: Vec<_> = if ns.is_empty() {
            Vec::new()
        } else {
            vec![self.namespace(ns)]
        };
        let mut cxx_name = None;
        if let Some(alias) = self.unshadowing_alias(qual_name) {
            cxx_name = Some(alias.to_string());
        } else if let Some(cpp_name) = self.get(qual_name) {
            let cpp_name = cpp_name.to_qualified_name();
            cxx_name = Some(cpp_name.get_final_item().to_string());
            ns_components.extend(cpp_name.ns_segment_iter().map(ToString::to_string));
        }
        let name = self.legacy_cpp_name(qual_name);
        CxxDecl {
            entity: name.id().clone(),
            namespace: CppName::written_path(&ns_components),
            cxx_name,
            type_id: name.type_id(),
        }
    }

    /// [`Self::cpp_name`] rendered for generated C++ at `position`.
    pub(crate) fn spell(&self, qual_name: &QualifiedName, position: NamePosition) -> String {
        self.cpp_name(qual_name).render(Render::Cpp(position))
    }

    /// Convert a type to its C++ spelling.
    pub(crate) fn spell_type(
        &self,
        ty: &Type,
        render: Render,
    ) -> Result<String, ConvertErrorFromCpp> {
        match ty {
            Type::Path(typ) => {
                // bindgen's `const` marker is an alias, not a C++ name: it
                // records a qualifier Rust cannot spell, so it has to be
                // written back as one rather than looked up.
                //
                // Where it qualifies a pointer the qualifier goes after it -
                // `int* const` is a const pointer to a mutable int, where
                // `const int*` is the opposite type entirely, and the marker
                // means the first. Everywhere else C++ takes the prefix.
                //
                // A marker *inside* a pointer - a C++ `int* const*` - arrives
                // as a `*const` whose pointee carries the marker, which is one
                // fact written twice: `spell_pointee` drops the pointer's own
                // `const` when the pointee has already said it. A plain
                // template class reaches that shape, which is why it is
                // handled rather than described -
                // `test_template_class_with_const_pointer_argument`.
                // See google/autocxx#799.
                if let Some(inner) = unwrap_const(typ) {
                    return self.qualified("const", inner, render);
                }
                // The volatile marker is written back the same way and placed by
                // the same rule. No path reaches this today: the one place a
                // type is named in C++ without being converted first is a
                // template instantiation's arguments, and a `volatile` argument
                // is refused before it gets there. It is here because the
                // alternative, should a path ever reach it, is emitting
                // `__bindgen_marker_Volatile` as if it were a C++ type name.
                if let Some(inner) = unwrap_volatile(typ) {
                    return self.qualified("volatile", inner, render);
                }
                // A reference bindgen marked, as a template argument is
                // written: `std::pair<A&, B&>`.
                for (rvalue, suffix) in [(false, "&"), (true, "&&")] {
                    if let Some(ptr) = unwrap_reference(typ, rvalue) {
                        let pointee =
                            self.spell_pointee(&ptr.elem, ptr_is_mut(&ptr.mutability), render)?;
                        return Ok(format!("{pointee}{suffix}"));
                    }
                }
                // An argument of a specialization bindgen named by its C++
                // spelling, built from the declarations clang names: that
                // spelling is the argument, and the Rust path beside it -
                // bindgen's flattened name - is not consulted.
                if let Some(spelling) = cpp_name_of(typ) {
                    return Ok(spelling.as_str().to_string());
                }
                // If this is a std::unique_ptr we do need to pass
                // its argument through.
                let root = self.path_name(typ);
                // Strip all Pins from type names when describing them in C++.
                // Only cxx's carries an argument: a class of the user's named
                // `Pin` is spelled as any other.
                if root.written() == "Pin" {
                    if let Some(syn::PathSegment {
                        arguments: syn::PathArguments::AngleBracketed(ab),
                        ..
                    }) = typ.path.segments.last()
                    {
                        if let Some(syn::GenericArgument::Type(gat)) = ab.args.first() {
                            return self.spell_type(gat, render);
                        }
                    }
                }
                let suffix = match &typ.path.segments.last().unwrap().arguments {
                    syn::PathArguments::AngleBracketed(ab) => {
                        let results: Result<Vec<_>, _> = ab
                            .args
                            .iter()
                            .map(|x| match x {
                                syn::GenericArgument::Type(gat) => self.spell_type(gat, render),
                                _ => Ok(String::new()),
                            })
                            .collect();
                        Some(results?.join(", "))
                    }
                    syn::PathArguments::None | syn::PathArguments::Parenthesized(_) => None,
                };
                let root = root.render(render);
                match suffix {
                    None => Ok(root),
                    Some(suffix) => Ok(format!("{root}<{suffix}>")),
                }
            }
            Type::Reference(typr) => match &*typr.elem {
                Type::Path(typ) if typ.path.is_ident("str") => {
                    Ok(CppName::rust("Str").render(render))
                }
                _ => Ok(format!(
                    "{}&",
                    self.spell_pointee(&typr.elem, typr.mutability.is_some(), render)?
                )),
            },
            Type::Ptr(typp) => Ok(format!(
                "{}*",
                self.spell_pointee(&typp.elem, ptr_is_mut(&typp.mutability), render)?
            )),
            // A `std::array<T, N>`, which is the only array that reaches
            // here: `check_signature_array` turns down every other one, a C++
            // function cannot take or return a C array by value, and a
            // concrete instantiation naming an array is refused where it is
            // made. cxx spells a Rust `[T; N]` this way too, so the wrapper
            // this writes and the bridge cxx checks it against agree.
            Type::Array(arr) => {
                let syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Int(len),
                    ..
                }) = &arr.len
                else {
                    return Err(ConvertErrorFromCpp::UnsupportedType(
                        ty.to_token_stream().to_string(),
                    ));
                };
                Ok(format!(
                    "{}<{}, {}>",
                    CppName::std("array").render(render),
                    self.spell_type(&arr.elem, render)?,
                    len.base10_digits()
                ))
            }
            Type::FnPtr(_)
            | Type::Group(_)
            | Type::ImplTrait(_)
            | Type::Infer(_)
            | Type::Macro(_)
            | Type::Never(_)
            | Type::Paren(_)
            | Type::Slice(_)
            | Type::TraitObject(_)
            | Type::Tuple(_)
            | Type::Verbatim(_) => Err(ConvertErrorFromCpp::UnsupportedType(
                ty.to_token_stream().to_string(),
            )),
            _ => Err(ConvertErrorFromCpp::UnknownType(
                ty.to_token_stream().to_string(),
            )),
        }
    }

    /// What a pointer or reference refers to, `const` unless `is_mut`.
    ///
    /// A `const` pointee reaches us twice when bindgen marked it: as `*const`,
    /// and as the marker on the pointee itself. They are one fact, so it is
    /// said once.
    pub(crate) fn spell_pointee(
        &self,
        pointee: &Type,
        is_mut: bool,
        render: Render,
    ) -> Result<String, ConvertErrorFromCpp> {
        let says_const = matches!(pointee, Type::Path(typ) if unwrap_const(typ).is_some());
        if is_mut || says_const {
            self.spell_type(pointee, render)
        } else {
            self.qualified("const", pointee, render)
        }
    }

    /// A type in a function's signature, as C++ declared it.
    pub(crate) fn spell_declared(
        &self,
        ty: &DeclaredCppType,
        render: Render,
    ) -> Result<String, ConvertErrorFromCpp> {
        match ty {
            DeclaredCppType::Plain(ty) => self.spell_type(ty, render),
            DeclaredCppType::Spelled(spelled) => Ok(spelled.as_str().to_string()),
            DeclaredCppType::RValueReference { pointee, mutable } => self
                .spell_pointee(pointee, *mutable, render)
                .map(|pointee| format!("{pointee}&&")),
        }
    }

    /// `ty` with a cv-qualifier on it. The qualifier goes after a pointer,
    /// because written before one it binds to what the pointer points at:
    /// `Foo* const` is a constant pointer and `const Foo*` is a pointer to a
    /// constant. Everything else takes the prefix.
    fn qualified(
        &self,
        qualifier: &str,
        ty: &Type,
        render: Render,
    ) -> Result<String, ConvertErrorFromCpp> {
        let cpp = self.spell_type(ty, render)?;
        // A completed argument is placed by its type, not its spelling.
        let placed = match ty {
            Type::Path(typ) => cpp_name_type(typ).unwrap_or(ty),
            _ => ty,
        };
        Ok(if is_pointer(placed) {
            format!("{cpp} {qualifier}")
        } else {
            format!("{qualifier} {cpp}")
        })
    }

    /// Check an individual item in the name map. Returns a thing if
    /// it's an inner type, otherwise returns none.
    pub(crate) fn get(&self, name: &QualifiedName) -> Option<&CppOriginalName> {
        self.original_names.get(name)
    }
}

/// Whether this struct is `bindgen`'s rendering of a C++ union.
///
/// `bindgen` gives every member of a union it can't express as a Rust `union`
/// the type `__BindgenUnionField<T>`, all at offset zero. That marker is the
/// only sign left that the type was a union rather than a struct, and it
/// matters here because an elaborated type specifier has to use the tag the
/// type was declared with: `struct` and `class` are interchangeable, `union` is
/// not, and getting it wrong is an error rather than a warning.
///
/// The same marker is what tells `byvalue_checker` a type can't be POD.
fn is_union(item: &syn::ItemStruct) -> bool {
    item.fields.iter().any(|field| match &field.ty {
        Type::Path(path) => path
            .path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == "__BindgenUnionField"),
        _ => false,
    })
}

/// The C++ name a type would have if we weren't renaming it to dodge a
/// variable of the same name. Free-standing so that it can be used while the
/// [`CppNameMap`] is still being assembled.
fn unaliased_cpp_name(
    original_names: &HashMap<QualifiedName, CppOriginalName>,
    namespace_spellings: &NamespaceSpellings,
    qual_name: &QualifiedName,
) -> CppName {
    original_names.get(qual_name).map_or_else(
        || respell_namespace(namespace_spellings, qual_name),
        |cpp_name| {
            namespace_spellings
                .cpp_name_with_final_item(qual_name, cpp_name.for_original_name_map())
        },
    )
}

fn respell_namespace(
    namespace_spellings: &NamespaceSpellings,
    qual_name: &QualifiedName,
) -> CppName {
    let key = qual_name.to_cpp_name();
    // A known type's own spelling, such as `std::string`, is no namespace
    // bindgen renamed.
    let unrenamed = CppName::in_scopes(
        ScopeKind::Namespace,
        qual_name.ns_segment_iter(),
        qual_name.get_final_item(),
    );
    if qual_name.get_namespace().is_empty() || key != unrenamed.written() {
        CppName::from_text(&key, ScopeKind::Namespace)
    } else {
        namespace_spellings.cpp_name_with_final_item(qual_name, qual_name.get_final_item())
    }
}

/// Whether `ty` names a specialization argument by the spelling clang gave
/// it.
pub fn holds_clang_spelling(ty: &Type) -> bool {
    match ty {
        Type::Path(typ) => {
            cpp_name_of(typ).is_some()
                || typ.path.segments.iter().any(|segment| {
                    matches!(&segment.arguments, syn::PathArguments::AngleBracketed(args)
                    if args.args.iter().any(|arg| {
                        matches!(arg, syn::GenericArgument::Type(arg) if holds_clang_spelling(arg))
                    }))
                })
        }
        Type::Reference(typr) => holds_clang_spelling(&typr.elem),
        Type::Ptr(typp) => holds_clang_spelling(&typp.elem),
        Type::Array(arr) => holds_clang_spelling(&arr.elem),
        _ => false,
    }
}

/// The type of a specialization's argument, if `typ` is its
/// `__bindgen_marker_CppName<T, "spelling">`.
fn cpp_name_type(typ: &syn::TypePath) -> Option<&Type> {
    let last = typ.path.segments.last()?;
    if last.ident != "__bindgen_marker_CppName" {
        return None;
    }
    let syn::PathArguments::AngleBracketed(args) = &last.arguments else {
        return None;
    };
    args.args.iter().find_map(|arg| match arg {
        syn::GenericArgument::Type(ty) => Some(ty),
        _ => None,
    })
}

/// The C++ spelling bindgen gave a specialization's argument, if `typ` is
/// its `__bindgen_marker_CppName<T, "spelling">`.
fn cpp_name_of(typ: &syn::TypePath) -> Option<ClangSpelling> {
    let last = typ.path.segments.last()?;
    if last.ident != "__bindgen_marker_CppName" {
        return None;
    }
    let syn::PathArguments::AngleBracketed(args) = &last.arguments else {
        return None;
    };
    args.args.iter().find_map(|arg| match arg {
        syn::GenericArgument::Const(syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(spelling),
            ..
        })) => Some(ClangSpelling::new(spelling.value())),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::{CppNameMap, UnshadowingAlias};
    use crate::conversion::cpp_name::{CppName, NamePosition, Render};
    use crate::parse_callbacks::CppOriginalName;
    use crate::types::{make_ident, Namespace, NamespaceSpellings, QualifiedName};
    use indexmap::map::IndexMap as HashMap;
    use syn::{parse_quote, Type};

    fn spell(ty: &Type) -> String {
        let map = CppNameMap {
            original_names: HashMap::new(),
            unshadowing_aliases: HashMap::new(),
            exposed: indexmap::IndexSet::new(),
            namespace_spellings: NamespaceSpellings::default(),
        };
        map.spell_type(ty, Render::Cpp(NamePosition::Type))
            .expect("a type C++ can spell")
    }

    /// A type inside one exposed through a using-declaration is spelled
    /// through the nearest alias enclosing it, whether or not it has one of
    /// its own, and each alias is emitted after the one it is spelled through.
    #[test]
    fn exposed_types_are_spelled_through_the_alias_enclosing_them() {
        let ns = Namespace::new().push("n".to_string());
        let name = |item: &str| QualifiedName::new(&ns, make_ident(item));
        let original_names: HashMap<QualifiedName, CppOriginalName> = [
            ("D_T", "D::T"),
            ("D_T_Deep", "D::T::Deep"),
            ("D_T_Deep_size", "D::T::Deep::size"),
            ("D_TT", "D::TT"),
        ]
        .into_iter()
        .map(|(item, cpp)| (name(item), CppOriginalName::from_reported(cpp)))
        .collect();
        let alias = |cpp: &str, alias: &str| UnshadowingAlias {
            tag: None,
            original: CppName::in_namespace("n", cpp),
            alias: alias.to_string(),
            anonymous_namespaces: Vec::new(),
        };
        let unshadowing_aliases: HashMap<QualifiedName, UnshadowingAlias> = [
            (
                name("D_T_Deep"),
                alias("D::T::Deep", "D_T_Deep_autocxx_exposed"),
            ),
            (name("D_T"), alias("D::T", "D_T_autocxx_exposed")),
        ]
        .into_iter()
        .collect();
        let map = CppNameMap {
            original_names,
            unshadowing_aliases,
            exposed: ["D_T", "D_T_Deep", "D_T_Deep_size"]
                .into_iter()
                .map(name)
                .collect(),
            namespace_spellings: NamespaceSpellings::default(),
        }
        .aim_aliases();
        let spelled = |item: &str| map.cpp_name(&name(item)).cpp();
        assert_eq!(spelled("D_T"), "::n::D_T_autocxx_exposed");
        assert_eq!(spelled("D_T_Deep"), "::n::D_T_Deep_autocxx_exposed");
        assert_eq!(
            spelled("D_T_Deep_size"),
            "::n::D_T_Deep_autocxx_exposed::size"
        );
        assert_eq!(spelled("D_TT"), "::n::D::TT");
        let emitted: Vec<(String, String)> = map
            .unshadowing_aliases()
            .map(|(_, alias)| (alias.alias.clone(), alias.original.cpp()))
            .collect();
        assert_eq!(
            emitted,
            vec![
                ("D_T_autocxx_exposed".to_string(), "::n::D::T".to_string()),
                (
                    "D_T_Deep_autocxx_exposed".to_string(),
                    "::n::D_T_autocxx_exposed::Deep".to_string()
                ),
            ]
        );
    }

    /// A class enclosing an exposed type which has no binding has no alias,
    /// so each scope inside the outermost class is named through
    /// `autocxx_scope`.
    #[test]
    fn exposed_types_no_alias_encloses_are_spelled_through_scopes() {
        let ns = Namespace::new().push("n".to_string());
        let name = |item: &str| QualifiedName::new(&ns, make_ident(item));
        let original_names: HashMap<QualifiedName, CppOriginalName> = [
            ("D_In_X", "D::In::X"),
            ("D_In_X_Y_v", "D::In::X::Y::v"),
            ("D_T", "D::T"),
        ]
        .into_iter()
        .map(|(item, cpp)| (name(item), CppOriginalName::from_reported(cpp)))
        .collect();
        let unshadowing_aliases: HashMap<QualifiedName, UnshadowingAlias> = [(
            name("D_In_X"),
            UnshadowingAlias {
                tag: None,
                original: CppName::in_namespace("n", "D::In::X"),
                alias: "D_In_X_autocxx_exposed".to_string(),
                anonymous_namespaces: Vec::new(),
            },
        )]
        .into_iter()
        .collect();
        let map = CppNameMap {
            original_names,
            unshadowing_aliases,
            exposed: ["D_In_X", "D_In_X_Y_v", "D_T"]
                .into_iter()
                .map(name)
                .collect(),
            namespace_spellings: NamespaceSpellings::default(),
        }
        .aim_aliases();
        let spelled = |item: &str| map.cpp_name(&name(item)).cpp();
        assert_eq!(spelled("D_T"), "::n::D::T");
        assert_eq!(
            spelled("D_In_X_Y_v"),
            "::autocxx_scope<::n::D_In_X_autocxx_exposed::Y>::type::v"
        );
        let emitted: Vec<String> = map
            .unshadowing_aliases()
            .map(|(_, alias)| alias.original.cpp())
            .collect();
        assert_eq!(emitted, vec!["::autocxx_scope<::n::D::In>::type::X"]);
        assert_eq!(
            map.exposed_name(&name("D_T")),
            Some(CppName::in_namespace("n", "D::T"))
        );
        assert_eq!(map.exposed_name(&name("E")), None);
    }

    #[test]
    fn const_goes_before_a_pointee_which_is_not_a_pointer() {
        assert_eq!(spell(&parse_quote! { *const Foo }), "const ::Foo*");
        assert_eq!(spell(&parse_quote! { *mut Foo }), "::Foo*");
        assert_eq!(spell(&parse_quote! { &Foo }), "const ::Foo&");
        assert_eq!(spell(&parse_quote! { &mut Foo }), "::Foo&");
        assert_eq!(spell(&parse_quote! { *mut *const Foo }), "const ::Foo**");
    }

    #[test]
    fn const_goes_after_a_pointee_which_is_a_pointer() {
        assert_eq!(spell(&parse_quote! { *const *mut Foo }), "::Foo* const*");
        assert_eq!(
            spell(&parse_quote! { *const *const Foo }),
            "const ::Foo* const*"
        );
        assert_eq!(
            spell(&parse_quote! { *const *const *mut Foo }),
            "::Foo* const* const*"
        );
        assert_eq!(
            spell(&parse_quote! { *mut *const *mut Foo }),
            "::Foo* const**"
        );
        assert_eq!(spell(&parse_quote! { &*mut Foo }), "::Foo* const&");
        assert_eq!(spell(&parse_quote! { &*const Foo }), "const ::Foo* const&");
        assert_eq!(spell(&parse_quote! { &mut *const Foo }), "const ::Foo*&");
    }

    #[test]
    fn const_marker_on_a_pointee_is_said_once() {
        assert_eq!(
            spell(&parse_quote! { *const __bindgen_marker_Const<Foo> }),
            "const ::Foo*"
        );
        assert_eq!(
            spell(&parse_quote! { *const __bindgen_marker_Const<*mut Foo> }),
            "::Foo* const*"
        );
        assert_eq!(
            spell(&parse_quote! { &__bindgen_marker_Const<*mut Foo> }),
            "::Foo* const&"
        );
        assert_eq!(
            spell(&parse_quote! {
                *const __bindgen_marker_Const<*const __bindgen_marker_Const<*mut Foo>>
            }),
            "::Foo* const* const*"
        );
    }

    #[test]
    fn qualifiers_on_a_volatile_pointer_stay_on_the_pointer() {
        assert_eq!(
            spell(&parse_quote! { *const __bindgen_marker_Volatile<*mut Foo> }),
            "::Foo* volatile const*"
        );
        assert_eq!(
            spell(&parse_quote! {
                __bindgen_marker_Const<__bindgen_marker_Volatile<*mut Foo>>
            }),
            "::Foo* volatile const"
        );
        assert_eq!(
            spell(&parse_quote! {
                __bindgen_marker_Const<__bindgen_marker_Volatile<Foo>>
            }),
            "const volatile ::Foo"
        );
    }
}

/// What [`CppNameMap`] establishes as the entity behind each name, where the
/// representations it is built from disagree, and that the name is rendered
/// as the text-built one is.
#[cfg(test)]
mod identity_tests {
    use super::{CppNameMap, UnshadowingAlias};
    use crate::conversion::cpp_name::{CppName, NamePosition, Render, ScopeKind};
    use crate::conversion::entity::{verdict, EntityKind};
    use crate::parse_callbacks::CppOriginalName;
    use crate::types::{make_ident, Namespace, NamespaceSpellings, QualifiedName};
    use indexmap::IndexSet as HashSet;
    use syn::{parse_quote, TypePath};

    fn map(
        original_names: &[(&QualifiedName, &str)],
        aliases: Vec<(QualifiedName, UnshadowingAlias)>,
        exposed: &[&QualifiedName],
        namespace_spellings: NamespaceSpellings,
    ) -> CppNameMap {
        CppNameMap {
            original_names: original_names
                .iter()
                .map(|(name, cpp)| ((*name).clone(), CppOriginalName::from_reported(cpp)))
                .collect(),
            unshadowing_aliases: aliases.into_iter().collect(),
            exposed: exposed
                .iter()
                .map(|name| (*name).clone())
                .collect::<HashSet<_>>(),
            namespace_spellings,
        }
        .aim_aliases()
    }

    fn in_ns(ns: &str, item: &str) -> QualifiedName {
        QualifiedName::new(&Namespace::new().push(ns.to_string()), make_ident(item))
    }

    /// The scopes of the entity, by kind and name.
    fn scopes(name: &CppName) -> Vec<(ScopeKind, String)> {
        name.id()
            .scopes()
            .iter()
            .map(|scope| (scope.kind, scope.name.clone()))
            .collect()
    }

    /// The name the map gives `qual_name`, which renders as the name derived
    /// from text does.
    fn derived(map: &CppNameMap, qual_name: &QualifiedName) -> CppName {
        let name = map.cpp_name(qual_name);
        assert_eq!(verdict(&name, &map.legacy_cpp_name(qual_name)), "same");
        name
    }

    /// bindgen's flattened `Outer_Inner` is the class `Inner` in the class
    /// `Outer`, where reading the C++ text as a path makes `Outer` a
    /// namespace.
    #[test]
    fn a_nested_class_is_a_member_of_its_class() {
        let flat = in_ns("a", "Outer_Inner");
        let map = map(
            &[(&flat, "Outer::Inner")],
            Vec::new(),
            &[],
            NamespaceSpellings::default(),
        );
        let name = derived(&map, &flat);
        assert_eq!(
            scopes(&name),
            [
                (ScopeKind::Namespace, "a".to_string()),
                (ScopeKind::Class, "Outer".to_string())
            ]
        );
        assert_eq!(name.id().name(), "Inner");
        assert_eq!(name.cpp(), "::a::Outer::Inner");
        let as_path = CppOriginalName::from_reported("Outer::Inner").to_qualified_name();
        assert_eq!(as_path.ns_segment_iter().collect::<Vec<_>>(), ["Outer"]);
    }

    /// A hidden class is itself, and cxx is told its typedef.
    #[test]
    fn a_hidden_class_is_itself_and_cxx_is_told_its_typedef() {
        let a = in_ns("ns", "A");
        let alias = UnshadowingAlias {
            tag: Some("struct"),
            original: CppName::in_namespace("ns", "A"),
            alias: "A_autocxx_unshadowed".to_string(),
            anonymous_namespaces: Vec::new(),
        };
        let map = map(
            &[(&a, "A")],
            vec![(a.clone(), alias)],
            &[],
            NamespaceSpellings::default(),
        );
        let name = derived(&map, &a);
        assert_eq!(name.id(), CppName::in_namespace("ns", "A").id());
        assert_eq!(name.type_id(), "ns::A_autocxx_unshadowed");
        assert_eq!(name.cpp(), "struct ::ns::A");
        assert_eq!(
            name.member("f")
                .render(Render::Cpp(NamePosition::ClassName)),
            "::ns::A_autocxx_unshadowed::f"
        );
    }

    /// A type inside one C++ names through a using-declaration is the entity
    /// its directive text names, whatever scope helper or typedef generated
    /// C++ names it through.
    #[test]
    fn an_exposed_type_is_the_entity_its_text_names() {
        let t = in_ns("n", "D_T");
        let size = in_ns("n", "D_T_Deep_size");
        let v = in_ns("n", "D_In_X_v");
        let alias = UnshadowingAlias {
            tag: None,
            original: CppName::in_namespace("n", "D::T"),
            alias: "D_T_autocxx_exposed".to_string(),
            anonymous_namespaces: Vec::new(),
        };
        let map = map(
            &[
                (&t, "D::T"),
                (&size, "D::T::Deep::size"),
                (&v, "D::In::X::v"),
            ],
            vec![(t.clone(), alias)],
            &[&t, &size, &v],
            NamespaceSpellings::default(),
        );
        let size = derived(&map, &size);
        assert_eq!(
            size.id(),
            CppName::in_namespace("n", "D::T::Deep::size").id()
        );
        assert_eq!(
            size.cpp(),
            "::autocxx_scope<::n::D_T_autocxx_exposed::Deep>::type::size"
        );
        assert_ne!(
            size.id(),
            map.legacy_cpp_name(&in_ns("n", "D_T_Deep_size")).id()
        );
        let v = derived(&map, &v);
        assert_eq!(v.id(), CppName::in_namespace("n", "D::In::X::v").id());
        assert_eq!(
            v.cpp(),
            "::autocxx_scope<::autocxx_scope<::n::D::In>::type::X>::type::v"
        );
    }

    /// A class in an anonymous namespace is declared there, which no name of
    /// it writes.
    #[test]
    fn an_anonymous_namespace_is_a_scope_no_name_writes() {
        let a = in_ns("n", "A");
        let alias = UnshadowingAlias {
            tag: Some("class"),
            original: CppName::in_namespace("n", "A"),
            alias: "A_autocxx_unshadowed".to_string(),
            anonymous_namespaces: Vec::new(),
        };
        let map = map(
            &[(&a, "A")],
            vec![(a.clone(), alias)],
            &[],
            NamespaceSpellings::default(),
        )
        .with_anonymous_namespaces(&[(a.clone(), vec![1])].into_iter().collect());
        let name = derived(&map, &a);
        assert_eq!(
            name.id().diagnostic(),
            "n::(anonymous namespace)::A [named]"
        );
        assert_eq!(name.cpp(), "::n::A_autocxx_unshadowed");
        assert_eq!(name.written(), "n::A");
        assert_ne!(name.id(), CppName::in_namespace("n", "A").id());
        let typedef_target = map
            .unshadowing_aliases()
            .map(|(_, alias)| alias.original.id().clone())
            .next();
        assert_eq!(typedef_target.as_ref(), Some(name.id()));
    }

    /// A namespace bindgen calls `loop_` is the one C++ spells `loop`, unless
    /// C++ declares both, which the identity cannot tell apart.
    #[test]
    fn a_keyword_namespace_is_spelled_as_cpp_declares_it() {
        let a = in_ns("loop_", "A");
        let mut spellings = NamespaceSpellings::default();
        spellings.insert(a.get_namespace().clone(), "loop".to_string());
        let map_of = |spellings| map(&[(&a, "A")], Vec::new(), &[], spellings);
        let name = derived(&map_of(spellings.clone()), &a);
        assert_eq!(scopes(&name), [(ScopeKind::Namespace, "loop".to_string())]);
        assert_eq!(name.cpp(), "::loop::A");
        spellings.insert(a.get_namespace().clone(), "loop_".to_string());
        let name = derived(&map_of(spellings), &a);
        assert_eq!(scopes(&name), [(ScopeKind::Namespace, "loop_".to_string())]);
    }

    /// A specialization's arguments kept as text in the name of the scope
    /// they follow make no identity: one instantiation is spelled in several
    /// ways, so the name is no key until the arguments are a structure.
    #[test]
    fn an_instantiation_named_by_its_text_is_no_identity() {
        let spaced = CppName::from_text("std::pair<a::B, c::D>::first", ScopeKind::Namespace);
        let tight = CppName::from_text("std::pair<a::B,c::D>::first", ScopeKind::Namespace);
        assert_eq!(
            scopes(&spaced),
            [
                (ScopeKind::Namespace, "std".to_string()),
                (ScopeKind::Namespace, "pair<a::B, c::D>".to_string())
            ]
        );
        assert!(!spaced.id().is_established());
        assert!(!tight.id().is_established());
        assert!(!CppName::global("vector<int>").id().is_established());
        assert!(CppName::in_namespace("n", "A")
            .member("operator<")
            .id()
            .is_established());
        assert_eq!(spaced.cpp(), "::std::pair<a::B, c::D>::first");
    }

    /// A Rust `u8` is an entity of its own kind. A C++ class named `u8`
    /// is still named as the known type `uint8_t` where no C++ name of it
    /// is held, the same entity as a C++ `uint8_t`, and where one is held a
    /// Rust `u8` is written by it: both as before.
    #[test]
    fn a_rust_primitive_is_its_own_kind_while_cpp_u8_still_takes_the_known_name() {
        let rust: TypePath = parse_quote! { u8 };
        let cpp: TypePath = parse_quote! { root::u8 };
        assert!(QualifiedName::is_rust_path(&rust));
        assert!(!QualifiedName::is_rust_path(&cpp));
        let empty = map(&[], Vec::new(), &[], NamespaceSpellings::default());
        let primitive = empty.path_name(&rust);
        let class = empty.path_name(&cpp);
        assert_eq!(primitive.id().diagnostic(), "uint8_t [rust builtin]");
        assert_eq!(class.id().diagnostic(), "uint8_t [named]");
        assert_eq!(class.id(), CppName::global("uint8_t").id());
        assert_ne!(class.id(), CppName::global("u8").id());
        assert_eq!(verdict(&primitive, &class), "same");
        assert_eq!(primitive.cpp(), "::uint8_t");
        let u8_class = QualifiedName::from_type_path(&cpp);
        let declared = map(
            &[(&u8_class, "u8")],
            Vec::new(),
            &[],
            NamespaceSpellings::default(),
        );
        assert_eq!(declared.path_name(&cpp).id().diagnostic(), "u8 [named]");
        assert_eq!(
            declared.path_name(&rust).id().diagnostic(),
            "u8 [rust builtin]"
        );
        assert_eq!(declared.path_name(&rust).cpp(), "::u8");
        let fundamental = CppName::from_text("unsigned long", ScopeKind::Namespace);
        assert_eq!(fundamental.id().kind(), EntityKind::Fundamental);
        assert_eq!(fundamental.of_rust_builtin().cpp(), "unsigned long");
    }
}

/// What [`CppNameMap::cxx_decl`] tells cxx of each kind of type, as the text
/// of the C++ names told it.
#[cfg(test)]
mod cxx_decl_tests {
    use super::{CppNameMap, CxxDecl, UnshadowingAlias};
    use crate::conversion::cpp_name::CppName;
    use crate::conversion::entity::Derived;
    use crate::parse_callbacks::CppOriginalName;
    use crate::types::{make_ident, Namespace, NamespaceSpellings, QualifiedName};
    use indexmap::IndexSet as HashSet;

    fn in_ns(ns: &str, item: &str) -> QualifiedName {
        QualifiedName::new(&Namespace::new().push(ns.to_string()), make_ident(item))
    }

    fn map(
        original_names: &[(&QualifiedName, &str)],
        aliases: Vec<(QualifiedName, UnshadowingAlias)>,
        exposed: &[&QualifiedName],
    ) -> CppNameMap {
        let mut spellings = NamespaceSpellings::default();
        spellings.insert(
            Namespace::new().push("loop_".to_string()),
            "loop".to_string(),
        );
        CppNameMap {
            original_names: original_names
                .iter()
                .map(|(name, cpp)| ((*name).clone(), CppOriginalName::from_reported(cpp)))
                .collect(),
            unshadowing_aliases: aliases.into_iter().collect(),
            exposed: exposed
                .iter()
                .map(|name| (*name).clone())
                .collect::<HashSet<_>>(),
            namespace_spellings: spellings,
        }
        .aim_aliases()
    }

    /// The declaration, which the text-built one agrees with.
    fn decl(map: &CppNameMap, name: &QualifiedName) -> (String, Option<String>, String) {
        let decl: CxxDecl = map.cxx_decl(name);
        assert_eq!(decl.verdict(&map.legacy_cxx_decl(name)), "same");
        (decl.namespace, decl.cxx_name, decl.type_id)
    }

    fn texts(
        namespace: &str,
        cxx_name: Option<&str>,
        type_id: &str,
    ) -> (String, Option<String>, String) {
        (
            namespace.to_string(),
            cxx_name.map(ToString::to_string),
            type_id.to_string(),
        )
    }

    #[test]
    fn a_type_of_a_namespace_is_its_own_name_there() {
        let a = in_ns("loop_", "A");
        let map = map(&[], Vec::new(), &[]);
        assert_eq!(decl(&map, &a), texts("loop", None, "loop::A"));
    }

    #[test]
    fn a_nested_class_is_declared_in_a_namespace_of_its_class() {
        let inner = in_ns("a", "Outer_Inner");
        let map = map(&[(&inner, "Outer::Inner")], Vec::new(), &[]);
        assert_eq!(
            decl(&map, &inner),
            texts("a::Outer", Some("Inner"), "a::Outer::Inner")
        );
    }

    #[test]
    fn a_hidden_class_is_declared_by_its_typedef() {
        let a = in_ns("ns", "A");
        let alias = UnshadowingAlias {
            tag: Some("struct"),
            original: CppName::in_namespace("ns", "A"),
            alias: "A_autocxx_unshadowed".to_string(),
            anonymous_namespaces: Vec::new(),
        };
        let map = map(&[(&a, "A")], vec![(a.clone(), alias)], &[]);
        assert_eq!(
            decl(&map, &a),
            texts(
                "ns",
                Some("A_autocxx_unshadowed"),
                "ns::A_autocxx_unshadowed"
            )
        );
    }

    /// A C++ name holding a specialization's arguments as text is split at
    /// the `::` outside them, where the text-built declaration split it at
    /// every `::`. No such name reaches a declaration from bindgen's report,
    /// which names each enclosing class without arguments, so the two are
    /// compared and the difference is reported, on an entity which is no
    /// identity.
    #[test]
    fn argument_text_in_a_cpp_name_is_compared_and_reported() {
        let v = in_ns("n", "V_a_B");
        let map = map(&[(&v, "V<a::B>")], Vec::new(), &[]);
        let decl = map.cxx_decl(&v);
        assert_eq!(
            (decl.namespace.as_str(), decl.cxx_name.as_deref()),
            ("n", Some("V<a::B>"))
        );
        let legacy = map.legacy_cxx_decl(&v);
        assert_eq!(
            (legacy.namespace.as_str(), legacy.cxx_name.as_deref()),
            ("n::V<a", Some("B>"))
        );
        assert_eq!(decl.verdict(&legacy), "differs namespace n::V<a | n");
        assert!(!decl.entity().is_established());
    }

    /// A type inside an exposed one is declared by its scopes, and its
    /// `type_id!` names it through the typedef of the type enclosing it.
    #[test]
    fn an_exposed_type_is_declared_by_its_scopes() {
        let t = in_ns("n", "D_T");
        let deep = in_ns("n", "D_T_Deep");
        let alias = UnshadowingAlias {
            tag: None,
            original: CppName::in_namespace("n", "D::T"),
            alias: "D_T_autocxx_exposed".to_string(),
            anonymous_namespaces: Vec::new(),
        };
        let map = map(
            &[(&t, "D::T"), (&deep, "D::T::Deep")],
            vec![(t.clone(), alias)],
            &[&t, &deep],
        );
        assert_eq!(
            decl(&map, &deep),
            texts("n::D::T", Some("Deep"), "n::D_T_autocxx_exposed::Deep")
        );
        assert_eq!(
            decl(&map, &t),
            texts("n", Some("D_T_autocxx_exposed"), "n::D_T_autocxx_exposed")
        );
    }
}
