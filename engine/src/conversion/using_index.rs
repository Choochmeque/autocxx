// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Every `using` the headers write which bindgen reports, built once after
//! parsing and asked by each pass which needs to know what one brings in.
//!
//! Class scope: `using Base::foo;` and `using Base::Base;`, by the class which
//! wrote them. Namespace scope: using-declarations, using-directives and
//! using-enum-declarations, by the namespace they are written in. Aliases are
//! not here: bindgen generates them as typedefs. And what qualified lookup of
//! each name a `generate!` directive gives finds through those.

use indexmap::map::IndexMap as HashMap;
use indexmap::set::IndexSet as HashSet;

use crate::parse_callbacks::SpecializationSpelling;
use crate::types::QualifiedName;
use crate::vendored_bindgen::callbacks::{NamespaceScopeUsingKind, Visibility};

/// A `using Base::foo;` written in a class, as bindgen reported it.
///
/// C++ requires the name to be a member of a base class, so the base is the
/// place to look the signature up - which is what has to happen, because
/// libclang reports a proper subset of the declarations such a using-
/// declaration introduces and bindgen therefore reports none of them.
#[derive(Debug, Clone)]
pub struct UsingDeclaration {
    /// The name the declaration introduces into the class. For an inherited
    /// constructor - `using Base::Base;` - clang names the declaration after
    /// the derived class, so this is the derived class's own name.
    pub name: String,
    /// The base class the name is taken from, where bindgen could say.
    /// `None` for a class template specialization.
    pub source_scope: Option<QualifiedName>,
    /// The nested-name-specifier as the header writes it, without its last
    /// `::`.
    pub written_scope: Option<String>,
    /// Where the nested-name-specifier names a class template
    /// specialization: as a base instantiation is spelled where that is known.
    pub specialization: Option<Option<SpecializationSpelling>>,
    /// The access the declaration gives the name in the class which wrote it.
    /// It is the declaration's own, not the member's: `using Base::foo;` in a
    /// `public:` section is how C++ widens a `protected` member.
    pub visibility: Visibility,
}

/// What a class-scope using-declaration brings into the class which wrote it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Introduces<'a> {
    /// `using Base::Base;`: the base's constructors.
    Constructors,
    /// The base's members of this name.
    Members(&'a str),
}

/// A `using` written at namespace scope, which brings names of another scope
/// into a namespace without declaring anything bindgen generates.
#[derive(Debug, Clone)]
pub struct NamespaceScopeUsing {
    /// The named namespaces it is written in, outermost first, inline ones
    /// left out as lookup leaves them.
    pub namespace: Vec<String>,
    pub kind: NamespaceScopeUsingKind,
    /// The names it brings in: its own for a using-declaration, and the
    /// enumerators for a using-enum-declaration.
    pub names: Vec<String>,
    /// The qualified C++ names of what it names.
    pub targets: Vec<String>,
}

/// What qualified lookup of a name finds through a namespace-scope `using`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FoundThroughUsing {
    /// The fully qualified C++ name of each declaration found other than an
    /// enumerator of a named enumeration.
    pub declarations: Vec<String>,
    /// Each enumerator of a named enumeration found: the enumeration's fully
    /// qualified C++ name and the enumerator's own name.
    pub enumerators: Vec<(String, String)>,
    /// Whether that is more than one entity, not all of them functions, which
    /// C++ does not let the name be used for.
    pub ambiguous: bool,
}

/// Why nothing was generated under a name a `generate!` directive gave: a
/// `using` brings the name into its namespace from elsewhere.
pub enum UsingBehindName {
    /// `using a::T;` brought in the name; the targets are what it names.
    Declaration(Vec<String>),
    /// `using enum a::E;` brought in the enumerator; the target is `a::E`.
    Enum(String),
    /// `using namespace a;` may have; each target is a nominated namespace.
    Directive(Vec<String>),
}

/// One `using Base::foo;` whose member can be imported: the class which wrote
/// it and the name it imported.
pub struct MemberImport {
    pub importer: QualifiedName,
    pub name: String,
    /// The access the using-declaration gives the name, which is the access
    /// the imported member has on the importer and need not be the access it
    /// has on the base: widening a `protected` member is one of the things a
    /// using-declaration is for.
    pub visibility: Visibility,
    /// The classes between, each taking the name by a using-declaration of
    /// its own, where the declaration names one of them rather than the base
    /// declaring the members.
    pub through: Vec<QualifiedName>,
}

/// Where a class-scope using-declaration leads: the class declaring the
/// members it brings in, and the classes passed through on the way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Followed {
    /// The class declaring the members.
    pub declaring: QualifiedName,
    /// The classes between, each taking the name by a using-declaration of
    /// its own, in the order the walk passed them.
    pub through: Vec<QualifiedName>,
}

