// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! What the engine's own member lookup through bases answers, written for
//! `AUTOCXX_CLANG_PARITY`.

use indexmap::set::IndexSet as HashSet;

use super::{look_up_member, Ancestry, FnAnalyzer, FnPrePhase1, MemberLookup};
use crate::conversion::api::Api;
use crate::conversion::apivec::ApiVec;
use crate::conversion::using_index::Introduces;
use crate::conversion::ParityInheritedRow as InheritedRow;
use crate::types::QualifiedName;

impl FnAnalyzer<'_> {
    /// For each class with a base, each name some base declares: what the
    /// lookup [`Self::add_inherited_member_imports`] relies on finds, and
    /// each name a using-declaration of the class brings in.
    pub(super) fn observe_parity_inherited(&self, apis: &ApiVec<FnPrePhase1>) {
        let (declared, flat_scope) = self.declared_member_names(apis);
        for api in apis.iter() {
            let Api::Struct { name, .. } = api else {
                continue;
            };
            let class = &name.name;
            let Some(here) = self.ancestry.get(class) else {
                continue;
            };
            if here.bases.is_empty() && !here.has_unnamed_base {
                continue;
            }
            // A base bindgen could not name may declare anything: the lookup
            // answers nothing for this class.
            if here.has_unnamed_base {
                crate::conversion::observe_parity_inherited(
                    self.parse_callback_results,
                    class,
                    &[InheritedRow {
                        name: "*".into(),
                        state: "unknown",
                        from: None,
                        path: None,
                        access: None,
                    }],
                );
                continue;
            }
            let ancestors = ancestors(&self.ancestry, class);
            let special: HashSet<&str> = std::iter::once(class)
                .chain(&ancestors)
                .map(QualifiedName::get_final_item)
                .collect();
            let usings = self.parse_callback_results.usings().in_class(class);
            let mut rows = Vec::new();
            let mut using_names = HashSet::new();
            for using in usings {
                if let Introduces::Members(member) = self
                    .parse_callback_results
                    .usings()
                    .introduces(class, using)
                {
                    using_names.insert(member.to_string());
                    rows.push(InheritedRow {
                        name: member.to_string(),
                        state: "visible",
                        from: using.source_scope.clone(),
                        path: Some("using"),
                        access: Some(format!("{:?}", using.visibility)),
                    });
                }
            }
            let names: HashSet<&String> = ancestors
                .iter()
                .filter_map(|a| declared.get(a))
                .flatten()
                .filter(|n| {
                    !special.contains(n.as_str())
                        && !n.starts_with('~')
                        // bindgen's own fields, `_address` of an empty class.
                        && n.as_str() != "_address"
                        && !n.starts_with("_bindgen")
                        && !n.starts_with("__bindgen")
                        && n.as_str() != "operator="
                        && !using_names.contains(*n)
                })
                .collect();
            for member in names {
                let found = look_up_member(&self.ancestry, &declared, &flat_scope, class, member);
                let (state, from, path) = match found {
                    MemberLookup::Found(c) if c == *class => ("hidden", None, None),
                    MemberLookup::Found(c) => {
                        let path = if here.bases.contains(&c) {
                            "direct"
                        } else {
                            "indirect"
                        };
                        ("visible", Some(c), Some(path))
                    }
                    MemberLookup::Ambiguous => ("ambiguous", None, None),
                    MemberLookup::Nothing => continue,
                };
                rows.push(InheritedRow {
                    name: member.clone(),
                    state,
                    from,
                    path,
                    access: None,
                });
            }
            crate::conversion::observe_parity_inherited(self.parse_callback_results, class, &rows);
        }
    }
}

/// Every class `class` reaches through bases bindgen named, itself left out.
fn ancestors(
    ancestry: &indexmap::map::IndexMap<QualifiedName, Ancestry>,
    class: &QualifiedName,
) -> Vec<QualifiedName> {
    let mut seen: HashSet<QualifiedName> = HashSet::new();
    let mut work: Vec<&QualifiedName> = ancestry
        .get(class)
        .map(|a| a.bases.iter().collect())
        .unwrap_or_default();
    while let Some(next) = work.pop() {
        if next == class || !seen.insert(next.clone()) {
            continue;
        }
        if let Some(a) = ancestry.get(next) {
            work.extend(a.bases.iter());
        }
    }
    seen.into_iter().collect()
}
