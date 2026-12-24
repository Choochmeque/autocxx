// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Which classes derive from which: the bases the POD analysis found for each
//! class, read once and asked through one set of queries.

use indexmap::map::IndexMap as HashMap;
use std::collections::HashSet;

use crate::types::QualifiedName;

use super::{
    analysis::{
        fun::{PodAndConstructorAnalysis, PodAndDepAnalysis},
        pod::PodAnalysis,
        tdef::{resolve_typedefs, typedef_targets, TypedefAnalysis},
    },
    api::{AnalysisPhase, Api},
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

/// Which name of a base a query answers with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BaseNaming {
    /// As bindgen reported it, which may be a typedef.
    Reported,
    /// The class that name resolves to through typedefs.
    Resolved,
}

/// What a walk up from a class found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// A path of bases leads to what was sought.
    Reached,
    /// None does, and every class on the way is known with all its bases.
    NotReached,
    /// None of the known paths does, but a class on the way has a base
    /// bindgen could not name, or one outside the APIs, which may.
    Unknown,
}

/// One direct base of a class.
#[derive(Clone, Debug)]
pub struct BaseEdge {
    reported: QualifiedName,
    resolved: QualifiedName,
    is_virtual: bool,
    /// Inherited publicly and on the allowlist. Only for such a base is it
    /// known whether it is abstract, which an upcast to it depends on.
    castable: bool,
}

impl BaseEdge {
    #[must_use]
    pub const fn name(&self, naming: BaseNaming) -> &QualifiedName {
        match naming {
            BaseNaming::Reported => &self.reported,
            BaseNaming::Resolved => &self.resolved,
        }
    }

    /// Whether the class inherits this base virtually: one subobject shared
    /// with every other class doing so.
    #[must_use]
    pub const fn is_virtual(&self) -> bool {
        self.is_virtual
    }
}

#[derive(Debug)]
struct ClassNode {
    /// In the order the POD analysis lists them.
    bases: Vec<BaseEdge>,
    /// A base bindgen reported but could not name, missing from `bases`.
    has_unnamed_base: bool,
}

/// The direct bases of every class in the APIs.
#[derive(Debug)]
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
        let typedef_targets = typedef_targets(apis);
        let classes = apis
            .iter()
            .filter_map(|api| match api {
                Api::Struct { name, analysis, .. } => Some((
                    name.name.clone(),
                    ClassNode::new(analysis.pod(), &typedef_targets),
                )),
                _ => None,
            })
            .collect();
        Self { classes }
    }

    /// The direct bases of `class`, whatever the access. None for a class
    /// outside the graph.
    pub fn bases<'a>(
        &'a self,
        class: &QualifiedName,
        naming: BaseNaming,
    ) -> impl Iterator<Item = &'a QualifiedName> {
        self.base_edges(class)
            .iter()
            .map(move |edge| edge.name(naming))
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
    pub fn has_base(
        &self,
        class: &QualifiedName,
        base: &QualifiedName,
        naming: BaseNaming,
    ) -> bool {
        self.bases(class, naming).any(|found| found == base)
    }

    /// The direct bases of `class` it gets an upcast to: those inherited
    /// publicly and on the allowlist.
    pub fn castable_bases<'a>(
        &'a self,
        class: &QualifiedName,
        naming: BaseNaming,
    ) -> impl Iterator<Item = &'a QualifiedName> {
        self.base_edges(class)
            .iter()
            .filter(|edge| edge.castable)
            .map(move |edge| edge.name(naming))
    }

    /// Whether `class` has a base bindgen reported but could not name, which
    /// [`Self::bases`] leaves out.
    #[must_use]
    pub fn has_unnamed_base(&self, class: &QualifiedName) -> bool {
        self.classes
            .get(class)
            .is_some_and(|node| node.has_unnamed_base)
    }

    /// Whether some base of `derived`, direct or not and of any access,
    /// satisfies `is_target`. `derived` itself is not asked.
    pub fn reaches(
        &self,
        derived: &QualifiedName,
        naming: BaseNaming,
        is_target: impl Fn(&QualifiedName) -> bool,
    ) -> Reach {
        let mut pending = vec![derived];
        // C++ forbids an inheritance cycle, but this graph is what bindgen
        // reported rather than the compiler's own.
        let mut seen = HashSet::new();
        let mut unknown = false;
        while let Some(class) = pending.pop() {
            if !seen.insert(class) {
                continue;
            }
            let Some(node) = self.classes.get(class) else {
                unknown = true;
                continue;
            };
            unknown |= node.has_unnamed_base;
            for base in node.bases.iter().map(|edge| edge.name(naming)) {
                if is_target(base) {
                    return Reach::Reached;
                }
                pending.push(base);
            }
        }
        if unknown {
            Reach::Unknown
        } else {
            Reach::NotReached
        }
    }

    /// `class`, then every class it derives from, each once, whatever the
    /// access. A base outside the graph is listed but leads nowhere.
    #[must_use]
    pub fn self_and_ancestors<'a>(
        &'a self,
        class: &'a QualifiedName,
        naming: BaseNaming,
    ) -> Vec<&'a QualifiedName> {
        Self::walk_up(class, |next| self.bases(next, naming))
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
        let mut pending = vec![class];
        // C++ forbids an inheritance cycle, but this graph is what bindgen
        // reported rather than the compiler's own.
        let mut seen = HashSet::new();
        while let Some(next) = pending.pop() {
            if seen.insert(next) {
                found.push(next);
                pending.extend(bases_of(next));
            }
        }
        found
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
        naming: BaseNaming,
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
                for base in self.bases(class, naming) {
                    if let Some(base) = classes.iter().find(|class| **class == base) {
                        pending.push((*base, false));
                    }
                }
            }
        }
        ordered
    }
}