/// What [`UsingIndex::follow`] asks of each class on its way, which each kind
/// of member answers in its own terms.
pub trait FollowSteps {
    /// Whether `class` declares the members named `name` itself, which ends
    /// the walk there.
    fn declares(&self, class: &QualifiedName, name: &str) -> bool;
    /// The class `using`, written in `class`, takes its name from, where the
    /// walk may go on to it.
    fn names(&self, class: &QualifiedName, using: &UsingDeclaration) -> Option<QualifiedName>;
}

/// [`FollowSteps`] for a member type or a data member: a class declares one
/// where `declared` holds it, and a using-declaration names the class bindgen
/// generated for the class C++ spells it with.
struct DeclaredSteps<'a, T> {
    classes: &'a ClassMembers,
    declared: &'a HashMap<(QualifiedName, String), T>,
}

impl<T> FollowSteps for DeclaredSteps<'_, T> {
    fn declares(&self, class: &QualifiedName, name: &str) -> bool {
        self.declared
            .contains_key(&(class.clone(), name.to_string()))
    }

    fn names(&self, _: &QualifiedName, using: &UsingDeclaration) -> Option<QualifiedName> {
        using
            .source_scope
            .as_ref()
            .and_then(|scope| self.classes.class(&scope.to_cpp_name()))
            .cloned()
    }
}

/// [`FollowSteps`] for a member function: a class declares one where it
/// writes no using-declaration of the name among `declarations`, and a
/// using-declaration names a base `reached_once` finds exactly once.
struct FunctionSteps<'a, F> {
    declarations: &'a HashMap<(&'a QualifiedName, &'a str), Vec<&'a UsingDeclaration>>,
    reached_once: F,
}

impl<F: Fn(&QualifiedName, &QualifiedName) -> bool> FollowSteps for FunctionSteps<'_, F> {
    fn declares(&self, class: &QualifiedName, name: &str) -> bool {
        !self.declarations.contains_key(&(class, name))
    }

    fn names(&self, class: &QualifiedName, using: &UsingDeclaration) -> Option<QualifiedName> {
        using
            .source_scope
            .clone()
            .filter(|base| (self.reached_once)(class, base))
    }
}

/// A member type a `using Base::T;` written in a class brings into it.
#[derive(Debug, Clone)]
pub struct MemberTypeImport {
    /// The name the declaration introduces.
    pub name: String,
    /// The type bindgen generated for the member type it names, found through
    /// the using-declarations of that name the bases write in turn.
    pub target: QualifiedName,
    /// The access the declaration gives the name in the class.
    pub visibility: Visibility,
    /// Whether the member type is public where it is declared.
    pub target_is_public: bool,
    /// Whether the member type is generated as the class's own, which bindgen
    /// does where the declaration makes one its own class keeps from outside
    /// code public.
    pub own: bool,
}

/// A data member a `using Base::m;` written in a class brings into it.
#[derive(Debug, Clone)]
pub struct DataMemberImport {
    /// The name the declaration introduces, the member's own.
    pub name: String,
    /// The class declaring the member, found through the using-declarations
    /// of that name the bases write in turn.
    pub declared_in: QualifiedName,
    /// What that class declares.
    pub member: DeclaredDataMember,
    /// The access the declaration gives the name in the class.
    pub visibility: Visibility,
}

/// What a class declares a data member as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeclaredDataMember {
    pub is_static: bool,
    /// Whether it is public in the class declaring it.
    pub is_public: bool,
}

/// What lookup of a class's members knows of the classes bindgen generated.
#[derive(Debug, Default)]
pub struct ClassMembers {
    /// Each class by the C++ names it answers to, as C++ spells them and as
    /// bindgen does.
    pub classes: HashMap<String, QualifiedName>,
    /// Each member type by its class and its own name, with whether code
    /// outside the class may name it: it and every class enclosing it are
    /// public.
    pub types: HashMap<(QualifiedName, String), (QualifiedName, bool)>,
    /// Each data member, static or not, by its class and its C++ name.
    pub data: HashMap<(QualifiedName, String), DeclaredDataMember>,
}

impl ClassMembers {
    /// The class C++ names `cpp_name`.
    fn class(&self, cpp_name: &str) -> Option<&QualifiedName> {
        self.classes.get(cpp_name).or_else(|| {
            super::parse::bindgen_spelling(cpp_name)
                .and_then(|spelling| self.classes.get(&spelling))
        })
    }
}

