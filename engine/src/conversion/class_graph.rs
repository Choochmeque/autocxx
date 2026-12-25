// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Which classes derive from which: the bases the POD analysis found for each
//! class, read once and asked through one set of queries.

use indexmap::{map::IndexMap as HashMap, set::IndexSet};
use std::{collections::HashSet, convert::Infallible, ops::ControlFlow};

use crate::{
    parse_callbacks::{BaseClasses, InstantiationBase, ParseCallbackResults},
    types::QualifiedName,
    vendored_bindgen::callbacks::InstantiationKind,
};

use super::{
    analysis::{
        fun::{PodAndConstructorAnalysis, PodAndDepAnalysis},
        pod::PodAnalysis,
        tdef::{resolve_typedefs, typedef_targets, TypedefAnalysis},
    },
    api::{AnalysisPhase, Api, TypeKind},
    apivec::ApiVec,
};

/// A phase's analysis of a class, which carries what the POD analysis found.
pub trait HasPodAnalysis {
    fn pod(&self) -> &PodAnalysis;
}

impl HasPodAnalysis for PodAnalysis {
    fn pod(&self) -> &PodAnalysis {
        self
    }
}

impl HasPodAnalysis for PodAndConstructorAnalysis {
    fn pod(&self) -> &PodAnalysis {
        &self.pod
    }
}

impl HasPodAnalysis for PodAndDepAnalysis {
    fn pod(&self) -> &PodAnalysis {
        &self.pod
    }
}

/// A class whose bases the graph does not all see, which a question about an
/// ancestry passing through it cannot be answered past.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unseen {
    class: QualifiedName,
    why: UnseenWhy,
}

/// Why the graph does not see all the bases of a class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UnseenWhy {
    /// bindgen reported a base it could not name.
    UnnamedBase,
    /// autocxx has no class of that name.
    NoClass,
    /// autocxx does not bind the class, so it knows its bases from bindgen's
    /// report but not what it declares.
    Unbound,
    /// The bases bindgen reported lead back to the class, which C++ rules
    /// out, so they are not what the compiler sees.
    Cycle,
}

impl Unseen {
    /// The class and why its bases are not seen, as a note says it.
    #[must_use]
    pub fn describe(&self) -> String {
        let class = self.class.to_cpp_name();
        match self.why {
            UnseenWhy::UnnamedBase => format!(
                "`{class}`, which has a base bindgen does not name, such as a class template \
                 instantiation"
            ),
            UnseenWhy::NoClass => format!("`{class}`, which autocxx has no class for"),
            UnseenWhy::Unbound => format!(
                "`{class}`, which autocxx does not bind, as for a class a `block!` directive \
                 names, so that it does not know what the class declares"
            ),
            UnseenWhy::Cycle => {
                format!("`{class}`, whose bases bindgen reported as leading back to it")
            }
        }
    }

    /// The clause of a note on `class` saying how it meets this one: a base
    /// of its own is the one not seen, or its bases lead to it.
    #[must_use]
    pub fn describe_from(&self, class: &QualifiedName) -> String {
        if self.class == *class && matches!(self.why, UnseenWhy::UnnamedBase) {
            "this class has a base bindgen does not name, such as a class template \
             instantiation"
                .to_string()
        } else {
            format!("the bases of this class reach {}", self.describe())
        }
    }

    const fn new(class: QualifiedName, why: UnseenWhy) -> Self {
        Self { class, why }
    }
}

/// What the graph answers to a yes-or-no question about an ancestry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Yes,
    /// No, and every class on the way is seen with all its bases.
    No,
    /// Not known: the known paths do not say yes, and the first class met
    /// whose bases are not all seen may lead to a yes.
    Unknown(Unseen),
}

impl Answer {
    #[must_use]
    pub const fn is_yes(&self) -> bool {
        matches!(self, Self::Yes)
    }
}

/// Which bases a walk up an ancestry may pass through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Inheritance {
    /// Any base. A `using Base::foo;` may name a private one - re-exporting a
    /// private base's member is what the declaration is for.
    Any,
    /// Only bases C++ inherits publicly, which is what an outside caller can
    /// reach a member through without the class saying so.
    Public,
}

impl Inheritance {
    const fn admits(self, edge: &BaseEdge) -> bool {
        match self {
            Self::Any => true,
            Self::Public => edge.is_public,
        }
    }
}

/// How many base subobjects of one class another holds: see
/// [`ClassGraph::subobjects`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Subobjects {
    /// Those reached through bases bindgen named, counting no further than
    /// two.
    known: usize,
    /// The first class met whose bases are not all seen, where there is one:
    /// then `known` may not be all there are.
    unseen: Option<Unseen>,
}

impl Subobjects {
    /// The subobjects reached through bases bindgen named, which is a lower
    /// bound where the count is not complete.
    #[cfg(test)]
    #[must_use]
    pub const fn known(&self) -> usize {
        self.known
    }

    /// How many there are, where every class on the way is seen with all
    /// its bases.
    #[cfg(test)]
    #[must_use]
    pub const fn count(&self) -> Option<usize> {
        if self.unseen.is_none() {
            Some(self.known)
        } else {
            None
        }
    }

    /// Whether there is exactly one.
    #[must_use]
    pub fn exactly_one(&self) -> Answer {
        match &self.unseen {
            _ if self.known > 1 => Answer::No,
            None if self.known == 1 => Answer::Yes,
            None => Answer::No,
            Some(unseen) => Answer::Unknown(unseen.clone()),
        }
    }

    /// Whether there is more than one.
    #[must_use]
    pub fn several(&self) -> Answer {
        match &self.unseen {
            _ if self.known > 1 => Answer::Yes,
            None => Answer::No,
            Some(unseen) => Answer::Unknown(unseen.clone()),
        }
    }
}

/// What C++ member name lookup finds for one name in one class.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemberLookup {
    /// Neither the class nor any base declares the name.
    Nothing,
    /// Exactly one base subobject's class does, however many paths reach it.
    Found(QualifiedName),
    /// More than one base subobject's class does, none hiding the others.
    Ambiguous(Ambiguity),
    /// Lookup reaches a class whose bases are not all seen, which may
    /// declare the name, and finds no ambiguity before it.
    Unknown(Unseen),
}

impl MemberLookup {
    /// The one class whose declaration lookup finds, in one base subobject or
    /// in several.
    #[must_use]
    pub const fn one_class(&self) -> Option<&QualifiedName> {
        match self {
            Self::Found(class) | Self::Ambiguous(Ambiguity::Subobjects(class)) => Some(class),
            Self::Nothing | Self::Ambiguous(Ambiguity::Classes) | Self::Unknown(_) => None,
        }
    }
}

/// What a name is ambiguous between.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ambiguity {
    /// The declarations of different classes: C++ rejects any use.
    Classes,
    /// Several base subobjects of this class. C++ rejects a use which needs
    /// an object, and takes one of a static member, a type or an enumerator.
    Subobjects(QualifiedName),
}

/// A base a class may hold twice: see
/// [`ClassGraph::virtual_bases_held_twice`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldTwice {
    pub base: QualifiedName,
    /// Where the class is not known to hold it twice, the first class met
    /// whose bases are not all seen, behind which a second subobject may be.
    pub unseen: Option<Unseen>,
}

/// `class` and every class it derives from: see
/// [`ClassGraph::self_and_ancestors`].
#[derive(Clone, Debug)]
pub struct Ancestors<'a> {
    pub classes: Vec<&'a QualifiedName>,
    /// The first class met whose bases are not all seen, where there is one:
    /// then `classes` may not be all there are.
    pub unseen: Option<Unseen>,
}

/// One base subobject [`ClassGraph::base_subobjects`] finds.
#[derive(Clone, Copy, Debug)]
pub enum Held<'a> {
    /// Of a class whose bases are known.
    Class(&'a QualifiedName),
    /// Of a class template instantiation.
    Instantiation(&'a InstantiationEdge),
    /// Of a base whose own bases are not known: a name outside the graph,
    /// which a typedef naming an instantiation is, a class bindgen generated
    /// opaque, one autocxx does not bind, which may declare anything, or a
    /// base bindgen could not name which is no instantiation.
    Unseen,
}

/// A base subobject: the base inherited virtually which it is or sits in, or
/// else the most derived class, then the bases inherited non-virtually down
/// to it.
type Subobject = Vec<QualifiedName>;

/// Where a walk of [`ClassGraph::walk_paths`] is on a class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathStep {
    /// Reached it, before any of its bases.
    Enter,
    /// Done with it, after all of its bases.
    Leave,
}

/// One direct base of a class.
#[derive(Clone, Debug)]
pub struct BaseEdge {
    reported: QualifiedName,
    resolved: QualifiedName,
    is_virtual: bool,
    is_public: bool,
    /// Inherited publicly and on the allowlist. Only for such a base is it
    /// known whether it is abstract, which an upcast to it depends on.
    castable: bool,
}

impl BaseEdge {
    /// The class this base is, a typedef naming it resolved: the name every
    /// question about the ancestry asks by.
    #[must_use]
    pub const fn class(&self) -> &QualifiedName {
        &self.resolved
    }

    /// The base as bindgen reported it, which may be a typedef: the spelling
    /// to show where a note echoes what the header wrote.
    #[must_use]
    pub const fn reported(&self) -> &QualifiedName {
        &self.reported
    }

    /// Whether the class inherits this base virtually: one subobject shared
    /// with every other class doing so.
    #[must_use]
    pub const fn is_virtual(&self) -> bool {
        self.is_virtual
    }
}

/// A direct base which is a class template instantiation, as bindgen reported
/// it.
#[derive(Clone, Debug)]
pub struct InstantiationEdge {
    base: InstantiationBase,
    /// Whether bindgen reported bases for the template.
    template_has_bases: bool,
}

impl InstantiationEdge {
    #[must_use]
    pub const fn base(&self) -> &InstantiationBase {
        &self.base
    }

    /// Whether the instantiation is known to have no bases of its own: one
    /// instantiated from a class template bindgen reported none for.
    #[must_use]
    pub const fn holds_no_bases(&self) -> bool {
        matches!(self.base.kind, InstantiationKind::Implicit)
            && self.base.template.is_some()
            && !self.template_has_bases
    }
}

/// The bases of a class bindgen reported without a name autocxx knows.
#[derive(Clone, Debug, Default)]
pub struct UnnamedBases {
    /// Those bindgen said are class template instantiations, in its order.
    instantiations: Vec<InstantiationEdge>,
    /// Whether any other is among them.
    any_other: bool,
    /// How many there are, instantiations included.
    count: usize,
    /// Whether C++ inherits any of them virtually.
    any_virtual: bool,
}

impl UnnamedBases {
    /// What bindgen reported of the unnamed bases of `class`.
    #[must_use]
    pub fn reported(class: &QualifiedName, reports: &ParseCallbackResults) -> Self {
        Self::from_report(reports.get_bases(class), |template| {
            reports.get_bases(template)
        })
    }

    /// From `reported`, the bases of the class, `bases_of` giving those of
    /// each template.
    fn from_report<'r>(
        reported: Option<&BaseClasses>,
        bases_of: impl Fn(&QualifiedName) -> Option<&'r BaseClasses>,
    ) -> Self {
        let Some(reported) = reported else {
            return Self::default();
        };
        let instantiations = reported
            .instantiations
            .iter()
            .map(|base| InstantiationEdge {
                base: base.clone(),
                template_has_bases: base.template.as_ref().is_some_and(|template| {
                    bases_of(template)
                        .is_some_and(|bases| !bases.named.is_empty() || bases.any_unnamed)
                }),
            })
            .collect();
        Self {
            instantiations,
            any_other: reported.any_unnamed_other,
            count: reported.count.saturating_sub(reported.named.len()),
            any_virtual: reported.any_unnamed_virtual,
        }
    }

    /// Whether some class may lie behind these bases or be inherited
    /// virtually among them.
    fn may_hide_a_base(&self) -> bool {
        self.any_virtual
            || self.instantiations.is_empty()
            || self.count != self.instantiations.len()
            || !self
                .instantiations
                .iter()
                .all(InstantiationEdge::holds_no_bases)
    }
}

#[derive(Clone, Debug, Default)]
struct ClassNode {
    /// In the order the POD analysis lists them.
    bases: Vec<BaseEdge>,
    /// Indices into `bases` in bindgen's order, which the subobject walk
    /// follows as the reports it replaced did; every other query keeps the
    /// POD analysis' order its code always had.
    reported_order: Vec<usize>,
    /// A base bindgen reported but could not name, missing from `bases`.
    has_unnamed_base: bool,
    /// What bindgen reported of those.
    unnamed: UnnamedBases,
    /// Whether bindgen generated the class opaque, which hides its bases.
    opaque: bool,
    /// Whether autocxx does not bind the class, such as one a `block!`
    /// directive names: its bases are known from bindgen's report, what it
    /// declares is not.
    unbound: bool,
}

/// The classes above one class which autocxx does not bind, each as bindgen
/// reported it, for [`ClassGraph::of`] to keep that class's ancestry whole.
#[derive(Clone, Debug, Default)]
pub struct UnboundAncestry {
    classes: Vec<(QualifiedName, ClassNode)>,
    /// The class each typedef on the way names. A typedef of a class autocxx
    /// does not bind is dropped with it, so it is gone from later APIs.
    typedefs: Vec<(QualifiedName, QualifiedName)>,
}

