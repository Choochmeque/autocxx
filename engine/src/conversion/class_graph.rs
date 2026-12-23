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

use crate::types::QualifiedName;

use super::{
    analysis::{
        fun::{PodAndConstructorAnalysis, PodAndDepAnalysis},
        pod::PodAnalysis,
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

/// One direct base of a class.
#[derive(Clone, Debug)]
struct BaseEdge {
    /// The base as bindgen reported it.
    name: QualifiedName,
    /// Inherited publicly and on the allowlist. Only for such a base is it
    /// known whether it is abstract, which an upcast to it depends on.
    castable: bool,
}

#[derive(Debug)]
struct ClassNode {
    /// In the order the POD analysis lists them.
    bases: Vec<BaseEdge>,
}

/// The direct bases of every class in the APIs.
#[derive(Debug)]
pub struct ClassGraph {
    classes: HashMap<QualifiedName, ClassNode>,
}

impl ClassGraph {
    /// The graph of the classes in `apis`.
    #[must_use]
    pub fn of<P>(apis: &ApiVec<P>) -> Self
    where
        P: AnalysisPhase,
        P::StructAnalysis: HasPodAnalysis,
    {
        let classes = apis
            .iter()
            .filter_map(|api| match api {
                Api::Struct { name, analysis, .. } => {
                    Some((name.name.clone(), ClassNode::new(analysis.pod())))
                }
                _ => None,
            })
            .collect();
        Self { classes }
    }

    /// The direct bases of `class`, whatever the access. None for a class
    /// outside the graph.
    pub fn bases<'a>(&'a self, class: &QualifiedName) -> impl Iterator<Item = &'a QualifiedName> {
        self.edges(class).iter().map(|edge| &edge.name)
    }

    /// Whether `base` is a direct base of `class`.
    #[must_use]
    pub fn has_base(&self, class: &QualifiedName, base: &QualifiedName) -> bool {
        self.bases(class).any(|found| found == base)
    }

    /// The direct bases of `class` it gets an upcast to: those inherited
    /// publicly and on the allowlist.
    pub fn castable_bases<'a>(
        &'a self,
        class: &QualifiedName,
    ) -> impl Iterator<Item = &'a QualifiedName> {
        self.edges(class)
            .iter()
            .filter(|edge| edge.castable)
            .map(|edge| &edge.name)
    }

    fn edges(&self, class: &QualifiedName) -> &[BaseEdge] {
        self.classes
            .get(class)
            .map_or(&[], |node| node.bases.as_slice())
    }
}

impl ClassNode {
    fn new(pod: &PodAnalysis) -> Self {
        let bases = pod
            .bases
            .iter()
            .map(|base| BaseEdge {
                name: base.clone(),
                castable: pod.castable_bases.contains(base),
            })
            .collect();
        Self { bases }
    }
}

#[cfg(test)]
mod tests {
    use super::{BaseEdge, ClassGraph, ClassNode};
    use crate::types::QualifiedName;

    fn qn(name: &str) -> QualifiedName {
        QualifiedName::new_from_cpp_name(name)
    }

    /// A graph of `(class, [(base, castable)])`.
    fn graph(classes: &[(&str, &[(&str, bool)])]) -> ClassGraph {
        ClassGraph {
            classes: classes
                .iter()
                .map(|(class, bases)| {
                    let bases = bases
                        .iter()
                        .map(|(base, castable)| BaseEdge {
                            name: qn(base),
                            castable: *castable,
                        })
                        .collect();
                    (qn(class), ClassNode { bases })
                })
                .collect(),
        }
    }

    fn names<'a>(found: impl Iterator<Item = &'a QualifiedName>) -> Vec<String> {
        found.map(QualifiedName::to_cpp_name).collect()
    }

    #[test]
    fn bases_keep_their_order() {
        let g = graph(&[("D", &[("B", false), ("A", true), ("C", false)])]);
        assert_eq!(names(g.bases(&qn("D"))), ["B", "A", "C"]);
    }

    #[test]
    fn bases_are_direct_only() {
        let g = graph(&[("B", &[("A", true)]), ("C", &[("B", true)])]);
        assert_eq!(names(g.bases(&qn("C"))), ["B"]);
        assert!(g.has_base(&qn("C"), &qn("B")));
        assert!(!g.has_base(&qn("C"), &qn("A")));
    }

    #[test]
    fn castable_bases_are_the_marked_subset_in_order() {
        let g = graph(&[(
            "D",
            &[
                ("Private", false),
                ("Public", true),
                ("Unlisted", false),
                ("Other", true),
            ],
        )]);
        assert_eq!(names(g.castable_bases(&qn("D"))), ["Public", "Other"]);
        assert!(g.has_base(&qn("D"), &qn("Private")));
    }

    #[test]
    fn a_class_outside_the_graph_has_no_bases() {
        let g = graph(&[("D", &[("B", true)])]);
        assert_eq!(g.bases(&qn("X")).count(), 0);
        assert_eq!(g.castable_bases(&qn("X")).count(), 0);
        assert!(!g.has_base(&qn("X"), &qn("B")));
    }

    #[test]
    fn a_class_with_no_bases() {
        let g = graph(&[("A", &[])]);
        assert_eq!(g.bases(&qn("A")).count(), 0);
    }
}