impl ClassNode {
    fn new(pod: &PodAnalysis, typedef_targets: &HashMap<QualifiedName, QualifiedName>) -> Self {
        let bases = pod
            .bases
            .iter()
            .map(|base| BaseEdge {
                reported: base.clone(),
                resolved: resolve_typedefs(typedef_targets, base),
                is_virtual: pod.virtual_bases.contains(base),
                castable: pod.castable_bases.contains(base),
            })
            .collect();
        Self {
            bases,
            has_unnamed_base: pod.has_unnamed_base,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{BaseEdge, BaseNaming, ClassGraph, ClassNode, Reach};
    use crate::types::QualifiedName;

    fn qn(name: &str) -> QualifiedName {
        QualifiedName::new_from_cpp_name(name)
    }

    /// A private, non-virtual base named as itself.
    fn base(name: &str) -> BaseEdge {
        BaseEdge {
            reported: qn(name),
            resolved: qn(name),
            is_virtual: false,
            castable: false,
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
                    };
                    (qn(class), node)
                })
                .collect(),
        }
    }

    fn names<'a>(found: impl Iterator<Item = &'a QualifiedName>) -> Vec<String> {
        found.map(QualifiedName::to_cpp_name).collect()
    }

    fn reaches(g: &ClassGraph, derived: &str, ancestor: &str) -> Reach {
        g.reaches(&qn(derived), BaseNaming::Reported, |base| {
            *base == qn(ancestor)
        })
    }

    #[test]
    fn bases_keep_their_order() {
        let g = graph(vec![("D", vec![base("B"), base("A"), base("C")])]);
        assert_eq!(
            names(g.bases(&qn("D"), BaseNaming::Reported)),
            ["B", "A", "C"]
        );
    }

    #[test]
    fn bases_are_direct_only() {
        let g = graph(vec![("B", vec![base("A")]), ("C", vec![base("B")])]);
        assert_eq!(names(g.bases(&qn("C"), BaseNaming::Reported)), ["B"]);
        assert!(g.has_base(&qn("C"), &qn("B"), BaseNaming::Reported));
        assert!(!g.has_base(&qn("C"), &qn("A"), BaseNaming::Reported));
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
        assert_eq!(
            names(g.castable_bases(&qn("D"), BaseNaming::Reported)),
            ["Public", "Other"]
        );
        assert!(g.has_base(&qn("D"), &qn("Private"), BaseNaming::Reported));
    }

    #[test]
    fn a_class_outside_the_graph_has_no_bases() {
        let g = graph(vec![("D", vec![castable(base("B"))])]);
        assert_eq!(g.bases(&qn("X"), BaseNaming::Reported).count(), 0);
        assert_eq!(g.castable_bases(&qn("X"), BaseNaming::Reported).count(), 0);
        assert!(!g.has_base(&qn("X"), &qn("B"), BaseNaming::Reported));
        assert!(!g.has_unnamed_base(&qn("X")));
    }

    #[test]
    fn a_class_with_no_bases() {
        let g = graph(vec![("A", Vec::new())]);
        assert_eq!(g.bases(&qn("A"), BaseNaming::Reported).count(), 0);
        assert_eq!(reaches(&g, "A", "A"), Reach::NotReached);
    }

    #[test]
    fn a_base_named_through_a_typedef_answers_to_both_names() {
        let g = graph(vec![
            ("B", Vec::new()),
            ("D", vec![castable(through("BAlias", base("B")))]),
        ]);
        assert_eq!(names(g.bases(&qn("D"), BaseNaming::Reported)), ["BAlias"]);
        assert_eq!(names(g.bases(&qn("D"), BaseNaming::Resolved)), ["B"]);
        assert_eq!(
            names(g.castable_bases(&qn("D"), BaseNaming::Resolved)),
            ["B"]
        );
        assert!(g.has_base(&qn("D"), &qn("B"), BaseNaming::Resolved));
        assert!(!g.has_base(&qn("D"), &qn("B"), BaseNaming::Reported));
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
        assert_eq!(reaches(&g, "C", "A"), Reach::Reached);
        assert_eq!(reaches(&g, "C", "B"), Reach::Reached);
        assert_eq!(reaches(&g, "A", "C"), Reach::NotReached);
        // A class is not its own base.
        assert_eq!(reaches(&g, "C", "C"), Reach::NotReached);
    }

    #[test]
    fn reaches_through_a_diamond_and_a_virtual_base() {
        let g = graph(vec![
            ("A", Vec::new()),
            ("L", vec![virtually(base("A"))]),
            ("R", vec![virtually(base("A"))]),
            ("D", vec![base("L"), base("R")]),
        ]);
        assert_eq!(reaches(&g, "D", "A"), Reach::Reached);
    }

    #[test]
    fn an_unnamed_base_on_the_way_makes_the_answer_unknown() {
        let g = graph_with_unnamed(
            vec![("A", Vec::new()), ("B", Vec::new()), ("C", vec![base("B")])],
            &["B"],
        );
        assert_eq!(reaches(&g, "C", "A"), Reach::Unknown);
        assert!(g.has_unnamed_base(&qn("B")));
        assert!(!g.has_unnamed_base(&qn("C")));
    }

    #[test]
    fn a_found_base_outweighs_an_unknown_one() {
        let g = graph_with_unnamed(vec![("A", Vec::new()), ("C", vec![base("A")])], &["C"]);
        assert_eq!(reaches(&g, "C", "A"), Reach::Reached);
    }

    #[test]
    fn a_base_outside_the_graph_makes_the_answer_unknown() {
        let g = graph(vec![("C", vec![base("Elsewhere")])]);
        assert_eq!(reaches(&g, "C", "A"), Reach::Unknown);
        assert_eq!(reaches(&g, "C", "Elsewhere"), Reach::Reached);
    }

    #[test]
    fn reaches_follows_the_chosen_naming() {
        let g = graph(vec![
            ("A", Vec::new()),
            ("B", vec![base("A")]),
            ("D", vec![through("BAlias", base("B"))]),
        ]);
        assert_eq!(
            g.reaches(&qn("D"), BaseNaming::Resolved, |base| *base == qn("A")),
            Reach::Reached
        );
        // The alias is no class, so nothing is known above it.
        assert_eq!(reaches(&g, "D", "A"), Reach::Unknown);
    }

    #[test]
    fn self_and_ancestors_lists_each_class_once() {
        let g = graph(vec![
            ("A", Vec::new()),
            ("L", vec![virtually(base("A"))]),
            ("R", vec![virtually(base("A"))]),
            ("D", vec![base("L"), base("R"), base("Elsewhere")]),
        ]);
        let mut found = names(
            g.self_and_ancestors(&qn("D"), BaseNaming::Reported)
                .into_iter(),
        );
        assert_eq!(found.first().map(String::as_str), Some("D"));
        found.sort();
        assert_eq!(found, ["A", "D", "Elsewhere", "L", "R"]);
        assert_eq!(
            names(
                g.self_and_ancestors(&qn("X"), BaseNaming::Reported)
                    .into_iter()
            ),
            ["X"]
        );
    }

    #[test]
    fn self_and_ancestors_follows_the_chosen_naming() {
        let g = graph(vec![
            ("A", Vec::new()),
            ("B", vec![base("A")]),
            ("D", vec![through("BAlias", base("B"))]),
        ]);
        assert_eq!(
            names(
                g.self_and_ancestors(&qn("D"), BaseNaming::Reported)
                    .into_iter()
            ),
            ["D", "BAlias"]
        );
        assert_eq!(
            names(
                g.self_and_ancestors(&qn("D"), BaseNaming::Resolved)
                    .into_iter()
            ),
            ["D", "B", "A"]
        );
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
            names(
                g.bases_first(classes.iter(), BaseNaming::Reported)
                    .into_iter()
            ),
            ["A", "B", "C", "D"]
        );
        // A base left out of the classes orders nothing.
        let classes = [qn("C"), qn("A")];
        assert_eq!(
            names(
                g.bases_first(classes.iter(), BaseNaming::Reported)
                    .into_iter()
            ),
            ["C", "A"]
        );
    }

    #[test]
    fn a_reported_cycle_ends() {
        let g = graph(vec![("A", vec![base("B")]), ("B", vec![base("A")])]);
        assert_eq!(reaches(&g, "A", "X"), Reach::NotReached);
        assert_eq!(reaches(&g, "A", "A"), Reach::Reached);
    }
}