/// The direct bases of every class in the APIs.
#[derive(Clone, Debug)]
pub struct ClassGraph {
    classes: HashMap<QualifiedName, ClassNode>,
}

impl ClassGraph {
    /// The graph of the classes in `apis`, each base also named as the class
    /// it resolves to through the typedefs in `apis`.
    #[must_use]
    pub fn of<P>(apis: &ApiVec<P>) -> Self
    where
        P: AnalysisPhase<TypedefAnalysis = TypedefAnalysis>,
        P::StructAnalysis: HasPodAnalysis,
    {
        let unbound_ancestries = || {
            apis.iter().filter_map(|api| match api {
                Api::Struct { analysis, .. } => Some(&analysis.pod().unbound_ancestry),
                _ => None,
            })
        };
        let mut typedef_targets = typedef_targets(apis);
        for (typedef, class) in unbound_ancestries().flat_map(|above| &above.typedefs) {
            typedef_targets
                .entry(typedef.clone())
                .or_insert_with(|| class.clone());
        }
        let mut classes: HashMap<QualifiedName, ClassNode> = apis
            .iter()
            .filter_map(|api| match api {
                Api::Struct { name, analysis, .. } => Some((
                    name.name.clone(),
                    ClassNode::new(analysis.pod(), &typedef_targets),
                )),
                _ => None,
            })
            .collect();
        let unbound: Vec<(QualifiedName, ClassNode)> = unbound_ancestries()
            .flat_map(|above| &above.classes)
            .filter(|(class, _)| !classes.contains_key(class))
            .map(|(class, node)| (class.clone(), node.resolved(&typedef_targets)))
            .collect();
        for (class, node) in unbound {
            classes.entry(class).or_insert(node);
        }
        Self { classes }
    }

    /// The classes above `class` for which `bound` is false, each as this
    /// graph has it, up to the first bound class on each path: what
    /// [`Self::of`] adds to keep the ancestry of `class` whole.
    pub(crate) fn unbound_ancestry(
        &self,
        class: &QualifiedName,
        bound: impl Fn(&QualifiedName) -> bool,
    ) -> UnboundAncestry {
        let above = Self::walk_up(class, |next| {
            let passes = next == class || !bound(next);
            self.bases(next).filter(move |_| passes)
        });
        let mut found = UnboundAncestry::default();
        for next in above {
            if next != class && bound(next) {
                continue;
            }
            let Some(node) = self.classes.get(next) else {
                continue;
            };
            found.typedefs.extend(
                node.bases
                    .iter()
                    .filter(|edge| edge.reported != edge.resolved)
                    .map(|edge| (edge.reported.clone(), edge.resolved.clone())),
            );
            if next != class {
                found.classes.push((next.clone(), node.clone()));
            }
        }
        found
    }

    /// This graph with each base also named as the class it resolves to
    /// through `typedef_targets`.
    pub(crate) fn resolved(&self, typedef_targets: &HashMap<QualifiedName, QualifiedName>) -> Self {
        Self {
            classes: self
                .classes
                .iter()
                .map(|(class, node)| (class.clone(), node.resolved(typedef_targets)))
                .collect(),
        }
    }