/// A using-declaration of an enumerator, `using B::E1;`, or a
/// using-enum-declaration, `using enum E;`, written in a class.
#[derive(Clone, Debug)]
pub struct EnumeratorImport {
    /// The enumeration, where bindgen generated it and, for a
    /// using-enum-declaration, lookup of the name written found it.
    pub enumeration: Option<QualifiedName>,
    /// The enumerator a using-declaration names. `None` for a
    /// using-enum-declaration, which brings in every enumerator.
    pub enumerator: Option<String>,
    /// Each enumerator the declaration brings in, as C++ names it.
    pub enumerators: Vec<String>,
    /// What a using-enum-declaration writes after `using enum`.
    pub written: Option<String>,
    /// The access the declaration gives the enumerators in the class.
    pub visibility: Visibility,
    /// Whether code outside every class may name the enumeration.
    pub enumeration_is_public: bool,
}

/// The `using` declarations and directives of one translation unit.
#[derive(Debug, Default)]
pub struct UsingIndex {
    /// By the class which wrote them, each in declaration order.
    in_classes: HashMap<QualifiedName, Vec<UsingDeclaration>>,
    /// The unqualified C++ name of each class which writes one, where it is
    /// not the Rust one, as for a nested class.
    class_names: HashMap<QualifiedName, String>,
    in_namespaces: Vec<NamespaceScopeUsing>,
    /// By the fully qualified name looked up.
    found: HashMap<String, FoundThroughUsing>,
    /// By the class which writes the using-declarations.
    member_types: HashMap<QualifiedName, Vec<MemberTypeImport>>,
    /// By the class which writes the using-declarations.
    data_members: HashMap<QualifiedName, Vec<DataMemberImport>>,
    /// By the class which writes the declarations.
    enumerators: HashMap<QualifiedName, Vec<EnumeratorImport>>,
}

impl UsingIndex {
    #[must_use]
    pub fn new(
        in_classes: HashMap<QualifiedName, Vec<UsingDeclaration>>,
        class_names: HashMap<QualifiedName, String>,
        in_namespaces: Vec<NamespaceScopeUsing>,
        found: HashMap<String, FoundThroughUsing>,
    ) -> Self {
        Self {
            in_classes,
            class_names,
            in_namespaces,
            found,
            member_types: HashMap::new(),
            data_members: HashMap::new(),
            enumerators: HashMap::new(),
        }
    }

    /// Add the enumerators the declarations written in each class bring in,
    /// telling which enumerations code outside every class may name.
    #[must_use]
    pub fn with_enumerators(
        mut self,
        mut enumerators: HashMap<QualifiedName, Vec<EnumeratorImport>>,
        classes: &ClassMembers,
    ) -> Self {
        let out_of_reach: HashSet<&QualifiedName> = classes
            .types
            .values()
            .filter(|(_, reachable)| !reachable)
            .map(|(name, _)| name)
            .collect();
        for import in enumerators.values_mut().flatten() {
            import.enumeration_is_public = import
                .enumeration
                .as_ref()
                .is_some_and(|enumeration| !out_of_reach.contains(enumeration));
        }
        self.enumerators = enumerators;
        self
    }

    /// The using-declarations of enumerators and the using-enum-declarations
    /// written in `class`, in declaration order.
    #[must_use]
    pub fn enumerators_of(&self, class: &QualifiedName) -> &[EnumeratorImport] {
        self.enumerators.get(class).map_or(&[], Vec::as_slice)
    }

    /// Resolve which class-scope using-declarations name a member type or a
    /// data member.
    #[must_use]
    pub fn with_class_members(mut self, classes: &ClassMembers) -> Self {
        let mut member_types: HashMap<QualifiedName, Vec<MemberTypeImport>> = HashMap::new();
        let mut data_members: HashMap<QualifiedName, Vec<DataMemberImport>> = HashMap::new();
        for (class, usings) in &self.in_classes {
            for using in usings {
                if self.introduces(class, using) == Introduces::Constructors {
                    continue;
                }
                if let Some((_, (target, target_is_public))) =
                    self.declared_member(classes, class, using, &classes.types)
                {
                    let own = classes
                        .types
                        .get(&(class.clone(), using.name.clone()))
                        .is_some_and(|(declared, _)| *declared == target);
                    member_types
                        .entry(class.clone())
                        .or_default()
                        .push(MemberTypeImport {
                            name: using.name.clone(),
                            target,
                            visibility: using.visibility,
                            target_is_public,
                            own,
                        });
                }
                if let Some((declared_in, member)) =
                    self.declared_member(classes, class, using, &classes.data)
                {
                    data_members
                        .entry(class.clone())
                        .or_default()
                        .push(DataMemberImport {
                            name: using.name.clone(),
                            declared_in,
                            member,
                            visibility: using.visibility,
                        });
                }
            }
        }
        self.member_types = member_types;
        self.data_members = data_members;
        self
    }

