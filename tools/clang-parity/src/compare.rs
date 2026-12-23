// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The verdict on every fact of every entity, and their counts.

use std::collections::{BTreeMap, BTreeSet};

use crate::facts::{absent_by_design, absent_value, Entity, Facts, Side};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verdict {
    Same,
    Differs,
    EngineOnly,
    ClangOnly,
    AbsentByDesign,
}

impl Verdict {
    pub const ALL: [Self; 5] = [
        Self::Same,
        Self::Differs,
        Self::EngineOnly,
        Self::ClangOnly,
        Self::AbsentByDesign,
    ];

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Same => "same",
            Self::Differs => "differs",
            Self::EngineOnly => "engine_only",
            Self::ClangOnly => "clang_only",
            Self::AbsentByDesign => "absent_by_design",
        }
    }
}

/// One fact's verdict, with both values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub unit: String,
    pub entity: String,
    pub fact: String,
    pub verdict: Verdict,
    pub engine: Option<String>,
    pub clang: Option<String>,
}

/// The group of the report a fact is counted under.
#[must_use]
pub fn group(fact: &str) -> &'static str {
    let head = fact.split('.').next().unwrap_or(fact);
    match head {
        "entity" | "kind" => "identity_and_kind",
        "identity" => "identity_keys",
        "function" if fact == "function.deleted" || fact == "function.defaulted" => {
            "method_qualifiers"
        }
        "function" => "signature",
        "method" => "method_qualifiers",
        "access" => "access",
        "special" => "special_members",
        "exception" => "exception_spec",
        "record" if fact.starts_with("record.bases") => "bases",
        "record" if fact.starts_with("record.field_type") || fact == "record.fields" => "fields",
        "record" if fact.starts_with("record.field_access") => "access",
        "record" => "layout",
        "enum" => "enum",
        "ignored" => "engine_refusals",
        _ => "other",
    }
}

/// Counts per group and verdict, and every finding.
#[derive(Debug, Default)]
pub struct Tally {
    pub counts: BTreeMap<&'static str, BTreeMap<Verdict, u64>>,
    pub findings: Vec<Finding>,
}

impl Tally {
    fn add(&mut self, f: Finding) {
        *self
            .counts
            .entry(group(&f.fact))
            .or_default()
            .entry(f.verdict)
            .or_default() += 1;
        self.findings.push(f);
    }

    /// Adds another tally's counts and findings to this one.
    pub fn merge(&mut self, other: Self) {
        for (group, counts) in other.counts {
            let mine = self.counts.entry(group).or_default();
            for (v, n) in counts {
                *mine.entry(v).or_default() += n;
            }
        }
        self.findings.extend(other.findings);
    }

    /// Compares the facts of one unit.
    pub fn compare(&mut self, unit: &str, engine: &Facts, clang: &Facts) {
        let mut clang_left: BTreeSet<&String> = clang.keys().collect();
        let mut engine_left: Vec<(&String, &Entity)> = Vec::new();
        for (key, e) in engine {
            if let Some(c) = clang.get(key) {
                clang_left.remove(key);
                self.entity(unit, key, e, c);
            } else {
                engine_left.push((key, e));
            }
        }
        // The looser key: name and parameter count, where each side has
        // exactly one such entity left. A pair found only this way is a
        // disagreement between the keys.
        let mut by_loose: BTreeMap<&str, Vec<&String>> = BTreeMap::new();
        for key in &clang_left {
            if let Some(loose) = clang.get(*key).and_then(|c| c.loose_key.as_deref()) {
                by_loose.entry(loose).or_default().push(key);
            }
        }
        let engine_loose_counts: BTreeMap<&str, usize> =
            engine_left.iter().fold(BTreeMap::new(), |mut m, (_, e)| {
                if let Some(l) = e.loose_key.as_deref() {
                    *m.entry(l).or_default() += 1;
                }
                m
            });
        for (key, e) in engine_left {
            let paired = e.loose_key.as_deref().and_then(|l| {
                let candidates = by_loose.get(l)?;
                (candidates.len() == 1 && engine_loose_counts.get(l) == Some(&1))
                    .then(|| candidates[0])
            });
            if let Some(ckey) = paired {
                clang_left.remove(ckey);
                if let Some(c) = clang.get(ckey) {
                    self.add(Finding {
                        unit: unit.into(),
                        entity: key.clone(),
                        fact: "identity.signature_key".into(),
                        verdict: Verdict::Differs,
                        engine: Some(key.clone()),
                        clang: Some(ckey.clone()),
                    });
                    self.entity(unit, key, e, c);
                }
                continue;
            }
            let refused = e.facts.get("kind").is_some_and(|k| k == "ignored");
            self.add(Finding {
                unit: unit.into(),
                entity: key.clone(),
                fact: if refused {
                    "ignored".into()
                } else {
                    "entity".into()
                },
                verdict: Verdict::EngineOnly,
                engine: e.facts.get("kind").cloned(),
                clang: None,
            });
        }
        for key in clang_left {
            let Some(c) = clang.get(key) else {
                continue;
            };
            if c.out_of_scope {
                continue;
            }
            self.add(Finding {
                unit: unit.into(),
                entity: key.clone(),
                fact: "entity".into(),
                verdict: Verdict::ClangOnly,
                engine: None,
                clang: c.facts.get("kind").cloned(),
            });
        }
    }