    /// The graph of the classes in `reported`, the bases bindgen reported for
    /// each, `bases_of` giving those of each template: what readers that run
    /// before the POD analysis ask.
    ///
    /// Each base is as bindgen reported it: in its order, a duplicate or one
    /// naming the class itself kept, none resolved through typedefs and none
    /// castable, as nothing here knows the allowlist. No class is marked
    /// opaque either, as nothing here knows what bindgen generated; bindgen
    /// reports the bases of an opaque class as of any other, so they are
    /// here and read through.
    pub(crate) fn from_reports<'r>(
        reported: impl Iterator<Item = (&'r QualifiedName, &'r BaseClasses)>,
        bases_of: impl Fn(&QualifiedName) -> Option<&'r BaseClasses>,
    ) -> Self {
        let classes = reported
            .map(|(class, report)| {
                let bases = report
                    .named
                    .iter()
                    .map(|base| BaseEdge {
                        reported: base.name.clone(),
                        resolved: base.name.clone(),
                        is_virtual: base.is_virtual,
                        is_public: base.is_public,
                        castable: false,
                    })
                    .collect::<Vec<_>>();
                let node = ClassNode {
                    reported_order: (0..bases.len()).collect(),
                    bases,
                    has_unnamed_base: report.any_unnamed,
                    unnamed: UnnamedBases::from_report(Some(report), &bases_of),
                    opaque: false,
                    unbound: true,
                };
                (class.clone(), node)
            })
            .collect();
        Self { classes }
    }

    /// Every class in the graph.
    pub fn classes(&self) -> impl Iterator<Item = &QualifiedName> {
        self.classes.keys()
    }

    /// Whether `class` has any direct base, named or not.
    #[must_use]
    pub fn has_bases(&self, class: &QualifiedName) -> bool {
        self.classes
            .get(class)
            .is_some_and(|node| !node.bases.is_empty() || node.has_unnamed_base)
    }

    /// Whether C++ inherits any direct base of `class` virtually, named or not.
    #[must_use]
    pub fn inherits_virtually(&self, class: &QualifiedName) -> bool {
        self.classes.get(class).is_some_and(|node| {
            node.unnamed.any_virtual || node.bases.iter().any(BaseEdge::is_virtual)
        })
    }

    /// How many direct bases `class` has, named or not.
    #[must_use]
    pub fn direct_base_count(&self, class: &QualifiedName) -> usize {
        self.classes
            .get(class)
            .map_or(0, |node| node.bases.len() + node.unnamed.count)
    }

    /// The direct bases of `class`, whatever the access. None for a class
    /// outside the graph.
    pub fn bases<'a>(&'a self, class: &QualifiedName) -> impl Iterator<Item = &'a QualifiedName> {
        self.base_edges(class).iter().map(|edge| edge.class())
    }

    /// The direct bases of `class` with what is known of each.
    #[must_use]
    pub fn base_edges(&self, class: &QualifiedName) -> &[BaseEdge] {
        self.classes
            .get(class)
            .map_or(&[], |node| node.bases.as_slice())
    }

    /// Whether `base` is a direct base of `class`.
    #[must_use]
    pub fn has_base(&self, class: &QualifiedName, base: &QualifiedName) -> bool {
        self.bases(class).any(|found| found == base)
    }

    /// The direct base of `class` bindgen wrote as `spelling`, which may be a
    /// typedef: what matches a base field bindgen generated to its class.
    #[must_use]
    pub fn base_spelled(
        &self,
        class: &QualifiedName,
        spelling: &QualifiedName,
    ) -> Option<&BaseEdge> {
        self.base_edges(class)
            .iter()
            .find(|edge| edge.reported == *spelling)
    }

    /// The direct bases of `class` it gets an upcast to: those inherited
    /// publicly and on the allowlist, but for one the class holds more than
    /// once, a conversion to which C++ rejects.
    pub fn castable_bases<'a>(
        &'a self,
        class: &'a QualifiedName,
    ) -> impl Iterator<Item = &'a QualifiedName> {
        self.base_edges(class)
            .iter()
            .filter(|edge| edge.castable)
            .filter(move |edge| {
                match self
                    .subobjects(class, edge.class(), Inheritance::Any)
                    .exactly_one()
                {
                    Answer::Yes => true,
                    Answer::No => false,
                    // Not proven, which would cost every class with a class
                    // template instantiation among its bases the upcasts to
                    // the others. Only one written through a typedef goes
                    // without.
                    Answer::Unknown(_) => edge.reported == edge.resolved,
                }
            })
            .map(BaseEdge::class)
    }

    /// The direct bases of `class` C++ inherits publicly.
    pub fn public_bases<'a>(
        &'a self,
        class: &QualifiedName,
    ) -> impl Iterator<Item = &'a QualifiedName> {
        self.base_edges(class)
            .iter()
            .filter(|edge| edge.is_public)
            .map(|edge| edge.class())
    }

    /// The public bases whose members `class` is known to inherit: none for a
    /// class autocxx does not bind, which may hide them.
    pub fn inherited_publicly<'a>(
        &'a self,
        class: &QualifiedName,
    ) -> impl Iterator<Item = &'a QualifiedName> {
        let (node, _) = self.member_sight(class);
        node.into_iter()
            .flat_map(|node| &node.bases)
            .filter(|edge| edge.is_public)
            .map(BaseEdge::class)
    }

    /// Whether autocxx binds `class`, and so knows what it declares as well
    /// as its bases.
    #[must_use]
    pub fn binds(&self, class: &QualifiedName) -> bool {
        self.classes.get(class).is_some_and(|node| !node.unbound)
    }

    /// Whether `class` has a base bindgen reported but could not name, which
    /// [`Self::bases`] leaves out.
    #[must_use]
    pub fn has_unnamed_base(&self, class: &QualifiedName) -> bool {
        self.classes
            .get(class)
            .is_some_and(|node| node.has_unnamed_base)
    }

    /// The direct bases of `class` which are class template instantiations, in
    /// bindgen's order.
    #[must_use]
    pub fn instantiation_bases(&self, class: &QualifiedName) -> &[InstantiationEdge] {
        self.classes
            .get(class)
            .map_or(&[], |node| node.unnamed.instantiations.as_slice())
    }

    /// How many direct bases of `class` bindgen reported and could not name,
    /// instantiations included.
    #[must_use]
    pub fn unnamed_base_count(&self, class: &QualifiedName) -> usize {
        self.classes.get(class).map_or(0, |node| node.unnamed.count)
    }

    /// Whether `class` has a base bindgen could not name which is no class
    /// template instantiation either.
    #[must_use]
    pub fn has_other_unnamed_base(&self, class: &QualifiedName) -> bool {
        self.classes
            .get(class)
            .is_some_and(|node| node.unnamed.any_other)
    }

    /// What the graph sees of the bases of `class`: its node, where it has
    /// one, and the reason the node's bases are not all there are, where
    /// they are not.
    fn sight(&self, class: &QualifiedName) -> (Option<&ClassNode>, Option<Unseen>) {
        match self.classes.get(class) {
            None => (None, Some(Unseen::new(class.clone(), UnseenWhy::NoClass))),
            Some(node) if node.has_unnamed_base => (
                Some(node),
                Some(Unseen::new(class.clone(), UnseenWhy::UnnamedBase)),
            ),
            Some(node) => (Some(node), None),
        }
    }

    /// As [`Self::sight`], for a question about what the class declares:
    /// nothing is seen past a class autocxx does not bind.
    fn member_sight(&self, class: &QualifiedName) -> (Option<&ClassNode>, Option<Unseen>) {
        match self.sight(class) {
            (Some(node), hidden) if node.unbound => (
                None,
                hidden.or_else(|| Some(Unseen::new(class.clone(), UnseenWhy::Unbound))),
            ),
            seen => seen,
        }
    }

    /// Whether some base of `derived`, direct or not and of any access,
    /// satisfies `is_target`. `derived` itself is not asked.
    pub fn reaches(
        &self,
        derived: &QualifiedName,
        is_target: impl Fn(&QualifiedName) -> bool,
    ) -> Answer {
        let mut pending = vec![derived];
        // C++ forbids an inheritance cycle, but this graph is what bindgen
        // reported rather than the compiler's own.
        let mut seen = HashSet::new();
        let mut unseen = None;
        while let Some(class) = pending.pop() {
            if !seen.insert(class) {
                continue;
            }
            let (node, hidden) = self.sight(class);
            unseen = unseen.or(hidden);
            let Some(node) = node else {
                continue;
            };
            for base in node.bases.iter().map(|edge| edge.class()) {
                if is_target(base) {
                    return Answer::Yes;
                }
                pending.push(base);
            }
        }
        unseen.map_or(Answer::No, Answer::Unknown)
    }

    /// Whether a path of bases of any access runs from `derived` up to
    /// `ancestor`.
    #[must_use]
    pub fn derives_from(&self, derived: &QualifiedName, ancestor: &QualifiedName) -> Answer {
        self.reaches(derived, |base| base == ancestor)
    }

    /// How many `ancestor` base subobjects `derived` holds reached through
    /// the bases `inheritance` allows, counting no further than two. Paths
    /// count as one subobject where they meet at a base inherited virtually,
    /// which C++ shares between every path reaching it.
    ///
    /// Not complete where a class on the way has a base bindgen could not
    /// name - a template instantiation, which it announces through no
    /// callback - or is no class of the graph. Either may lead to `ancestor`
    /// too.
    #[must_use]
    pub fn subobjects(
        &self,
        derived: &QualifiedName,
        ancestor: &QualifiedName,
        inheritance: Inheritance,
    ) -> Subobjects {
        let walk = SubobjectWalk {
            graph: self,
            sight: ClassGraph::sight,
            is_target: |class: &QualifiedName| class == ancestor,
            inheritance,
            limit: 2,
        };
        let Gathered { found, unseen } = walk.above(derived, &vec![derived.clone()]);
        Subobjects {
            known: found.len(),
            unseen,
        }
    }

    /// For each class which may hold a base both as a virtual base and as a
    /// base subobject of its own, one such base: one it is known to hold so
    /// where there is one.
    ///
    /// A class declaring or inheriting a virtual base holds the one subobject
    /// of it every virtual path shares; a non-virtual path to it is a second.
    /// Where a class on the way has bases the graph does not see, a second
    /// path, or the virtual base itself, may lie behind them. None lies behind
    /// an instantiation of a class template without bases.
    #[must_use]
    pub fn virtual_bases_held_twice(&self) -> HashMap<QualifiedName, HeldTwice> {
        let mut graph = self.clone();
        for node in graph.classes.values_mut() {
            node.has_unnamed_base &= node.unnamed.may_hide_a_base();
        }
        let declaring_virtual_bases: Vec<(&QualifiedName, &ClassNode)> = graph
            .classes
            .iter()
            .filter(|(_, node)| node.bases.iter().any(BaseEdge::is_virtual))
            .collect();
        graph
            .classes
            .keys()
            .filter_map(|class| {
                let mut maybe = None;
                for (declarer, node) in &declaring_virtual_bases {
                    let reached = if *declarer == class {
                        Answer::Yes
                    } else {
                        graph.derives_from(class, declarer)
                    };
                    let virtual_bases = node
                        .bases
                        .iter()
                        .filter(|edge| edge.is_virtual)
                        .map(|edge| edge.class());
                    for base in virtual_bases {
                        let held = match &reached {
                            Answer::Yes => {
                                graph.subobjects(class, base, Inheritance::Any).several()
                            }
                            other => other.clone(),
                        };
                        match held {
                            Answer::Yes => {
                                return Some((
                                    class.clone(),
                                    HeldTwice {
                                        base: base.clone(),
                                        unseen: None,
                                    },
                                ))
                            }
                            Answer::Unknown(unseen) if maybe.is_none() => {
                                maybe = Some(HeldTwice {
                                    base: base.clone(),
                                    unseen: Some(unseen),
                                });
                            }
                            Answer::Unknown(_) | Answer::No => {}
                        }
                    }
                }
                maybe.map(|held| (class.clone(), held))
            })
            .collect()
    }

    /// `class` and the classes it derives from which have a base bindgen
    /// could not name, in the order of the graph.
    pub fn with_unnamed_base_in_ancestry<'a>(
        &'a self,
        class: &'a QualifiedName,
    ) -> impl Iterator<Item = &'a QualifiedName> {
        self.classes
            .iter()
            // Only the classes known to be among them: a class which may be
            // is no answer to which instantiation a class inherits from.
            .filter(move |(found, node)| {
                node.has_unnamed_base
                    && (*found == class || self.derives_from(class, found).is_yes())
            })
            .map(|(found, _)| found)
    }

    /// Hands `visit` each base subobject of `class` over every path whatever
    /// its access, as the walk finds it: a class as it reaches it, the
    /// instantiations among a class's bases after those above its named
    /// ones. A class inherited virtually is listed once, which C++ shares
    /// between every path reaching it. An instantiation is listed once for
    /// each path to it, virtual or not: only the caller can tell which
    /// instantiation it is.
    ///
    /// Bases are named as bindgen reported them, and a class's bases are
    /// read only where bindgen generated it as other than opaque, `class`
    /// itself aside.
    pub fn base_subobjects<'a>(
        &'a self,
        class: &'a QualifiedName,
        mut visit: impl FnMut(Held<'a>),
    ) {
        let sees_bases_of = |base: &QualifiedName| {
            self.classes
                .get(base)
                .filter(|node| !node.opaque && !node.unbound)
        };
        let node_of = |next: &QualifiedName| {
            if next == class {
                self.classes.get(next)
            } else {
                sees_bases_of(next)
            }
        };
        let mut shared = HashSet::new();
        Self::walk_paths(
            class,
            |next| {
                node_of(next).into_iter().flat_map(|node| {
                    node.reported_order
                        .iter()
                        .filter_map(|index| node.bases.get(*index))
                })
            },
            |edge| &edge.reported,
            // Asked only of an edge the walk would follow, so one closing a
            // cycle claims no virtual base.
            |edge| !edge.is_virtual || shared.insert(&edge.reported),
            |step, next, _| match step {
                PathStep::Enter if next != class => visit(if sees_bases_of(next).is_some() {
                    Held::Class(next)
                } else {
                    Held::Unseen
                }),
                PathStep::Enter => {}
                PathStep::Leave => {
                    let Some(node) = node_of(next) else {
                        return;
                    };
                    if node.unnamed.any_other {
                        visit(Held::Unseen);
                    }
                    for edge in &node.unnamed.instantiations {
                        visit(Held::Instantiation(edge));
                    }
                }
            },
        );
    }

    /// Look a member name up in `class` the way C++ does, `declares` saying
    /// whether a class declares it: the class's own declaration hides
    /// anything a base declares, and two bases declaring it is ambiguous
    /// rather than a choice.
    ///
    /// Access is not consulted, because C++ does not consult it either until
    /// after the name has been found - a private member of a base still hides
    /// a public member of that base's own base.
    ///
    /// A declaration in a base subobject of another class declaring the name is
    /// hidden by that class's own, on every path: where bases share a virtual
    /// base, the one overriding its member dominates it.
    ///
    /// Where lookup reaches a class whose bases are not all seen, the answer is
    /// `Unknown` unless what is behind it could not settle an ambiguity: it may
    /// declare the name, or make one declaration found hide another.
    #[must_use]
    pub fn look_up_member(
        &self,
        class: &QualifiedName,
        declares: impl Fn(&QualifiedName) -> bool,
    ) -> MemberLookup {
        if declares(class) {
            return MemberLookup::Found(class.clone());
        }
        let walk = SubobjectWalk {
            graph: self,
            sight: ClassGraph::member_sight,
            is_target: declares,
            inheritance: Inheritance::Any,
            limit: usize::MAX,
        };
        let Gathered { found, unseen } = walk.above(class, &vec![class.clone()]);
        if found.is_empty() {
            return unseen.map_or(MemberLookup::Nothing, MemberLookup::Unknown);
        }
        // Where one class declares it, what is not seen may as well.
        let settled = |one: &QualifiedName, subobjects: usize| match &unseen {
            Some(unseen) => MemberLookup::Unknown(unseen.clone()),
            None if subobjects > 1 => MemberLookup::Ambiguous(Ambiguity::Subobjects(one.clone())),
            None => MemberLookup::Found(one.clone()),
        };
        if let Some(one) = only_class(found.iter()) {
            return settled(one, found.len());
        }
        // A subobject no virtual base leads to is reached by one path, on which
        // the walk stopped at the first declaration: only a virtual base is
        // held by another subobject found, or by one behind what is not seen.
        let one_path = |subobject: &Subobject| subobject.first() == Some(class);
        let holds = |outer: &Subobject, inner: &Subobject| {
            if one_path(inner) {
                Answer::No
            } else {
                self.subobject_holds(outer, inner)
            }
        };
        // The declarations no other is known to hide, and whether one may.
        let standing: Vec<(&Subobject, Answer)> = found
            .iter()
            .map(|inner| {
                let hidden = any(found
                    .iter()
                    .filter(|outer| *outer != inner)
                    .map(|outer| holds(outer, inner)));
                (inner, hidden)
            })
            .filter(|(_, hidden)| !hidden.is_yes())
            .collect();
        if let Some(one) = only_class(standing.iter().map(|(subobject, _)| *subobject)) {
            return settled(one, standing.len());
        }
        let maybe_hidden = |(subobject, hidden): &(&Subobject, Answer)| match hidden {
            Answer::Unknown(unseen) => Some(unseen.clone()),
            _ if one_path(subobject) => None,
            _ => unseen.clone(),
        };
        let certain = standing
            .iter()
            .filter(|found| maybe_hidden(found).is_none())
            .any(|(one, _)| {
                standing
                    .iter()
                    .any(|(other, _)| one.last() != other.last() && holds(one, other) == Answer::No)
            });
        match standing.iter().find_map(maybe_hidden) {
            Some(unseen) if !certain => MemberLookup::Unknown(unseen),
            _ => MemberLookup::Ambiguous(Ambiguity::Classes),
        }
    }

    /// Whether `inner` is a base subobject of `outer`, both base subobjects of
    /// one class.
    fn subobject_holds(&self, outer: &Subobject, inner: &Subobject) -> Answer {
        let (Some(outer_class), Some(inner_class)) = (outer.last(), inner.last()) else {
            return Answer::No;
        };
        let walk = SubobjectWalk {
            graph: self,
            sight: ClassGraph::sight,
            is_target: |class: &QualifiedName| class == inner_class,
            inheritance: Inheritance::Any,
            limit: usize::MAX,
        };
        let Gathered { found, unseen } = walk.above(outer_class, outer);
        if found.contains(inner) {
            Answer::Yes
        } else {
            unseen.map_or(Answer::No, Answer::Unknown)
        }
    }

    /// Whether `class`, a class it derives from or a class template
    /// instantiation among their bases declares a member `declares` accepts.
    /// `declares` is asked of each class and of each instantiation's
    /// template, whose members are the instantiation's where it is an
    /// implicit one.
    ///
    /// This is for the graph of bindgen's reports, which holds a class only
    /// where bindgen reported bases for it: a class it does not hold has
    /// none. What an instantiation inherits from bases of its template, what
    /// an explicit or partial specialization declares and what a base bindgen
    /// could not name declares are unknown.
    #[must_use]
    pub fn reported_member_in_ancestry(
        &self,
        class: &QualifiedName,
        declares: impl Fn(&QualifiedName) -> bool,
    ) -> Answer {
        let mut unseen = None;
        for current in Self::walk_up(class, |next| self.bases(next)) {
            if declares(current) {
                return Answer::Yes;
            }
            let Some(node) = self.classes.get(current) else {
                continue;
            };
            for edge in &node.unnamed.instantiations {
                let template = edge
                    .base
                    .template
                    .as_ref()
                    .filter(|_| matches!(edge.base.kind, InstantiationKind::Implicit));
                if template.is_some_and(&declares) {
                    return Answer::Yes;
                }
                if !edge.holds_no_bases() {
                    unseen = unseen
                        .or_else(|| Some(Unseen::new(current.clone(), UnseenWhy::UnnamedBase)));
                }
            }
            if node.unnamed.any_other {
                unseen =
                    unseen.or_else(|| Some(Unseen::new(current.clone(), UnseenWhy::UnnamedBase)));
            }
        }
        unseen.map_or(Answer::No, Answer::Unknown)
    }

    /// `class`, then every class it derives from, each once, whatever the
    /// access. A base outside the graph is listed but leads nowhere.
    #[must_use]
    pub fn self_and_ancestors<'a>(&'a self, class: &'a QualifiedName) -> Ancestors<'a> {
        self.self_and_ancestors_past(class, |_| false)
    }

    /// As [`Self::self_and_ancestors`], where `sees_past` accepts a class
    /// whose bases bindgen does not all name but the caller knows what they
    /// hold, such as instantiations `instantiable!` binds.
    #[must_use]
    pub fn self_and_ancestors_past<'a>(
        &'a self,
        class: &'a QualifiedName,
        sees_past: impl Fn(&QualifiedName) -> bool,
    ) -> Ancestors<'a> {
        let mut unseen = None;
        let classes = Self::walk_up(class, |next| {
            let (node, hidden) = self.member_sight(next);
            let hidden =
                hidden.filter(|hidden| hidden.why != UnseenWhy::UnnamedBase || !sees_past(next));
            unseen = unseen.take().or(hidden);
            node.into_iter()
                .flat_map(|node| node.bases.iter().map(BaseEdge::class))
        });
        Ancestors { classes, unseen }
    }

    /// `class`, then every class `bases_of` leads to from it, each once: the
    /// walk of [`Self::self_and_ancestors`] over bases from another source.
    #[must_use]
    pub fn walk_up<'a, I>(
        class: &'a QualifiedName,
        mut bases_of: impl FnMut(&'a QualifiedName) -> I,
    ) -> Vec<&'a QualifiedName>
    where
        I: IntoIterator<Item = &'a QualifiedName>,
    {
        let mut found = Vec::new();
        let walked = Self::walk_up_with(
            class,
            |class| *class,
            |class| bases_of(class),
            |class| {
                found.push(class);
                ControlFlow::<Infallible>::Continue(())
            },
        );
        if let Some(never) = walked {
            match never {}
        }
        found
    }

    /// `start`, then every step `bases_of` leads to from it, each once by its
    /// `class`, depth first, until `visit` breaks with an answer:
    /// [`Self::walk_up`] with what the first path to reach each class knows
    /// of it.
    pub fn walk_up_with<'a, S, I, T>(
        start: S,
        class: impl Fn(&S) -> &'a QualifiedName,
        mut bases_of: impl FnMut(&S) -> I,
        mut visit: impl FnMut(S) -> ControlFlow<T>,
    ) -> Option<T>
    where
        I: IntoIterator<Item = S>,
    {
        let mut pending = vec![start];
        // C++ forbids an inheritance cycle, but this graph is what bindgen
        // reported rather than the compiler's own.
        let mut seen = HashSet::new();
        while let Some(next) = pending.pop() {
            if seen.insert(class(&next)) {
                pending.extend(bases_of(&next));
                if let ControlFlow::Break(answer) = visit(next) {
                    return Some(answer);
                }
            }
        }
        None
    }

    /// Every path up from `class` along the bases `bases_of` gives, depth
    /// first and in their order, each handed to `visit` as it is entered and
    /// as it is left: the class with the classes the path passes after
    /// `class`, itself last. A base whose class `base_class` names is not
    /// followed where it would come back to a class on the path, and then
    /// only where `admit` takes it, asked in the order the walk reaches it.
    /// The walk keeps no more than the path it is on.
    pub fn walk_paths<'a, B, I>(
        class: &'a QualifiedName,
        mut bases_of: impl FnMut(&'a QualifiedName) -> I,
        base_class: impl Fn(&B) -> &'a QualifiedName,
        mut admit: impl FnMut(&B) -> bool,
        mut visit: impl FnMut(PathStep, &'a QualifiedName, &[&'a QualifiedName]),
    ) where
        I: IntoIterator<Item = B>,
    {
        let mut path: Vec<&QualifiedName> = Vec::new();
        visit(PathStep::Enter, class, &path);
        let mut frames = vec![(class, bases_of(class).into_iter())];
        while let Some((current, bases)) = frames.last_mut() {
            let current = *current;
            let next = bases.find(|base| {
                let next = base_class(base);
                next != class && !path.contains(&next) && admit(base)
            });
            if let Some(base) = next {
                let next = base_class(&base);
                path.push(next);
                visit(PathStep::Enter, next, &path);
                frames.push((next, bases_of(next).into_iter()));
            } else {
                visit(PathStep::Leave, current, &path);
                frames.pop();
                path.pop();
            }
        }
    }

    /// Whether `class` inherits some direct base virtually.
    #[must_use]
    pub fn declares_virtual_base(&self, class: &QualifiedName) -> bool {
        self.base_edges(class).iter().any(BaseEdge::is_virtual)
    }

    /// `classes`, each after those of its direct bases which are among them.
    #[must_use]
    pub fn bases_first<'c>(
        &self,
        classes: impl Iterator<Item = &'c QualifiedName>,
    ) -> Vec<&'c QualifiedName> {
        let classes: Vec<&QualifiedName> = classes.collect();
        let mut ordered = Vec::new();
        let mut seen = HashSet::new();
        // Each entry is a class and whether its bases are already placed.
        let mut pending: Vec<(&QualifiedName, bool)> =
            classes.iter().rev().map(|class| (*class, false)).collect();
        while let Some((class, placed)) = pending.pop() {
            if placed {
                ordered.push(class);
            } else if seen.insert(class) {
                pending.push((class, true));
                for base in self.bases(class) {
                    if let Some(base) = classes.iter().find(|class| **class == base) {
                        pending.push((*base, false));
                    }
                }
            }
        }
        ordered
    }
}