    /// The member `using`, written in `class`, names which `declared` holds,
    /// with the class declaring it, as [`Self::follow`] finds it. `None` where
    /// it finds none: a member a class on the way only inherits is left to
    /// C++, whose lookup through bases autocxx does not repeat.
    fn declared_member<T: Clone>(
        &self,
        classes: &ClassMembers,
        class: &QualifiedName,
        using: &UsingDeclaration,
        declared: &HashMap<(QualifiedName, String), T>,
    ) -> Option<(QualifiedName, T)> {
        let Followed { declaring, .. } =
            self.follow(class, using, &DeclaredSteps { classes, declared })?;
        let member = declared.get(&(declaring.clone(), using.name.clone()))?;
        Some((declaring, member.clone()))
    }

    /// Whether the members `using`, written in `importer`, names become
    /// members of `importer`, and which class declares them: the one rule each
    /// kind of member a using-declaration brings in is imported by.
    ///
    /// The walk starts at the class `using` names and ends at the first class
    /// which declares the members itself. Each class before that has to write
    /// exactly one using-declaration of the name, which the walk follows on.
    /// A class writing none or several, one `steps` does not let the walk go
    /// on to, and a walk longer than the classes writing using-declarations,
    /// which only a cycle makes, bring nothing in.
    #[must_use]
    pub fn follow(
        &self,
        importer: &QualifiedName,
        using: &UsingDeclaration,
        steps: &impl FollowSteps,
    ) -> Option<Followed> {
        let name = using.name.as_str();
        let mut here = steps.names(importer, using)?;
        let mut through = Vec::new();
        for _ in 0..=self.in_classes.len() {
            if steps.declares(&here, name) {
                return Some(Followed {
                    declaring: here,
                    through,
                });
            }
            let written: Vec<&UsingDeclaration> = self
                .in_class(&here)
                .iter()
                .filter(|written| self.introduces(&here, written) == Introduces::Members(name))
                .collect();
            let [next] = written.as_slice() else {
                return None;
            };
            let next = steps.names(&here, next)?;
            through.push(std::mem::replace(&mut here, next));
        }
        None
    }

    /// The member types the using-declarations written in `class` bring in.
    #[must_use]
    pub fn member_types_of(&self, class: &QualifiedName) -> &[MemberTypeImport] {
        self.member_types
            .get(class)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// The data members the using-declarations written in `class` bring in.
    #[must_use]
    pub fn data_members_of(&self, class: &QualifiedName) -> &[DataMemberImport] {
        self.data_members
            .get(class)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// Each class a using-declaration brings `class`'s data member `name` into,
    /// with the import.
    pub fn data_member_importers<'a>(
        &'a self,
        class: &'a QualifiedName,
        name: &'a str,
    ) -> impl Iterator<Item = (&'a QualifiedName, &'a DataMemberImport)> + 'a {
        self.data_members
            .iter()
            .flat_map(move |(importer, imports)| {
                imports
                    .iter()
                    .filter(move |import| import.declared_in == *class && import.name == name)
                    .map(move |import| (importer, import))
            })
    }

    /// The types to generate because a public declaration in a class
    /// `wanted` accepts brings them in as public member types, or brings in
    /// enumerators of them, by the name bindgen generated each under.
    pub fn member_types_reached(&self, wanted: impl Fn(&QualifiedName) -> bool) -> Vec<String> {
        let member_types = self
            .member_types
            .iter()
            .filter(|(class, _)| wanted(class))
            .flat_map(|(_, imports)| imports)
            .filter(|import| {
                import.target_is_public && matches!(import.visibility, Visibility::Public)
            })
            .map(|import| &import.target);
        let enumerations = self
            .enumerators
            .iter()
            .filter(|(class, _)| wanted(class))
            .flat_map(|(_, imports)| imports)
            .filter(|import| {
                import.enumeration_is_public && matches!(import.visibility, Visibility::Public)
            })
            .filter_map(|import| import.enumeration.as_ref());
        member_types
            .chain(enumerations)
            .map(QualifiedName::to_cpp_name)
            .collect()
    }