    fn entity(&mut self, unit: &str, key: &str, e: &Entity, c: &Entity) {
        self.add(Finding {
            unit: unit.into(),
            entity: key.into(),
            fact: "entity".into(),
            verdict: Verdict::Same,
            engine: None,
            clang: None,
        });
        let facts: BTreeSet<&String> = e.facts.keys().chain(c.facts.keys()).collect();
        for fact in facts {
            let (ev, cv) = (e.facts.get(fact), c.facts.get(fact));
            let verdict = match (ev, cv) {
                (Some(a), Some(b)) if a == b => Verdict::Same,
                (Some(a), _) if absent_value(fact, Side::Engine, a) => Verdict::AbsentByDesign,
                (_, Some(b)) if absent_value(fact, Side::Clang, b) => Verdict::AbsentByDesign,
                (Some(_), Some(_)) => Verdict::Differs,
                (None, Some(_)) if absent_by_design(fact, Side::Engine) => Verdict::AbsentByDesign,
                (Some(_), None) if absent_by_design(fact, Side::Clang) => Verdict::AbsentByDesign,
                (Some(_), None) => Verdict::EngineOnly,
                (None, Some(_)) => Verdict::ClangOnly,
                (None, None) => continue,
            };
            self.add(Finding {
                unit: unit.into(),
                entity: key.into(),
                fact: fact.clone(),
                verdict,
                engine: ev.cloned(),
                clang: cv.cloned(),
            });
        }
    }

    /// The counts as a table, one row per group.
    #[must_use]
    pub fn table(&self) -> String {
        let header = std::iter::once("group".to_string())
            .chain(Verdict::ALL.iter().map(|v| v.name().to_string()))
            .collect::<Vec<_>>()
            .join("\t");
        let rows = self.counts.iter().map(|(group, counts)| {
            std::iter::once((*group).to_string())
                .chain(
                    Verdict::ALL
                        .iter()
                        .map(|v| counts.get(v).copied().unwrap_or(0).to_string()),
                )
                .collect::<Vec<_>>()
                .join("\t")
        });
        std::iter::once(header)
            .chain(rows)
            .map(|line| line + "\n")
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{group, Tally, Verdict};
    use crate::facts::{Entity, Facts};

    fn entity(facts: &[(&str, &str)], loose: Option<&str>) -> Entity {
        Entity {
            loose_key: loose.map(str::to_string),
            out_of_scope: false,
            facts: facts
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
        }
    }

    fn count(t: &Tally, group: &str, v: Verdict) -> u64 {
        t.counts
            .get(group)
            .and_then(|c| c.get(&v))
            .copied()
            .unwrap_or(0)
    }

    #[test]
    fn same_differs_and_absent_are_told_apart() {
        let engine = Facts::from([(
            "record A".to_string(),
            entity(&[("kind", "record"), ("record.size", "8")], None),
        )]);
        let clang = Facts::from([(
            "record A".to_string(),
            entity(
                &[
                    ("kind", "record"),
                    ("record.size", "16"),
                    ("record.field_offset.x", "0"),
                ],
                None,
            ),
        )]);
        let mut t = Tally::default();
        t.compare("u", &engine, &clang);
        assert_eq!(count(&t, "identity_and_kind", Verdict::Same), 2);
        assert_eq!(count(&t, "layout", Verdict::Differs), 1);
        assert_eq!(count(&t, "layout", Verdict::AbsentByDesign), 1);
        assert_eq!(
            t.findings
                .iter()
                .filter(|f| f.verdict != Verdict::Same)
                .count(),
            2
        );
    }

    #[test]
    fn one_side_only_entities_are_counted() {
        let engine = Facts::from([("fn f()".to_string(), entity(&[("kind", "function")], None))]);
        let mut out_of_scope = entity(&[("kind", "record")], None);
        out_of_scope.out_of_scope = true;
        let clang = Facts::from([
            ("fn g()".to_string(), entity(&[("kind", "function")], None)),
            ("record std::x".to_string(), out_of_scope),
        ]);
        let mut t = Tally::default();
        t.compare("u", &engine, &clang);
        assert_eq!(count(&t, "identity_and_kind", Verdict::EngineOnly), 1);
        assert_eq!(count(&t, "identity_and_kind", Verdict::ClangOnly), 1);
    }

    #[test]
    fn a_pair_found_by_the_looser_key_is_a_key_disagreement() {
        let engine = Facts::from([(
            "fn f(i32)".to_string(),
            entity(&[("function.params", "i32")], Some("fn f/1")),
        )]);
        let clang = Facts::from([(
            "fn f(my_int)".to_string(),
            entity(&[("function.params", "my_int")], Some("fn f/1")),
        )]);
        let mut t = Tally::default();
        t.compare("u", &engine, &clang);
        assert_eq!(count(&t, "identity_keys", Verdict::Differs), 1);
        assert_eq!(count(&t, "signature", Verdict::Differs), 1);
        assert_eq!(count(&t, "identity_and_kind", Verdict::EngineOnly), 0);
    }

    #[test]
    fn facts_are_grouped_by_kind() {
        assert_eq!(group("record.bases"), "bases");
        assert_eq!(group("record.field_type.x"), "fields");
        assert_eq!(group("record.size"), "layout");
        assert_eq!(group("function.deleted"), "method_qualifiers");
        assert_eq!(group("function.params"), "signature");
        assert_eq!(group("special.destructor"), "special_members");
    }
}