/// [`ClassGraph::sight`] or [`ClassGraph::member_sight`].
type Sight = for<'g> fn(&'g ClassGraph, &QualifiedName) -> (Option<&'g ClassNode>, Option<Unseen>);

/// A walk up the bases of a class gathering base subobjects of the classes
/// `is_target` accepts, no further up than the first on each path.
struct SubobjectWalk<'a, T> {
    graph: &'a ClassGraph,
    /// What the graph sees of each class on the way.
    sight: Sight,
    is_target: T,
    inheritance: Inheritance,
    /// How many to stop at.
    limit: usize,
}

impl<T: Fn(&QualifiedName) -> bool> SubobjectWalk<'_, T> {
    /// The subobjects above `from`, which is a class or a base subobject of
    /// one.
    // C++ forbids an inheritance cycle, but this graph is what bindgen
    // reported rather than the compiler's own, so bound the walk by the
    // number of classes there are: no path can be longer than that.
    fn above(&self, class: &QualifiedName, from: &Subobject) -> Gathered {
        let mut found = IndexSet::new();
        let unseen = self.gather((class, from), self.graph.classes.len() + 1, &mut found);
        Gathered { found, unseen }
    }

    /// Gathers the subobjects at or above `here` and gives the first class met
    /// whose bases are not all seen.
    fn gather(
        &self,
        here: (&QualifiedName, &Subobject),
        depth: usize,
        found: &mut IndexSet<Subobject>,
    ) -> Option<Unseen> {
        let (class, subobject) = here;
        if depth == 0 {
            return Some(Unseen::new(class.clone(), UnseenWhy::Cycle));
        }
        let (node, mut unseen) = (self.sight)(self.graph, class);
        let Some(node) = node else {
            return unseen;
        };
        for edge in node
            .bases
            .iter()
            .filter(|edge| self.inheritance.admits(edge))
        {
            if found.len() >= self.limit {
                break;
            }
            let base = edge.class();
            let mut through = if edge.is_virtual {
                Vec::new()
            } else {
                subobject.clone()
            };
            through.push(base.clone());
            if (self.is_target)(base) {
                found.insert(through);
            } else {
                let behind = self.gather((base, &through), depth - 1, found);
                unseen = unseen.or(behind);
            }
        }
        unseen
    }
}

/// The class the subobjects are of, where it is one class.
fn only_class<'a>(subobjects: impl Iterator<Item = &'a Subobject>) -> Option<&'a QualifiedName> {
    let mut classes = subobjects.filter_map(|subobject| subobject.last());
    let first = classes.next()?;
    classes.all(|class| class == first).then_some(first)
}

/// Whether any answer is yes, unknown where none is but one is not known.
fn any(answers: impl Iterator<Item = Answer>) -> Answer {
    let mut any = Answer::No;
    for answer in answers {
        match answer {
            Answer::Yes => return Answer::Yes,
            Answer::Unknown(_) if any == Answer::No => any = answer,
            _ => {}
        }
    }
    any
}

/// What a [`SubobjectWalk`] finds.
struct Gathered {
    found: IndexSet<Subobject>,
    /// The first class met whose bases are not all seen, where there is one:
    /// then `found` may not be all there are.
    unseen: Option<Unseen>,
}

impl ClassNode {
    /// This node with each base also named as the class it resolves to
    /// through `typedef_targets`.
    fn resolved(&self, typedef_targets: &HashMap<QualifiedName, QualifiedName>) -> Self {
        let mut node = self.clone();
        for edge in &mut node.bases {
            edge.resolved = resolve_typedefs(typedef_targets, &edge.reported);
        }
        node
    }

    fn new(pod: &PodAnalysis, typedef_targets: &HashMap<QualifiedName, QualifiedName>) -> Self {
        let bases = pod
            .bases
            .iter()
            .map(|base| BaseEdge {
                reported: base.clone(),
                resolved: resolve_typedefs(typedef_targets, base),
                is_virtual: pod.virtual_bases.contains(base),
                is_public: pod.public_bases.contains(base),
                castable: pod.castable_bases.contains(base),
            })
            .collect::<Vec<_>>();
        let reported_order = pod
            .reported_bases
            .iter()
            .filter_map(|reported| bases.iter().position(|edge| edge.reported == *reported))
            .collect();
        Self {
            bases,
            reported_order,
            has_unnamed_base: pod.has_unnamed_base,
            unnamed: pod.unnamed_bases.clone(),
            opaque: matches!(pod.kind, TypeKind::Opaque),
            unbound: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Ambiguity, Answer, BaseEdge, ClassGraph, ClassNode, Held, HeldTwice, Inheritance,
        InstantiationEdge, MemberLookup, PathStep, Subobjects, UnnamedBases, Unseen, UnseenWhy,
    };
    use indexmap::map::IndexMap as HashMap;
    use std::ops::ControlFlow;

    use crate::{
        parse_callbacks::{BaseClass, BaseClasses, InstantiationBase, SpecializationSpelling},
        types::QualifiedName,
        vendored_bindgen::callbacks::InstantiationKind,
    };

    fn qn(name: &str) -> QualifiedName {
        QualifiedName::new_from_cpp_name(name)
    }

    /// A private, non-virtual base named as itself.
    fn base(name: &str) -> BaseEdge {
        BaseEdge {
            reported: qn(name),
            resolved: qn(name),
            is_virtual: false,
            is_public: false,
            castable: false,
        }
    }

    fn publicly(edge: BaseEdge) -> BaseEdge {
        BaseEdge {
            is_public: true,
            ..edge
        }
    }

    fn castable(edge: BaseEdge) -> BaseEdge {
        BaseEdge {
            castable: true,
            ..edge
        }
    }

    fn virtually(edge: BaseEdge) -> BaseEdge {
        BaseEdge {
            is_virtual: true,
            ..edge
        }
    }

    /// `edge` reported under the typedef `alias`.
    fn through(alias: &str, edge: BaseEdge) -> BaseEdge {
        BaseEdge {
            reported: qn(alias),
            ..edge
        }
    }

    fn graph(classes: Vec<(&str, Vec<BaseEdge>)>) -> ClassGraph {
        graph_with_unnamed(classes, &[])
    }

    /// As [`graph`], where each class in `unnamed` has a base bindgen could
    /// not name.
    fn graph_with_unnamed(classes: Vec<(&str, Vec<BaseEdge>)>, unnamed: &[&str]) -> ClassGraph {
        ClassGraph {
            classes: classes
                .into_iter()
                .map(|(class, bases)| {
                    let node = ClassNode {
                        bases,
                        has_unnamed_base: unnamed.contains(&class),
                        ..ClassNode::default()
                    };
                    (qn(class), node)
                })
                .collect(),
        }
    }

    fn names<'a>(found: impl Iterator<Item = &'a QualifiedName>) -> Vec<String> {
        found.map(QualifiedName::to_cpp_name).collect()
    }

    /// `class`, which has a base bindgen could not name.
    fn unnamed_at(class: &str) -> Unseen {
        Unseen::new(qn(class), UnseenWhy::UnnamedBase)
    }

    /// `class`, which the graph does not hold.
    fn no_class(class: &str) -> Unseen {
        Unseen::new(qn(class), UnseenWhy::NoClass)
    }

    fn reaches(g: &ClassGraph, derived: &str, ancestor: &str) -> Answer {
        g.reaches(&qn(derived), |base| *base == qn(ancestor))
    }

    #[test]
    fn bases_keep_their_order() {
        let g = graph(vec![("D", vec![base("B"), base("A"), base("C")])]);
        assert_eq!(names(g.bases(&qn("D"))), ["B", "A", "C"]);
    }

    #[test]
    fn bases_are_direct_only() {
        let g = graph(vec![("B", vec![base("A")]), ("C", vec![base("B")])]);
        assert_eq!(names(g.bases(&qn("C"))), ["B"]);
        assert!(g.has_base(&qn("C"), &qn("B")));
        assert!(!g.has_base(&qn("C"), &qn("A")));
    }

    #[test]
    fn a_base_held_twice_is_not_castable() {
        let held = |own: BaseEdge, other: BaseEdge, unnamed: &[&str]| {
            let g = graph_with_unnamed(
                vec![
                    ("B", Vec::new()),
                    ("C", vec![other]),
                    ("D", vec![own, base("C")]),
                ],
                unnamed,
            );
            let d = qn("D");
            let castable = names(g.castable_bases(&d));
            castable.contains(&"B".to_string())
        };
        let castable = || BaseEdge {
            castable: true,
            ..base("B")
        };
        assert!(!held(castable(), base("B"), &[]));
        assert!(!held(through("BT", castable()), base("B"), &[]));
        assert!(held(virtually(castable()), virtually(base("B")), &[]));
        // Not proven either way: only the base named as the class it is.
        assert!(held(castable(), base("Other"), &["C"]));
        assert!(!held(through("BT", castable()), base("Other"), &["C"]));
    }

    #[test]
    fn castable_bases_are_the_marked_subset_in_order() {
        let g = graph(vec![(
            "D",
            vec![
                base("Private"),
                castable(base("Public")),
                base("Unlisted"),
                castable(base("Other")),
            ],
        )]);
        assert_eq!(names(g.castable_bases(&qn("D"))), ["Public", "Other"]);
        assert!(g.has_base(&qn("D"), &qn("Private")));
    }

    #[test]
    fn a_class_outside_the_graph_has_no_bases() {
        let g = graph(vec![("D", vec![castable(base("B"))])]);
        assert_eq!(g.bases(&qn("X")).count(), 0);
        assert_eq!(g.castable_bases(&qn("X")).count(), 0);
        assert!(!g.has_base(&qn("X"), &qn("B")));
        assert!(!g.has_unnamed_base(&qn("X")));
    }

    #[test]
    fn a_class_with_no_bases() {
        let g = graph(vec![("A", Vec::new())]);
        assert_eq!(g.bases(&qn("A")).count(), 0);
        assert_eq!(reaches(&g, "A", "A"), Answer::No);
    }