    /// The using-declarations written in `class`, in declaration order.
    /// Empty for a class with none, and for one bindgen wrote no members of.
    #[must_use]
    pub fn in_class(&self, class: &QualifiedName) -> &[UsingDeclaration] {
        self.in_classes
            .get(class)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// What `using`, written in `class`, brings into it.
    #[must_use]
    pub fn introduces<'u>(
        &self,
        class: &QualifiedName,
        using: &'u UsingDeclaration,
    ) -> Introduces<'u> {
        let class_name = self
            .class_names
            .get(class)
            .map_or_else(|| class.get_final_item(), String::as_str);
        if using.name == class_name {
            Introduces::Constructors
        } else {
            Introduces::Members(&using.name)
        }
    }

    /// Whether `class` writes a using-declaration of `name`.
    #[must_use]
    pub fn class_declares(&self, class: &QualifiedName, name: &str) -> bool {
        self.in_class(class).iter().any(|using| using.name == name)
    }

    /// The `using` at namespace scope which brings `cpp_name` into its
    /// namespace, where one does: the using-declarations naming it, which
    /// together name every target any of them does, a using-enum-declaration
    /// naming it, and otherwise the using-directives written in the namespace.
    #[must_use]
    pub fn behind_name(&self, cpp_name: &str) -> Option<UsingBehindName> {
        let mut segments: Vec<String> = cpp_name.split("::").map(str::to_string).collect();
        let name = segments.pop()?;
        let mut declared: Option<Vec<String>> = None;
        let mut enumeration = None;
        let mut directives = Vec::new();
        for using in self
            .in_namespaces
            .iter()
            .filter(|using| using.namespace == segments)
        {
            match using.kind {
                NamespaceScopeUsingKind::Declaration if using.names.contains(&name) => {
                    let targets = declared.get_or_insert_with(Vec::new);
                    for target in &using.targets {
                        if !targets.contains(target) {
                            targets.push(target.clone());
                        }
                    }
                }
                // The first of a using-enum-declaration and a using-declaration
                // of the name says why it is not generated.
                NamespaceScopeUsingKind::Enum
                    if using.names.contains(&name) && declared.is_none() =>
                {
                    enumeration = enumeration.or_else(|| using.targets.first().cloned());
                }
                NamespaceScopeUsingKind::Directive => {
                    directives.extend(using.targets.iter().cloned());
                }
                _ => {}
            }
        }
        enumeration
            .map(UsingBehindName::Enum)
            .or_else(|| declared.map(UsingBehindName::Declaration))
            .or_else(|| (!directives.is_empty()).then_some(UsingBehindName::Directive(directives)))
    }

    /// What qualified lookup of `cpp_name`, a name a `generate!` directive
    /// gives, finds through a namespace-scope `using`, where it finds
    /// anything.
    #[must_use]
    pub fn found_through_using(&self, cpp_name: &str) -> Option<&FoundThroughUsing> {
        self.found.get(cpp_name)
    }

    /// The items generating what [`Self::found_through_using`] finds for
    /// `cpp_name` are generated under, an enumerator's being its
    /// enumeration: each as C++ spells it and, where a namespace in it is a
    /// Rust keyword, as bindgen does.
    #[must_use]
    pub fn generated_through_using(&self, cpp_name: &str) -> Option<Vec<String>> {
        let found = self.found_through_using(cpp_name)?;
        Some(
            found
                .declarations
                .iter()
                .chain(found.enumerators.iter().map(|(enumeration, _)| enumeration))
                .flat_map(|target| {
                    std::iter::once(target.clone()).chain(super::parse::bindgen_spelling(target))
                })
                .collect(),
        )
    }

    /// Every member import written in `classes` whose effect is certain, by
    /// the base class declaring the members.
    ///
    /// Being sure of it means knowing which member `d.foo(args)` would call in
    /// the C++ shim, and that is only knowable when nothing else contributes a
    /// `foo` to the derived class's lookup. Every declaration which leaves
    /// that open is dropped:
    ///
    /// - A name the class writes more than one using-declaration for, which is
    ///   the C++ idiom for merging two bases' overloads into one set.
    /// - A name whose declaration names a base `reached_once` does not find
    ///   exactly once among the class's bases: one autocxx cannot identify,
    ///   bindgen spelling the base as C++ writes it and autocxx flattening a
    ///   nested class's name, or one reached twice, which C++ lets a
    ///   using-declaration name but rejects the conversion to at the call.
    /// - A name the base itself writes a using-declaration for is followed on
    ///   to the class that one names, on the same terms, and so on, by
    ///   [`Self::follow`]: `C` writing `using B::foo;` over `B` writing
    ///   `using A::foo;` imports `A::foo` into `C`. Whether `B` merges a `foo`
    ///   of its own into the set is left to the caller, see
    ///   [`MemberImport::through`], as is whether the importer declares a
    ///   `foo` of its own.
    ///
    /// Inherited constructors are not member imports and are left out.
    pub fn member_imports<'a>(
        &self,
        classes: impl IntoIterator<Item = &'a QualifiedName>,
        reached_once: impl Fn(&QualifiedName, &QualifiedName) -> bool,
    ) -> HashMap<QualifiedName, Vec<MemberImport>> {
        // Grouped by the name each introduces, and by the class which wrote
        // it, before any is judged: a declaration this cannot use still puts
        // its base's members in the derived class's lookup, so it has to be
        // able to veto the others.
        let mut declarations: HashMap<(&QualifiedName, &str), Vec<&UsingDeclaration>> =
            HashMap::new();
        for class in classes {
            for using in self.in_class(class) {
                if let Introduces::Members(name) = self.introduces(class, using) {
                    declarations.entry((class, name)).or_default().push(using);
                }
            }
        }
        let steps = FunctionSteps {
            declarations: &declarations,
            reached_once: &reached_once,
        };
        let mut by_base: HashMap<QualifiedName, Vec<MemberImport>> = HashMap::new();
        for ((importer, name), written) in &declarations {
            let [using] = written.as_slice() else {
                continue;
            };
            let Some(Followed {
                declaring: base,
                through,
            }) = self
                .follow(importer, using, &steps)
                .filter(|followed| reached_once(importer, &followed.declaring))
            else {
                continue;
            };
            by_base.entry(base).or_default().push(MemberImport {
                importer: (*importer).clone(),
                name: (*name).to_string(),
                visibility: using.visibility,
                through,
            });
        }
        by_base
    }
}

