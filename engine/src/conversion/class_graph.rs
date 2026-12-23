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
    fn a_reported_cycle_ends() {
        let g = graph(vec![("A", vec![base("B")]), ("B", vec![base("A")])]);
        assert_eq!(reaches(&g, "A", "X"), Reach::NotReached);
        assert_eq!(reaches(&g, "A", "A"), Reach::Reached);
    }
}