    #[test]
    fn a_base_named_through_a_typedef_is_its_class() {
        let g = graph(vec![
            ("B", Vec::new()),
            ("D", vec![castable(through("BAlias", base("B")))]),
        ]);
        assert_eq!(names(g.bases(&qn("D"))), ["B"]);
        assert_eq!(names(g.castable_bases(&qn("D"))), ["B"]);
        assert!(g.has_base(&qn("D"), &qn("B")));
        assert!(!g.has_base(&qn("D"), &qn("BAlias")));
        let edge = g.base_spelled(&qn("D"), &qn("BAlias"));
        assert_eq!(edge.map(BaseEdge::class), Some(&qn("B")));
        assert_eq!(edge.map(BaseEdge::reported), Some(&qn("BAlias")));
        assert!(g.base_spelled(&qn("D"), &qn("B")).is_none());
    }

    #[test]
    fn virtual_is_per_edge() {
        let g = graph(vec![("D", vec![virtually(base("V")), base("N")])]);
        let virtuals: Vec<bool> = g
            .base_edges(&qn("D"))
            .iter()
            .map(BaseEdge::is_virtual)
            .collect();
        assert_eq!(virtuals, [true, false]);
    }

    #[test]
    fn reaches_transitive_bases() {
        let g = graph(vec![
            ("A", Vec::new()),
            ("B", vec![base("A")]),
            ("C", vec![base("B")]),
        ]);
        assert_eq!(reaches(&g, "C", "A"), Answer::Yes);
        assert_eq!(reaches(&g, "C", "B"), Answer::Yes);
        assert_eq!(reaches(&g, "A", "C"), Answer::No);
        // A class is not its own base.
        assert_eq!(reaches(&g, "C", "C"), Answer::No);
    }

    #[test]
    fn reaches_through_a_diamond_and_a_virtual_base() {
        let g = graph(vec![
            ("A", Vec::new()),
            ("L", vec![virtually(base("A"))]),
            ("R", vec![virtually(base("A"))]),
            ("D", vec![base("L"), base("R")]),
        ]);
        assert_eq!(reaches(&g, "D", "A"), Answer::Yes);
    }

    #[test]
    fn an_unnamed_base_on_the_way_makes_the_answer_unknown() {
        let g = graph_with_unnamed(
            vec![("A", Vec::new()), ("B", Vec::new()), ("C", vec![base("B")])],
            &["B"],
        );
        assert_eq!(reaches(&g, "C", "A"), Answer::Unknown(unnamed_at("B")));
        assert!(g.has_unnamed_base(&qn("B")));
        assert!(!g.has_unnamed_base(&qn("C")));
    }

    #[test]
    fn a_found_base_outweighs_an_unknown_one() {
        let g = graph_with_unnamed(vec![("A", Vec::new()), ("C", vec![base("A")])], &["C"]);
        assert_eq!(reaches(&g, "C", "A"), Answer::Yes);
    }

    #[test]
    fn a_base_outside_the_graph_makes_the_answer_unknown() {
        let g = graph(vec![("C", vec![base("Elsewhere")])]);
        assert_eq!(
            reaches(&g, "C", "A"),
            Answer::Unknown(no_class("Elsewhere"))
        );
        assert_eq!(reaches(&g, "C", "Elsewhere"), Answer::Yes);
    }

    #[test]
    fn reaches_through_a_base_named_by_a_typedef() {
        let g = graph(vec![
            ("A", Vec::new()),
            ("B", vec![base("A")]),
            ("D", vec![through("BAlias", base("B"))]),
        ]);
        assert_eq!(reaches(&g, "D", "A"), Answer::Yes);
        assert_eq!(reaches(&g, "D", "B"), Answer::Yes);
        assert_eq!(reaches(&g, "D", "BAlias"), Answer::No);
    }

    #[test]
    fn self_and_ancestors_lists_each_class_once() {
        let g = graph(vec![
            ("A", Vec::new()),
            ("L", vec![virtually(base("A"))]),
            ("R", vec![virtually(base("A"))]),
            ("D", vec![base("L"), base("R"), base("Elsewhere")]),
        ]);
        let d = qn("D");
        let ancestors = g.self_and_ancestors(&d);
        assert_eq!(ancestors.unseen, Some(no_class("Elsewhere")));
        let mut found = names(ancestors.classes.into_iter());
        assert_eq!(found.first().map(String::as_str), Some("D"));
        found.sort();
        assert_eq!(found, ["A", "D", "Elsewhere", "L", "R"]);
        let x = qn("X");
        let outside = g.self_and_ancestors(&x);
        assert_eq!(outside.unseen, Some(no_class("X")));
        assert_eq!(names(outside.classes.into_iter()), ["X"]);
    }

    #[test]
    fn self_and_ancestors_through_a_base_named_by_a_typedef() {
        let g = graph(vec![
            ("A", Vec::new()),
            ("B", vec![base("A")]),
            ("D", vec![through("BAlias", base("B"))]),
        ]);
        let d = qn("D");
        let ancestors = g.self_and_ancestors(&d);
        assert_eq!(ancestors.unseen, None);
        assert_eq!(names(ancestors.classes.into_iter()), ["D", "B", "A"]);
    }

    #[test]
    fn walk_up_takes_bases_from_elsewhere_and_ends_on_a_cycle() {
        let edges = [(qn("A"), qn("B")), (qn("B"), qn("A")), (qn("B"), qn("C"))];
        let start = qn("A");
        let found = ClassGraph::walk_up(&start, |class| {
            edges
                .iter()
                .filter(move |(derived, _)| derived == class)
                .map(|(_, base)| base)
        });
        assert_eq!(names(found.into_iter()), ["A", "B", "C"]);
    }

    #[test]
    fn declares_virtual_base_is_about_direct_bases() {
        let g = graph(vec![
            ("A", Vec::new()),
            ("L", vec![virtually(base("A"))]),
            ("D", vec![base("L")]),
        ]);
        assert!(g.declares_virtual_base(&qn("L")));
        assert!(!g.declares_virtual_base(&qn("D")));
        assert!(!g.declares_virtual_base(&qn("X")));
    }

    #[test]
    fn bases_first_orders_by_the_bases_among_the_classes() {
        let g = graph(vec![
            ("A", Vec::new()),
            ("B", vec![base("A")]),
            ("C", vec![base("B")]),
            ("D", vec![base("Elsewhere")]),
        ]);
        let classes = [qn("C"), qn("D"), qn("A"), qn("B")];
        assert_eq!(
            names(g.bases_first(classes.iter()).into_iter()),
            ["A", "B", "C", "D"]
        );
        // A base left out of the classes orders nothing.
        let classes = [qn("C"), qn("A")];
        assert_eq!(names(g.bases_first(classes.iter()).into_iter()), ["C", "A"]);
    }

    fn subobjects(
        g: &ClassGraph,
        derived: &str,
        ancestor: &str,
        inheritance: Inheritance,
    ) -> Subobjects {
        g.subobjects(&qn(derived), &qn(ancestor), inheritance)
    }

    #[test]
    fn public_bases_are_the_public_subset_in_order() {
        let g = graph(vec![(
            "D",
            vec![publicly(base("P")), base("Private"), publicly(base("Q"))],
        )]);
        assert_eq!(names(g.public_bases(&qn("D"))), ["P", "Q"]);
        assert_eq!(g.public_bases(&qn("X")).count(), 0);
    }

    #[test]
    fn derives_from_is_a_path_of_any_access() {
        let g = graph_with_unnamed(
            vec![
                ("A", Vec::new()),
                ("B", vec![base("A")]),
                ("C", vec![publicly(base("B"))]),
                ("U", Vec::new()),
            ],
            &["U"],
        );
        assert_eq!(g.derives_from(&qn("C"), &qn("A")), Answer::Yes);
        assert_eq!(g.derives_from(&qn("A"), &qn("C")), Answer::No);
        assert_eq!(g.derives_from(&qn("C"), &qn("C")), Answer::No);
        // A base it cannot see past may be one.
        assert_eq!(
            g.derives_from(&qn("U"), &qn("A")),
            Answer::Unknown(unnamed_at("U"))
        );
    }

    #[test]
    fn one_path_is_one_subobject() {
        let g = graph(vec![
            ("A", Vec::new()),
            ("B", vec![publicly(base("A"))]),
            ("C", vec![base("B")]),
        ]);
        let any = subobjects(&g, "C", "A", Inheritance::Any);
        assert_eq!(any.count(), Some(1));
        assert_eq!(any.exactly_one(), Answer::Yes);
        assert_eq!(any.several(), Answer::No);
        // The private step leaves no public path.
        let public = subobjects(&g, "C", "A", Inheritance::Public);
        assert_eq!(public.count(), Some(0));
        assert_eq!(public.exactly_one(), Answer::No);
        assert_eq!(subobjects(&g, "A", "C", Inheritance::Any).count(), Some(0));
    }

    #[test]
    fn a_diamond_holds_two_subobjects_and_a_virtual_one_holds_one() {
        let g = graph(vec![
            ("A", Vec::new()),
            ("L", vec![base("A")]),
            ("R", vec![base("A")]),
            ("D", vec![base("L"), base("R")]),
            ("VL", vec![virtually(base("A"))]),
            ("VR", vec![virtually(base("A"))]),
            ("VD", vec![base("VL"), base("VR")]),
            // One virtual path and one not.
            ("MD", vec![base("VL"), base("R")]),
        ]);
        assert_eq!(subobjects(&g, "D", "A", Inheritance::Any).count(), Some(2));
        assert_eq!(subobjects(&g, "VD", "A", Inheritance::Any).count(), Some(1));
        assert_eq!(subobjects(&g, "MD", "A", Inheritance::Any).count(), Some(2));
    }

    #[test]
    fn subobjects_are_counted_no_further_than_two() {
        let g = graph(vec![
            ("A", Vec::new()),
            ("B1", vec![base("A")]),
            ("B2", vec![base("A")]),
            ("B3", vec![base("A")]),
            ("D", vec![base("B1"), base("B2"), base("B3")]),
        ]);
        assert_eq!(subobjects(&g, "D", "A", Inheritance::Any).known(), 2);
    }

    #[test]
    fn an_unnamed_base_on_the_way_leaves_the_count_incomplete() {
        let g = graph_with_unnamed(
            vec![
                ("A", Vec::new()),
                ("B", vec![base("A")]),
                ("C", vec![base("B")]),
            ],
            &["B"],
        );
        let found = subobjects(&g, "C", "A", Inheritance::Any);
        assert_eq!(found.known(), 1);
        assert_eq!(found.count(), None);
        assert_eq!(found.exactly_one(), Answer::Unknown(unnamed_at("B")));
        assert_eq!(found.several(), Answer::Unknown(unnamed_at("B")));
    }

    #[test]
    fn a_base_outside_the_graph_leaves_the_count_incomplete() {
        let g = graph(vec![
            ("A", Vec::new()),
            ("D", vec![base("A"), base("Blocked")]),
        ]);
        let found = subobjects(&g, "D", "A", Inheritance::Any);
        assert_eq!(found.count(), None);
        assert_eq!(found.exactly_one(), Answer::Unknown(no_class("Blocked")));
    }

    #[test]
    fn two_known_subobjects_are_several_whatever_is_unseen() {
        let g = graph_with_unnamed(
            vec![
                ("A", Vec::new()),
                ("L", vec![base("A")]),
                ("R", vec![base("A")]),
                ("D", vec![base("L"), base("R")]),
            ],
            &["D"],
        );
        let found = subobjects(&g, "D", "A", Inheritance::Any);
        assert_eq!(found.several(), Answer::Yes);
        assert_eq!(found.exactly_one(), Answer::No);
    }

    #[test]
    fn virtual_bases_held_twice_finds_a_second_non_virtual_path() {
        let g = graph(vec![
            ("A", Vec::new()),
            ("VL", vec![virtually(base("A"))]),
            ("VR", vec![virtually(base("A"))]),
            ("R", vec![base("A")]),
            ("VD", vec![base("VL"), base("VR")]),
            ("MD", vec![base("VL"), base("R")]),
        ]);
        let held_twice = g.virtual_bases_held_twice();
        let found: Vec<(String, String)> = held_twice
            .iter()
            .map(|(class, held)| (class.to_cpp_name(), held.base.to_cpp_name()))
            .collect();
        assert_eq!(found, [("MD".to_string(), "A".to_string())]);
        assert!(held_twice.values().all(|held| held.unseen.is_none()));
    }

    #[test]
    fn virtual_bases_held_twice_may_be_behind_an_unseen_class() {
        let g = graph_with_unnamed(
            vec![
                ("A", Vec::new()),
                ("VL", vec![virtually(base("A"))]),
                ("D", vec![base("VL")]),
                ("Plain", vec![base("VL")]),
            ],
            &["D"],
        );
        let held_twice = g.virtual_bases_held_twice();
        assert_eq!(
            held_twice.get(&qn("D")),
            Some(&HeldTwice {
                base: qn("A"),
                unseen: Some(unnamed_at("D")),
            })
        );
        assert_eq!(held_twice.get(&qn("Plain")), None);
    }