#[cfg(test)]
mod tests {
    use indexmap::map::IndexMap as HashMap;

    use super::{
        ClassMembers, DeclaredDataMember, DeclaredSteps, Followed, FoundThroughUsing,
        FunctionSteps, Introduces, NamespaceScopeUsing, UsingBehindName, UsingDeclaration,
        UsingIndex,
    };
    use crate::types::QualifiedName;
    use crate::vendored_bindgen::callbacks::{NamespaceScopeUsingKind, Visibility};

    fn class(name: &str) -> QualifiedName {
        QualifiedName::new_from_cpp_name(name)
    }

    fn using(name: &str, base: &str) -> UsingDeclaration {
        UsingDeclaration {
            name: name.to_string(),
            source_scope: Some(class(base)),
            written_scope: Some(base.to_string()),
            specialization: None,
            visibility: Visibility::Public,
        }
    }

    fn index(in_classes: &[(&str, Vec<UsingDeclaration>)]) -> UsingIndex {
        UsingIndex::new(
            in_classes
                .iter()
                .map(|(name, usings)| (class(name), usings.clone()))
                .collect(),
            HashMap::new(),
            Vec::new(),
            HashMap::new(),
        )
    }

    #[test]
    fn test_a_using_declaration_named_after_its_class_introduces_constructors() {
        let derived = class("ns::Derived");
        let nested = class("ns::Outer_In");
        let usings = UsingIndex::new(
            HashMap::new(),
            [(nested.clone(), "In".to_string())].into_iter().collect(),
            Vec::new(),
            HashMap::new(),
        );
        let constructors = using("Derived", "ns::Base");
        let get = using("get", "ns::Base");
        let nested_constructors = using("In", "ns::Base");
        let rust_named = using("Outer_In", "ns::Base");
        assert_eq!(
            usings.introduces(&derived, &constructors),
            Introduces::Constructors
        );
        assert_eq!(
            usings.introduces(&derived, &get),
            Introduces::Members("get")
        );
        assert_eq!(
            usings.introduces(&nested, &nested_constructors),
            Introduces::Constructors
        );
        assert_eq!(
            usings.introduces(&nested, &rust_named),
            Introduces::Members("Outer_In")
        );
    }

    #[test]
    fn test_class_declares_only_what_the_class_writes() {
        let usings = index(&[("D", vec![using("get", "B")])]);
        assert!(usings.class_declares(&class("D"), "get"));
        assert!(!usings.class_declares(&class("D"), "set"));
        assert!(!usings.class_declares(&class("B"), "get"));
        assert!(usings.in_class(&class("B")).is_empty());
    }

    #[test]
    fn test_member_imports_follow_a_chain_to_the_declaring_base() {
        let usings = index(&[
            ("C", vec![using("get", "B")]),
            ("B", vec![using("get", "A")]),
            ("A", Vec::new()),
        ]);
        let classes = [class("C"), class("B"), class("A")];
        let imports = usings.member_imports(&classes, |_, _| true);
        let from_a = imports
            .get(&class("A"))
            .map(Vec::as_slice)
            .unwrap_or_default();
        assert_eq!(from_a.len(), 2);
        let into_c = from_a.iter().find(|import| import.importer == class("C"));
        assert_eq!(
            into_c.map(|import| import.through.clone()),
            Some(vec![class("B")])
        );
    }

    #[test]
    fn test_member_imports_drop_merged_unreached_and_constructor_declarations() {
        let usings = index(&[
            ("M", vec![using("get", "A"), using("get", "B")]),
            ("U", vec![using("get", "A")]),
            ("K", vec![using("K", "A")]),
        ]);
        let classes = [class("M"), class("U"), class("K")];
        let imports = usings.member_imports(&classes, |derived, _| *derived != class("U"));
        assert!(imports.is_empty());
    }

    /// The one rule reads each step in the terms of the kind of member: a
    /// member function's base is the class C++ spells, which for a nested
    /// class is not the one bindgen generated, so a member function of a
    /// nested base is not followed where a data member or a member type is.
    #[test]
    fn test_follow_reads_a_nested_base_as_each_kind_of_member_does() {
        let written = using("get", "ns::Outer::In");
        let usings = index(&[("ns::D", vec![written.clone()])]);
        let importer = class("ns::D");
        let generated = class("ns::Outer_In");
        let members = ClassMembers {
            classes: [
                ("ns::Outer::In", "ns::Outer_In"),
                ("ns::Outer_In", "ns::Outer_In"),
            ]
            .iter()
            .map(|(spelling, name)| ((*spelling).to_string(), class(name)))
            .collect(),
            types: HashMap::new(),
            data: [(
                (generated.clone(), "get".to_string()),
                DeclaredDataMember {
                    is_static: false,
                    is_public: true,
                },
            )]
            .into_iter()
            .collect(),
        };
        let data = DeclaredSteps {
            classes: &members,
            declared: &members.data,
        };
        assert_eq!(
            usings.follow(&importer, &written, &data),
            Some(Followed {
                declaring: generated.clone(),
                through: Vec::new(),
            })
        );
        let declarations: HashMap<(&QualifiedName, &str), Vec<&UsingDeclaration>> =
            [((&importer, "get"), vec![&written])].into_iter().collect();
        let functions = FunctionSteps {
            declarations: &declarations,
            reached_once: |_: &QualifiedName, base: &QualifiedName| *base == generated,
        };
        assert_eq!(usings.follow(&importer, &written, &functions), None);
    }

    #[test]
    fn test_follow_brings_nothing_in_round_a_cycle() {
        let usings = index(&[("X", vec![using("m", "Y")]), ("Y", vec![using("m", "X")])]);
        let members = ClassMembers {
            classes: ["X", "Y"]
                .iter()
                .map(|name| ((*name).to_string(), class(name)))
                .collect(),
            types: HashMap::new(),
            data: HashMap::new(),
        };
        let steps = DeclaredSteps {
            classes: &members,
            declared: &members.data,
        };
        let written = using("m", "Y");
        assert_eq!(usings.follow(&class("X"), &written, &steps), None);
    }

    #[test]
    fn test_member_imports_stop_at_a_cycle() {
        let usings = index(&[("X", vec![using("f", "Y")]), ("Y", vec![using("f", "X")])]);
        let classes = [class("X"), class("Y")];
        assert!(usings.member_imports(&classes, |_, _| true).is_empty());
    }

    #[test]
    fn test_member_types_follow_chains_and_leave_out_merges_and_inherited_ones() {
        let usings = index(&[
            (
                "C",
                vec![
                    using("T", "B"),
                    using("C", "B"),
                    using("U", "B"),
                    using("V", "B"),
                    using("W", "B"),
                ],
            ),
            ("B", vec![using("T", "A"), using("U", "A"), using("U", "X")]),
        ]);
        let members = ClassMembers {
            classes: ["A", "B", "X"]
                .iter()
                .map(|name| ((*name).to_string(), class(name)))
                .collect(),
            types: [
                (("A", "T"), "A_T", true),
                (("A", "U"), "A_U", true),
                (("B", "C"), "B_C", true),
                (("B", "V"), "B_V", false),
                (("A", "W"), "A_W", true),
            ]
            .iter()
            .map(|((owner, member), target, public)| {
                (
                    (class(owner), (*member).to_string()),
                    (class(target), *public),
                )
            })
            .collect(),
            data: HashMap::new(),
        };
        let usings = usings.with_class_members(&members);
        let imports: Vec<(&str, &QualifiedName, bool)> = usings
            .member_types_of(&class("C"))
            .iter()
            .map(|import| {
                (
                    import.name.as_str(),
                    &import.target,
                    import.target_is_public,
                )
            })
            .collect();
        assert_eq!(
            imports,
            vec![("T", &class("A_T"), true), ("V", &class("B_V"), false)]
        );
        assert_eq!(
            usings.member_types_reached(|importer| *importer == class("C")),
            vec!["A_T".to_string()]
        );
        assert!(usings
            .member_types_reached(|importer| *importer == class("D"))
            .is_empty());
    }