    /// A typedef hides nothing, so a class deriving through one from a class
    /// without a virtual base holds none twice.
    #[test]
    fn virtual_bases_held_twice_are_not_behind_a_typedef() {
        let g = graph(vec![
            ("V", Vec::new()),
            ("A", vec![virtually(base("V"))]),
            ("Empty", Vec::new()),
            ("D", vec![through("Alias", base("Empty"))]),
        ]);
        let held_twice = g.virtual_bases_held_twice();
        assert!(!held_twice.contains_key(&qn("D")));
    }

    /// An instantiation of a class template without bases leads to no other
    /// class, unlike one of a template with bases. One inherited virtually may
    /// be held twice itself.
    #[test]
    fn virtual_bases_held_twice_are_not_behind_an_instantiation_without_bases() {
        let held_twice = |template_has_bases, is_virtual| {
            let mut g = graph_with_unnamed(
                vec![
                    ("V", Vec::new()),
                    ("A", vec![virtually(base("V"))]),
                    ("D", Vec::new()),
                    ("M", vec![base("A"), base("D")]),
                ],
                &["D"],
            );
            if let Some(node) = g.classes.get_mut(&qn("D")) {
                let edge = InstantiationBase {
                    is_virtual,
                    ..instantiation(Some("W"), InstantiationKind::Implicit)
                };
                node.unnamed = UnnamedBases {
                    instantiations: vec![InstantiationEdge {
                        base: edge,
                        template_has_bases,
                    }],
                    any_other: false,
                    count: 1,
                    any_virtual: is_virtual,
                };
            }
            let held_twice = g.virtual_bases_held_twice();
            ["D", "M"].map(|class| held_twice.contains_key(&qn(class)))
        };
        assert_eq!(held_twice(false, false), [false, false]);
        assert_eq!(held_twice(true, false), [true, true]);
        assert_eq!(held_twice(false, true), [true, true]);
    }

    #[test]
    fn with_unnamed_base_in_ancestry_keeps_the_graph_order() {
        let g = graph_with_unnamed(
            vec![
                ("U1", Vec::new()),
                ("B", vec![base("U1")]),
                ("U2", Vec::new()),
                ("D", vec![base("U2"), base("B")]),
                ("Other", Vec::new()),
            ],
            &["U1", "U2", "D", "Other"],
        );
        assert_eq!(
            names(g.with_unnamed_base_in_ancestry(&qn("D"))),
            ["U1", "U2", "D"]
        );
        assert_eq!(names(g.with_unnamed_base_in_ancestry(&qn("B"))), ["U1"]);
    }

    /// Lookup of a name the classes in `declaring` declare.
    fn look_up(g: &ClassGraph, class: &str, declaring: &[&str]) -> MemberLookup {
        g.look_up_member(&qn(class), |found| {
            declaring.iter().any(|declarer| *found == qn(declarer))
        })
    }

    #[test]
    fn look_up_finds_the_nearest_declaration() {
        let g = graph(vec![
            ("A", Vec::new()),
            ("B", vec![base("A")]),
            ("C", vec![base("B")]),
        ]);
        assert_eq!(look_up(&g, "C", &["A"]), MemberLookup::Found(qn("A")));
        // B's declaration hides A's.
        assert_eq!(look_up(&g, "C", &["A", "B"]), MemberLookup::Found(qn("B")));
        assert_eq!(look_up(&g, "C", &["C", "A"]), MemberLookup::Found(qn("C")));
        assert_eq!(look_up(&g, "C", &[]), MemberLookup::Nothing);
        // A class outside the graph declares what it is said to, and what it
        // inherits is not known.
        assert_eq!(look_up(&g, "X", &["X"]), MemberLookup::Found(qn("X")));
        assert_eq!(
            look_up(&g, "X", &["A"]),
            MemberLookup::Unknown(no_class("X"))
        );
    }

    #[test]
    fn look_up_through_two_bases() {
        let g = graph(vec![
            ("A", Vec::new()),
            ("L", vec![base("A")]),
            ("R", vec![base("A")]),
            ("D", vec![base("L"), base("R")]),
        ]);
        // One class, in a subobject on each path.
        assert_eq!(
            look_up(&g, "D", &["A"]),
            MemberLookup::Ambiguous(Ambiguity::Subobjects(qn("A")))
        );
        assert_eq!(
            look_up(&g, "D", &["L", "R"]),
            MemberLookup::Ambiguous(Ambiguity::Classes)
        );
        assert_eq!(look_up(&g, "D", &["L"]), MemberLookup::Found(qn("L")));
        // L hides A on one path, and A is still found on the other.
        assert_eq!(
            look_up(&g, "D", &["L", "A"]),
            MemberLookup::Ambiguous(Ambiguity::Classes)
        );
    }

    /// Two bases sharing a virtual `Top`.
    fn virtual_diamond(also: Vec<(&str, Vec<BaseEdge>)>) -> ClassGraph {
        let mut classes = vec![
            ("Top", Vec::new()),
            ("L", vec![virtually(base("Top"))]),
            ("R", vec![virtually(base("Top"))]),
            ("D", vec![base("L"), base("R")]),
        ];
        classes.extend(also);
        graph(classes)
    }

    #[test]
    fn a_declaration_dominates_the_one_in_its_shared_virtual_base() {
        let g = virtual_diamond(vec![
            ("L2", vec![base("L")]),
            ("R2", vec![base("R")]),
            ("D2", vec![base("R2"), base("L2")]),
        ]);
        assert_eq!(look_up(&g, "D", &["Top"]), MemberLookup::Found(qn("Top")));
        assert_eq!(
            look_up(&g, "D", &["Top", "L"]),
            MemberLookup::Found(qn("L"))
        );
        assert_eq!(
            look_up(&g, "D2", &["Top", "L"]),
            MemberLookup::Found(qn("L"))
        );
        assert_eq!(
            look_up(&g, "D2", &["Top", "L", "L2"]),
            MemberLookup::Found(qn("L2"))
        );
        // Neither side's own declaration hides the other's.
        assert_eq!(
            look_up(&g, "D", &["Top", "L", "R"]),
            MemberLookup::Ambiguous(Ambiguity::Classes)
        );
    }

    #[test]
    fn a_declaration_dominates_two_a_base_beside_it_finds_ambiguous() {
        let sides = || vec![virtually(base("L")), virtually(base("R"))];
        let g = graph(vec![
            ("L", Vec::new()),
            ("R", Vec::new()),
            ("Settles", sides()),
            ("Leaves", sides()),
            ("D", vec![base("Leaves"), base("Settles")]),
        ]);
        assert_eq!(
            look_up(&g, "Leaves", &["L", "R"]),
            MemberLookup::Ambiguous(Ambiguity::Classes)
        );
        assert_eq!(
            look_up(&g, "D", &["L", "R", "Settles"]),
            MemberLookup::Found(qn("Settles"))
        );
    }

    #[test]
    fn a_base_held_apart_is_not_dominated() {
        let g = virtual_diamond(vec![
            ("Own", vec![base("Top")]),
            ("Both", vec![base("L"), base("Own")]),
        ]);
        assert_eq!(
            look_up(&g, "Both", &["Top", "L"]),
            MemberLookup::Ambiguous(Ambiguity::Classes)
        );
    }

    #[test]
    fn what_is_unseen_may_settle_an_ambiguity_between_virtual_bases() {
        let g = graph_with_unnamed(
            vec![
                ("Top", Vec::new()),
                ("V", vec![virtually(base("Top"))]),
                ("U", Vec::new()),
                ("W", Vec::new()),
                ("D", vec![base("U"), base("V")]),
                ("E", vec![virtually(base("U")), virtually(base("W"))]),
                (
                    "F",
                    vec![virtually(base("Top")), virtually(base("W")), base("U")],
                ),
            ],
            &["U"],
        );
        // `U` may derive from `Top` as well, or from `W`.
        assert_eq!(
            look_up(&g, "D", &["U", "Top"]),
            MemberLookup::Unknown(unnamed_at("U"))
        );
        assert_eq!(
            look_up(&g, "E", &["U", "W"]),
            MemberLookup::Unknown(unnamed_at("U"))
        );
        // Behind `U` may be a class which derives virtually from both.
        assert_eq!(
            look_up(&g, "F", &["Top", "W"]),
            MemberLookup::Unknown(unnamed_at("U"))
        );
        // `V` is a base `D` alone names.
        assert_eq!(
            look_up(&g, "D", &["U", "V"]),
            MemberLookup::Ambiguous(Ambiguity::Classes)
        );
    }

    #[test]
    fn look_up_past_an_unnamed_base_is_unknown() {
        let g = graph_with_unnamed(
            vec![
                ("A", Vec::new()),
                ("B", vec![base("A")]),
                ("C", vec![base("B")]),
            ],
            &["B"],
        );
        assert_eq!(
            look_up(&g, "C", &["A"]),
            MemberLookup::Unknown(unnamed_at("B"))
        );
        assert_eq!(
            look_up(&g, "C", &[]),
            MemberLookup::Unknown(unnamed_at("B"))
        );
        assert_eq!(look_up(&g, "C", &["B"]), MemberLookup::Found(qn("B")));
    }

    #[test]
    fn look_up_past_a_base_outside_the_graph_is_unknown() {
        let g = graph(vec![
            ("A", Vec::new()),
            ("D", vec![base("A"), base("Blocked")]),
        ]);
        assert_eq!(
            look_up(&g, "D", &["A"]),
            MemberLookup::Unknown(no_class("Blocked"))
        );
        assert_eq!(look_up(&g, "D", &["D"]), MemberLookup::Found(qn("D")));
    }

    #[test]
    fn two_declarations_are_ambiguous_whatever_is_unseen() {
        // Neither is a virtual base, so nothing behind `Blocked` can hide one.
        for order in [["L", "Blocked", "R"], ["L", "R", "Blocked"]] {
            let g = graph(vec![
                ("L", Vec::new()),
                ("R", Vec::new()),
                ("D", order.into_iter().map(base).collect()),
            ]);
            assert_eq!(
                look_up(&g, "D", &["L", "R"]),
                MemberLookup::Ambiguous(Ambiguity::Classes)
            );
        }
    }

    #[test]
    fn look_up_on_a_reported_cycle_ends() {
        let g = graph(vec![("A", vec![base("B")]), ("B", vec![base("A")])]);
        assert_eq!(
            look_up(&g, "A", &[]),
            MemberLookup::Unknown(Unseen::new(qn("B"), UnseenWhy::Cycle))
        );
    }

    #[test]
    fn an_unseen_class_is_described_from_the_class_a_note_is_on() {
        assert_eq!(
            unnamed_at("D").describe_from(&qn("D")),
            "this class has a base bindgen does not name, such as a class template \
             instantiation"
        );
        assert_eq!(
            unnamed_at("B").describe_from(&qn("D")),
            "the bases of this class reach `B`, which has a base bindgen does not name, such \
             as a class template instantiation"
        );
    }

    #[test]
    fn each_unseen_class_is_described_by_why() {
        assert_eq!(
            no_class("B").describe(),
            "`B`, which autocxx has no class for"
        );
        assert_eq!(
            unnamed_at("D").describe(),
            "`D`, which has a base bindgen does not name, such as a class template \
             instantiation"
        );
    }

    #[test]
    fn a_reported_cycle_ends() {
        let g = graph(vec![("A", vec![base("B")]), ("B", vec![base("A")])]);
        assert_eq!(reaches(&g, "A", "X"), Answer::No);
        assert_eq!(reaches(&g, "A", "A"), Answer::Yes);
    }

    fn instantiation(template: Option<&str>, kind: InstantiationKind) -> InstantiationBase {
        InstantiationBase {
            rendered: None,
            spelling: template
                .map(|template| SpecializationSpelling::new(&format!("{template}<int>"))),
            template: template.map(qn),
            kind,
            is_public: true,
            is_virtual: false,
        }
    }

    /// The report of a class whose only bases are `instantiations`.
    fn instantiation_report(
        instantiations: Vec<InstantiationBase>,
        any_other: bool,
    ) -> BaseClasses {
        BaseClasses {
            any_unnamed: true,
            count: instantiations.len() + usize::from(any_other),
            instantiations,
            any_unnamed_other: any_other,
            ..BaseClasses::default()
        }
    }

    /// The graph of one class `D` with the unnamed bases `unnamed`.
    fn graph_with_instantiations(unnamed: UnnamedBases) -> ClassGraph {
        let node = ClassNode {
            has_unnamed_base: true,
            unnamed,
            ..ClassNode::default()
        };
        ClassGraph {
            classes: std::iter::once((qn("D"), node)).collect(),
        }
    }

    #[test]
    fn instantiation_bases_keep_the_reported_order_and_template_facts() {
        let with_bases = BaseClasses {
            named: vec![BaseClass {
                name: qn("B"),
                is_virtual: false,
                is_public: true,
            }],
            count: 1,
            ..BaseClasses::default()
        };
        let report = instantiation_report(
            vec![
                instantiation(Some("Plain"), InstantiationKind::Implicit),
                instantiation(Some("Derived"), InstantiationKind::Implicit),
                instantiation(Some("Plain"), InstantiationKind::Explicit),
                instantiation(None, InstantiationKind::Implicit),
            ],
            true,
        );
        let unnamed = UnnamedBases::from_report(Some(&report), |template| {
            (*template == qn("Derived")).then_some(&with_bases)
        });
        let g = graph_with_instantiations(unnamed);
        let edges = g.instantiation_bases(&qn("D"));
        let spellings: Vec<Option<&str>> = edges
            .iter()
            .map(|edge| {
                edge.base()
                    .spelling
                    .as_ref()
                    .map(SpecializationSpelling::as_str)
            })
            .collect();
        assert_eq!(
            spellings,
            [
                Some("Plain<int>"),
                Some("Derived<int>"),
                Some("Plain<int>"),
                None
            ]
        );
        let no_bases: Vec<bool> = edges
            .iter()
            .map(InstantiationEdge::holds_no_bases)
            .collect();
        // Only an instantiation of the primary template of a known template
        // which has no bases of its own is known to have none.
        assert_eq!(no_bases, [true, false, false, false]);
        assert!(g.has_other_unnamed_base(&qn("D")));
    }

    #[test]
    fn a_class_without_a_report_has_no_instantiation_bases() {
        let g = graph_with_instantiations(UnnamedBases::from_report(None, |_| None));
        assert!(g.instantiation_bases(&qn("D")).is_empty());
        assert!(!g.has_other_unnamed_base(&qn("D")));
        assert!(g.instantiation_bases(&qn("X")).is_empty());
        assert!(!g.has_other_unnamed_base(&qn("X")));
        let report = instantiation_report(Vec::new(), false);
        let g = graph_with_instantiations(UnnamedBases::from_report(Some(&report), |_| None));
        assert!(!g.has_other_unnamed_base(&qn("D")));
    }