    #[test]
    fn test_member_types_moved_into_the_importer_are_its_own() {
        let usings = index(&[("D", vec![using("T", "B")]), ("E", vec![using("T", "B")])]);
        // bindgen generated `B::T` as `D::T`, `D_T`, which `B` still declares.
        let members = ClassMembers {
            classes: ["B", "D", "E"]
                .iter()
                .map(|name| ((*name).to_string(), class(name)))
                .collect(),
            types: [(("B", "T"), "D_T"), (("D", "T"), "D_T")]
                .iter()
                .map(|((owner, member), target)| {
                    ((class(owner), (*member).to_string()), (class(target), true))
                })
                .collect(),
            data: HashMap::new(),
        };
        let usings = usings.with_class_members(&members);
        let imports = |importer: &str| -> Vec<(QualifiedName, bool)> {
            usings
                .member_types_of(&class(importer))
                .iter()
                .map(|import| (import.target.clone(), import.own))
                .collect()
        };
        assert_eq!(imports("D"), vec![(class("D_T"), true)]);
        assert_eq!(imports("E"), vec![(class("D_T"), false)]);
    }

    #[test]
    fn test_data_members_follow_chains_to_the_declaring_class() {
        let usings = index(&[
            ("C", vec![using("s", "B"), using("m", "B"), using("t", "B")]),
            ("B", vec![using("s", "A"), using("m", "A")]),
        ]);
        let declared = |is_static, is_public| DeclaredDataMember {
            is_static,
            is_public,
        };
        let members = ClassMembers {
            classes: ["A", "B"]
                .iter()
                .map(|name| ((*name).to_string(), class(name)))
                .collect(),
            types: HashMap::new(),
            data: [
                (("A", "s"), declared(true, false)),
                (("A", "m"), declared(false, false)),
                (("A", "t"), declared(false, true)),
            ]
            .iter()
            .map(|((owner, member), facts)| ((class(owner), (*member).to_string()), *facts))
            .collect(),
        };
        let usings = usings.with_class_members(&members);
        let imports: Vec<(&str, &QualifiedName, DeclaredDataMember)> = usings
            .data_members_of(&class("C"))
            .iter()
            .map(|import| (import.name.as_str(), &import.declared_in, import.member))
            .collect();
        assert_eq!(
            imports,
            vec![
                ("s", &class("A"), declared(true, false)),
                ("m", &class("A"), declared(false, false)),
            ]
        );
        let declaring = class("A");
        let into: Vec<&QualifiedName> = usings
            .data_member_importers(&declaring, "s")
            .map(|(importer, _)| importer)
            .collect();
        assert_eq!(into, vec![&class("C"), &class("B")]);
    }

    #[test]
    fn test_behind_name_prefers_a_declaration_to_a_directive() {
        let usings = UsingIndex::new(
            HashMap::new(),
            HashMap::new(),
            vec![
                NamespaceScopeUsing {
                    namespace: vec!["b".to_string()],
                    kind: NamespaceScopeUsingKind::Directive,
                    names: Vec::new(),
                    targets: vec!["c".to_string()],
                },
                NamespaceScopeUsing {
                    namespace: vec!["b".to_string()],
                    kind: NamespaceScopeUsingKind::Declaration,
                    names: vec!["T".to_string()],
                    targets: vec!["a::T".to_string()],
                },
            ],
            HashMap::new(),
        );
        assert!(matches!(
            usings.behind_name("b::T"),
            Some(UsingBehindName::Declaration(targets)) if targets == ["a::T"]
        ));
        assert!(matches!(
            usings.behind_name("b::U"),
            Some(UsingBehindName::Directive(targets)) if targets == ["c"]
        ));
        assert!(usings.behind_name("a::T").is_none());
    }

    #[test]
    fn test_generated_through_using_names_enumerations_and_bindgen_spellings() {
        let found = FoundThroughUsing {
            declarations: vec!["type::T".to_string()],
            enumerators: vec![("a::E".to_string(), "One".to_string())],
            ambiguous: false,
        };
        let usings = UsingIndex::new(
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            [("d::T".to_string(), found)].into_iter().collect(),
        );
        assert_eq!(
            usings.generated_through_using("d::T"),
            Some(vec![
                "type::T".to_string(),
                "type_::T".to_string(),
                "a::E".to_string()
            ])
        );
        assert_eq!(usings.generated_through_using("d::U"), None);
    }
}