    /// The bases `edges` gives `class`, in order.
    fn edges_of<'a>(
        edges: &'a [(QualifiedName, QualifiedName)],
        class: &QualifiedName,
    ) -> Vec<&'a QualifiedName> {
        edges
            .iter()
            .filter(|(derived, _)| derived == class)
            .map(|(_, base)| base)
            .collect()
    }

    #[test]
    fn walk_up_with_keeps_what_the_first_path_knows() {
        // D: private L, public R; L and R: public A.
        let edges = [
            (qn("D"), qn("L")),
            (qn("D"), qn("R")),
            (qn("L"), qn("A")),
            (qn("R"), qn("A")),
        ];
        let start = qn("D");
        let mut found = Vec::new();
        let answer = ClassGraph::walk_up_with(
            (&start, true),
            |(class, _)| *class,
            |(class, public)| {
                edges_of(&edges, class)
                    .into_iter()
                    .map(|base| (base, *public && !(**class == qn("D") && *base == qn("L"))))
                    .collect::<Vec<_>>()
            },
            |(class, public)| {
                found.push((class.to_cpp_name(), public));
                ControlFlow::<()>::Continue(())
            },
        );
        assert_eq!(answer, None);
        // Depth first, last base first: A is first reached through R.
        assert_eq!(
            found,
            [
                ("D".to_string(), true),
                ("R".to_string(), true),
                ("A".to_string(), true),
                ("L".to_string(), false),
            ]
        );
    }

    #[test]
    fn walk_up_with_stops_at_the_first_answer() {
        let edges = [(qn("D"), qn("L")), (qn("D"), qn("R")), (qn("R"), qn("A"))];
        let start = qn("D");
        let mut visited = Vec::new();
        let answer = ClassGraph::walk_up_with(
            &start,
            |class| *class,
            |class| edges_of(&edges, class),
            |class| {
                visited.push(class.to_cpp_name());
                if *class == qn("R") {
                    ControlFlow::Break("found")
                } else {
                    ControlFlow::Continue(())
                }
            },
        );
        assert_eq!(answer, Some("found"));
        assert_eq!(visited, ["D", "R"]);
    }

    /// Each step [`ClassGraph::walk_paths`] takes over `edges` from `start`,
    /// `+` entering and `-` leaving, with the path.
    fn path_steps(edges: &[(QualifiedName, QualifiedName)], start: &str) -> Vec<String> {
        let start = qn(start);
        let mut steps = Vec::new();
        ClassGraph::walk_paths(
            &start,
            |class| edges_of(edges, class),
            |base| *base,
            |_| true,
            |step, class, path| {
                let sign = if step == PathStep::Enter { '+' } else { '-' };
                let path = names(path.iter().copied()).join(",");
                steps.push(format!("{sign}{}[{path}]", class.to_cpp_name()));
            },
        );
        steps
    }

    #[test]
    fn walk_paths_lists_each_path_and_ends_on_a_cycle() {
        let edges = [
            (qn("D"), qn("L")),
            (qn("D"), qn("R")),
            (qn("L"), qn("A")),
            (qn("R"), qn("A")),
            (qn("A"), qn("D")),
            (qn("A"), qn("R")),
        ];
        assert_eq!(
            path_steps(&edges, "D"),
            [
                "+D[]",
                "+L[L]",
                "+A[L,A]",
                "+R[L,A,R]",
                "-R[L,A,R]",
                "-A[L,A]",
                "-L[L]",
                "+R[R]",
                "+A[R,A]",
                "-A[R,A]",
                "-R[R]",
                "-D[]",
            ]
        );
    }

    #[test]
    fn walk_paths_asks_admit_only_of_a_base_off_the_path() {
        // A: B; B: A, C. The edge back to A is refused before `admit` sees it.
        let edges = [(qn("A"), qn("B")), (qn("B"), qn("A")), (qn("B"), qn("C"))];
        let start = qn("A");
        let mut asked = Vec::new();
        ClassGraph::walk_paths(
            &start,
            |class| edges_of(&edges, class),
            |base| *base,
            |base| {
                asked.push(base.to_cpp_name());
                true
            },
            |_, _, _| {},
        );
        assert_eq!(asked, ["B", "C"]);
    }

    #[test]
    fn walk_paths_keeps_only_the_path_it_is_on() {
        // A diamond of 18 levels: every class of a level derives from both
        // of the level below, so there are 2^20 - 1 paths up from D.
        const LEVELS: usize = 18;
        let mut edges = Vec::new();
        for level in 1..=LEVELS {
            for derived in ["A", "B"] {
                for base in ["A", "B"] {
                    edges.push((
                        qn(&format!("{derived}{level}")),
                        qn(&format!("{base}{}", level - 1)),
                    ));
                }
            }
        }
        edges.push((qn("D"), qn(&format!("A{LEVELS}"))));
        edges.push((qn("D"), qn(&format!("B{LEVELS}"))));
        let bases: HashMap<QualifiedName, Vec<&QualifiedName>> =
            edges
                .iter()
                .fold(HashMap::new(), |mut bases, (derived, base)| {
                    bases.entry(derived.clone()).or_default().push(base);
                    bases
                });
        let start = qn("D");
        let (mut entered, mut left, mut longest) = (0usize, 0usize, 0usize);
        // The walk hands each path over borrowed and returns nothing, so all
        // it holds at once is the path and an iterator per class on it.
        ClassGraph::walk_paths(
            &start,
            |class| bases.get(class).into_iter().flatten().copied(),
            |base| *base,
            |_| true,
            |step, _, path| {
                longest = longest.max(path.len());
                if step == PathStep::Enter {
                    entered += 1;
                } else {
                    left += 1;
                }
            },
        );
        assert_eq!(entered, (1 << (LEVELS + 2)) - 1);
        assert_eq!(left, entered);
        assert_eq!(longest, LEVELS + 1);
    }

    /// A node with `bases` and the instantiations of `templates`, opaque
    /// where `opaque` says so.
    fn node(bases: Vec<BaseEdge>, templates: &[&str], opaque: bool) -> ClassNode {
        let instantiations = templates
            .iter()
            .map(|template| InstantiationEdge {
                base: instantiation(Some(template), InstantiationKind::Implicit),
                template_has_bases: false,
            })
            .collect::<Vec<_>>();
        ClassNode {
            reported_order: (0..bases.len()).collect(),
            bases,
            has_unnamed_base: !instantiations.is_empty(),
            unnamed: UnnamedBases {
                instantiations,
                any_other: false,
                ..UnnamedBases::default()
            },
            opaque,
            unbound: false,
        }
    }

    /// What [`ClassGraph::base_subobjects`] finds, sorted: each class by
    /// name, each instantiation by its spelling and each unseen base as `?`.
    fn held(g: &ClassGraph, class: &str) -> Vec<String> {
        let class = qn(class);
        let mut found = Vec::new();
        g.base_subobjects(&class, |held| {
            found.push(match held {
                Held::Class(class) => class.to_cpp_name(),
                Held::Instantiation(edge) => edge
                    .base()
                    .spelling
                    .as_ref()
                    .map(|spelling| spelling.as_str().to_owned())
                    .unwrap_or_default(),
                Held::Unseen => "?".to_string(),
            });
        });
        found.sort();
        found
    }

    fn graph_of(nodes: Vec<(&str, ClassNode)>) -> ClassGraph {
        ClassGraph {
            classes: nodes
                .into_iter()
                .map(|(class, node)| (qn(class), node))
                .collect(),
        }
    }

    #[test]
    fn base_subobjects_follow_every_path_of_any_access() {
        let g = graph_of(vec![
            ("A", node(Vec::new(), &["S"], false)),
            ("L", node(vec![base("A")], &[], false)),
            ("R", node(vec![publicly(base("A"))], &["T"], false)),
            ("D", node(vec![base("L"), base("R")], &["U"], false)),
        ]);
        assert_eq!(
            held(&g, "D"),
            ["A", "A", "L", "R", "S<int>", "S<int>", "T<int>", "U<int>"]
        );
    }

    #[test]
    fn a_class_inherited_virtually_is_held_once() {
        let g = graph_of(vec![
            ("A", node(Vec::new(), &["S"], false)),
            ("L", node(vec![virtually(base("A"))], &[], false)),
            ("R", node(vec![virtually(base("A"))], &[], false)),
            ("N", node(vec![base("A")], &[], false)),
            ("D", node(vec![base("L"), base("R"), base("N")], &[], false)),
        ]);
        // The virtual A once, and N's own.
        assert_eq!(held(&g, "D"), ["A", "A", "L", "N", "R", "S<int>", "S<int>"]);
    }

    #[test]
    fn an_instantiation_inherited_virtually_is_listed_for_each_path() {
        let mut shared = node(Vec::new(), &["S"], false);
        for edge in &mut shared.unnamed.instantiations {
            edge.base.is_virtual = true;
        }
        let g = graph_of(vec![
            ("L", shared.clone()),
            ("R", shared),
            ("D", node(vec![base("L"), base("R")], &[], false)),
        ]);
        assert_eq!(held(&g, "D"), ["L", "R", "S<int>", "S<int>"]);
    }

    #[test]
    fn bases_it_cannot_see_into_are_unseen() {
        let mut other = node(Vec::new(), &[], false);
        other.unnamed.any_other = true;
        let g = graph_of(vec![
            ("Hidden", node(Vec::new(), &["S"], false)),
            ("O", node(vec![base("Hidden")], &["T"], true)),
            ("X", other),
            (
                "D",
                node(vec![base("O"), base("X"), base("Elsewhere")], &[], true),
            ),
        ]);
        // D's own bases are read, opaque or not; O's are not, nor is
        // anything above a name outside the graph.
        assert_eq!(held(&g, "D"), ["?", "?", "?", "X"]);
        assert!(held(&g, "Elsewhere").is_empty());
    }

    #[test]
    fn base_subobjects_end_on_a_reported_cycle() {
        let g = graph_of(vec![
            ("A", node(vec![base("B")], &["S"], false)),
            ("B", node(vec![base("A")], &[], false)),
        ]);
        assert_eq!(held(&g, "A"), ["B", "S<int>"]);
    }

    #[test]
    fn a_cycle_closing_virtual_edge_leaves_the_base_unshared() {
        // A malformed report: A: virtual B; B: A, S<int>; D: A, B.
        let g = graph_of(vec![
            ("A", node(vec![virtually(base("B"))], &[], false)),
            ("B", node(vec![base("A")], &["S"], false)),
            ("D", node(vec![base("A"), base("B")], &[], false)),
        ]);
        // The edge back to B on the path D, B, A is refused as a cycle
        // before it can claim the virtual B.
        assert_eq!(held(&g, "D"), ["A", "A", "B", "B", "S<int>", "S<int>"]);
    }

    #[test]
    fn subobjects_follow_the_bases_in_the_order_bindgen_reported_them() {
        // Reported: D: virtual A, B; A: B; B: virtual A, S<int>. D's B has a
        // field, so the POD analysis lists it first.
        let mut d = node(vec![base("B"), virtually(base("A"))], &[], false);
        d.reported_order = vec![1, 0];
        let g = graph_of(vec![
            ("A", node(vec![base("B")], &[], false)),
            ("B", node(vec![virtually(base("A"))], &["S"], false)),
            ("D", d),
        ]);
        // A first claims the virtual A, so B is reached twice.
        assert_eq!(held(&g, "D"), ["A", "B", "B", "S<int>", "S<int>"]);
    }

    #[test]
    fn base_subobjects_come_in_the_order_of_the_walk_they_replace() {
        // Reported: D: L, R, T<int>; L: S<int>; R: S<int>. The POD analysis
        // lists R first. Each class comes as the walk reaches it, bases in
        // bindgen's order, and a class's instantiations after its named bases,
        // so the first S<int> is L's.
        let mut d = node(vec![base("R"), base("L")], &["T"], false);
        d.reported_order = vec![1, 0];
        let g = graph_of(vec![
            ("L", node(Vec::new(), &["S"], false)),
            ("R", node(Vec::new(), &["S"], false)),
            ("D", d),
        ]);
        let class = qn("D");
        let mut found = Vec::new();
        g.base_subobjects(&class, |held| {
            found.push(match held {
                Held::Class(class) => class.to_cpp_name(),
                Held::Instantiation(edge) => {
                    format!(
                        "{:?}",
                        edge.base()
                            .template
                            .as_ref()
                            .map(QualifiedName::to_cpp_name)
                    )
                }
                Held::Unseen => "?".to_string(),
            });
        });
        assert_eq!(
            found,
            ["L", "Some(\"S\")", "R", "Some(\"S\")", "Some(\"T\")"]
        );
    }

    /// A base bindgen reported under `name`.
    fn reported_base(name: &str, is_virtual: bool, is_public: bool) -> BaseClass {
        BaseClass {
            name: qn(name),
            is_virtual,
            is_public,
        }
    }

    /// The graph [`ClassGraph::from_reports`] builds from `reports`.
    fn graph_from_reports(reports: &[(QualifiedName, BaseClasses)]) -> ClassGraph {
        ClassGraph::from_reports(
            reports.iter().map(|(class, report)| (class, report)),
            |template| {
                reports
                    .iter()
                    .find(|(class, _)| class == template)
                    .map(|(_, report)| report)
            },
        )
    }

    #[test]
    fn a_graph_from_reports_has_every_reported_class_in_order() {
        let reports = [
            (
                qn("D"),
                BaseClasses {
                    named: vec![reported_base("B", false, true)],
                    count: 1,
                    ..BaseClasses::default()
                },
            ),
            (qn("Empty"), BaseClasses::default()),
            (qn("U"), instantiation_report(Vec::new(), true)),
        ];
        let g = graph_from_reports(&reports);
        let classes: Vec<_> = g.classes().map(QualifiedName::to_cpp_name).collect();
        assert_eq!(classes, ["D", "Empty", "U"]);
        assert!(g.has_bases(&qn("D")));
        assert!(g.has_bases(&qn("U")));
        // A report with no base in it says the class has none.
        assert!(!g.has_bases(&qn("Empty")));
        assert!(!g.has_bases(&qn("B")));
        assert!(g.has_unnamed_base(&qn("U")));
        assert!(g.has_other_unnamed_base(&qn("U")));
        assert!(!g.has_unnamed_base(&qn("D")));
    }

    #[test]
    fn a_graph_from_reports_counts_every_direct_base() {
        let reports = [(
            qn("D"),
            BaseClasses {
                named: vec![
                    reported_base("A", false, true),
                    reported_base("B", false, false),
                ],
                any_unnamed: true,
                count: 4,
                instantiations: vec![instantiation(Some("S"), InstantiationKind::Implicit)],
                any_unnamed_other: true,
                ..BaseClasses::default()
            },
        )];
        let g = graph_from_reports(&reports);
        assert_eq!(g.direct_base_count(&qn("D")), 4);
        assert_eq!(g.direct_base_count(&qn("Elsewhere")), 0);
        assert_eq!(g.instantiation_bases(&qn("D")).len(), 1);
        let public: Vec<_> = g.public_bases(&qn("D")).collect();
        assert_eq!(public, [&qn("A")]);
    }

    #[test]
    fn a_graph_from_reports_sees_a_virtual_base_named_or_not() {
        let named = BaseClasses {
            named: vec![
                reported_base("A", false, true),
                reported_base("V", true, true),
            ],
            count: 2,
            ..BaseClasses::default()
        };
        let mut instantiation_virtual = instantiation(Some("S"), InstantiationKind::Implicit);
        instantiation_virtual.is_virtual = true;
        let unnamed = BaseClasses {
            any_unnamed: true,
            any_unnamed_virtual: true,
            ..instantiation_report(vec![instantiation_virtual], false)
        };
        let other = BaseClasses {
            any_unnamed: true,
            any_unnamed_virtual: true,
            count: 1,
            any_unnamed_other: true,
            ..BaseClasses::default()
        };
        let plain = BaseClasses {
            named: vec![reported_base("A", false, true)],
            any_unnamed: true,
            count: 2,
            any_unnamed_other: true,
            ..BaseClasses::default()
        };
        let reports = [
            (qn("Named"), named),
            (qn("Instantiation"), unnamed),
            (qn("Other"), other),
            (qn("Plain"), plain),
        ];
        let g = graph_from_reports(&reports);
        assert!(g.inherits_virtually(&qn("Named")));
        assert!(g.inherits_virtually(&qn("Instantiation")));
        assert!(g.inherits_virtually(&qn("Other")));
        assert!(!g.inherits_virtually(&qn("Plain")));
        assert!(!g.inherits_virtually(&qn("Elsewhere")));
    }

    /// The bases kept as bindgen reported them, where the graph the POD
    /// analysis feeds drops a base naming the class itself, keeps one edge
    /// per name, resolves typedefs and marks the castable ones.
    #[test]
    fn a_graph_from_reports_keeps_the_bases_as_reported() {
        let reports = [(
            qn("D"),
            BaseClasses {
                named: vec![
                    reported_base("Alias", false, true),
                    reported_base("D", false, true),
                    reported_base("Alias", false, true),
                ],
                count: 3,
                ..BaseClasses::default()
            },
        )];
        let g = graph_from_reports(&reports);
        let bases: Vec<_> = g.bases(&qn("D")).collect();
        assert_eq!(bases, [&qn("Alias"), &qn("D"), &qn("Alias")]);
        assert_eq!(g.direct_base_count(&qn("D")), 3);
        assert_eq!(g.castable_bases(&qn("D")).count(), 0);
        // `Alias` is no class of the graph, so it is unseen; the base naming
        // the class itself closes a cycle, which the walk does not follow.
        assert_eq!(held(&g, "D"), ["?", "?"]);
    }

    /// As [`graph`], where autocxx binds no class in `unbound`.
    fn graph_with_unbound(classes: Vec<(&str, Vec<BaseEdge>)>, unbound: &[&str]) -> ClassGraph {
        let mut g = graph(classes);
        for (class, node) in &mut g.classes {
            node.unbound = unbound.contains(&class.to_cpp_name().as_str());
            node.reported_order = (0..node.bases.len()).collect();
        }
        g
    }

    fn unbound_at(class: &str) -> Unseen {
        Unseen::new(qn(class), UnseenWhy::Unbound)
    }

    #[test]
    fn an_unbound_class_keeps_the_ancestry_whole() {
        let g = graph_with_unbound(
            vec![
                ("A", Vec::new()),
                ("B", vec![base("A")]),
                ("D", vec![base("B")]),
            ],
            &["B"],
        );
        assert_eq!(reaches(&g, "D", "A"), Answer::Yes);
        assert_eq!(g.derives_from(&qn("D"), &qn("A")), Answer::Yes);
        assert_eq!(
            subobjects(&g, "D", "A", Inheritance::Any).exactly_one(),
            Answer::Yes
        );
        assert!(g.binds(&qn("D")));
        assert!(!g.binds(&qn("B")));
        assert!(!g.binds(&qn("Elsewhere")));
    }

    #[test]
    fn what_an_unbound_class_declares_is_unknown() {
        let g = graph_with_unbound(
            vec![
                ("A", Vec::new()),
                ("B", vec![base("A")]),
                ("D", vec![base("B")]),
            ],
            &["B"],
        );
        assert_eq!(
            look_up(&g, "D", &["A"]),
            MemberLookup::Unknown(unbound_at("B"))
        );
        assert_eq!(look_up(&g, "D", &["D"]), MemberLookup::Found(qn("D")));
        let d = qn("D");
        let ancestors = g.self_and_ancestors(&d);
        assert_eq!(ancestors.unseen, Some(unbound_at("B")));
        assert_eq!(names(ancestors.classes.into_iter()), ["D", "B"]);
        let mut held = Vec::new();
        g.base_subobjects(&d, |found| held.push(matches!(found, Held::Unseen)));
        assert_eq!(held, [true]);
    }

    #[test]
    fn nothing_is_looked_up_past_an_unbound_class_with_an_unnamed_base() {
        let mut g = graph_with_unbound(
            vec![
                ("A", Vec::new()),
                ("B", vec![base("A")]),
                ("D", vec![base("B")]),
            ],
            &["B"],
        );
        if let Some(node) = g.classes.get_mut(&qn("B")) {
            node.has_unnamed_base = true;
        }
        assert_eq!(
            look_up(&g, "D", &["A"]),
            MemberLookup::Unknown(unnamed_at("B"))
        );
    }

    #[test]
    fn the_unbound_ancestry_stops_at_bound_classes() {
        let reports = [
            (
                qn("D"),
                BaseClasses {
                    named: vec![reported_base("B", false, true)],
                    count: 1,
                    ..BaseClasses::default()
                },
            ),
            (
                qn("B"),
                BaseClasses {
                    named: vec![reported_base("A", false, true)],
                    count: 1,
                    ..BaseClasses::default()
                },
            ),
            (
                qn("A"),
                BaseClasses {
                    named: vec![reported_base("Top", false, true)],
                    count: 1,
                    ..BaseClasses::default()
                },
            ),
        ];
        let g = graph_from_reports(&reports);
        let bound = [qn("D"), qn("A")];
        let found = g.unbound_ancestry(&qn("D"), |class| bound.contains(class));
        let found: Vec<_> = found
            .classes
            .iter()
            .map(|(class, _)| class.to_cpp_name())
            .collect();
        assert_eq!(found, ["B"]);
        let none = g.unbound_ancestry(&qn("A"), |class| bound.contains(class));
        assert!(none.classes.is_empty());
    }

    #[test]
    fn the_unbound_ancestry_follows_typedefs() {
        let reported = |base: &str| BaseClasses {
            named: vec![reported_base(base, false, true)],
            count: 1,
            ..BaseClasses::default()
        };
        let reports = [(qn("D"), reported("BT")), (qn("B"), reported("A"))];
        let targets = std::iter::once((qn("BT"), qn("B"))).collect();
        let g = graph_from_reports(&reports).resolved(&targets);
        let found = g.unbound_ancestry(&qn("D"), |class| *class == qn("D"));
        assert_eq!(found.typedefs, [(qn("BT"), qn("B"))]);
        assert_eq!(names(found.classes.iter().map(|(class, _)| class)), ["B"]);
    }

    #[test]
    fn each_unbound_class_is_described() {
        assert_eq!(
            unbound_at("B").describe(),
            "`B`, which autocxx does not bind, as for a class a `block!` directive names, so \
             that it does not know what the class declares"
        );
    }

    /// What [`ClassGraph::reported_member_in_ancestry`] answers for `D`,
    /// where the classes in `declaring` declare the member.
    fn reported_member(reports: &[(QualifiedName, BaseClasses)], declaring: &[&str]) -> Answer {
        graph_from_reports(reports).reported_member_in_ancestry(&qn("D"), |class| {
            declaring.iter().any(|declarer| *class == qn(declarer))
        })
    }

    #[test]
    fn a_member_of_an_instantiations_template_is_in_the_ancestry() {
        let reports = [(
            qn("D"),
            instantiation_report(
                vec![instantiation(Some("T1"), InstantiationKind::Implicit)],
                false,
            ),
        )];
        assert_eq!(reported_member(&reports, &["T1"]), Answer::Yes);
        assert_eq!(reported_member(&reports, &[]), Answer::No);
    }

    #[test]
    fn a_member_behind_what_autocxx_does_not_see_is_unknown() {
        let with_bases = BaseClasses {
            named: vec![reported_base("Top", false, true)],
            count: 1,
            ..BaseClasses::default()
        };
        let through_template = [
            (
                qn("D"),
                instantiation_report(
                    vec![instantiation(Some("W"), InstantiationKind::Implicit)],
                    false,
                ),
            ),
            (qn("W"), with_bases),
        ];
        assert_eq!(
            reported_member(&through_template, &[]),
            Answer::Unknown(unnamed_at("D"))
        );
        assert_eq!(reported_member(&through_template, &["W"]), Answer::Yes);
        let other = [(qn("D"), instantiation_report(Vec::new(), true))];
        assert_eq!(
            reported_member(&other, &[]),
            Answer::Unknown(unnamed_at("D"))
        );
    }

    #[test]
    fn a_member_of_a_named_base_is_in_the_ancestry() {
        let reports = [
            (
                qn("D"),
                BaseClasses {
                    named: vec![reported_base("B", false, true)],
                    count: 1,
                    ..BaseClasses::default()
                },
            ),
            (
                qn("B"),
                BaseClasses {
                    named: vec![reported_base("A", false, true)],
                    count: 1,
                    ..BaseClasses::default()
                },
            ),
        ];
        assert_eq!(reported_member(&reports, &["A"]), Answer::Yes);
        assert_eq!(reported_member(&reports, &["Elsewhere"]), Answer::No);
    }
}
