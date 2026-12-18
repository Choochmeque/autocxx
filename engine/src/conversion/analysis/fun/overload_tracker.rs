// Copyright 2020 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use crate::{
    conversion::name_index::{Because, Entry, Kind, NameIndex, Phase, Scope},
    types::validate_str_ok_for_rust,
};
use std::collections::{HashMap, HashSet};

type Offsets = HashMap<String, usize>;

/// Overload counters within one scope (a type, or the namespace's free
/// functions).
#[derive(Default)]
struct Counters {
    offsets: Offsets,
    /// How many declarations of each C++ name have come through, keyed by
    /// the name C++ spells - not the requested Rust name, which a keyword
    /// rename can land on another function's genuine name.
    declarations: Offsets,
}

/// Numbers the overloads of a function within its scope: a type's members, or
/// a namespace's free functions. The names themselves live in the
/// [`NameIndex`]; this keeps the per-name counters.
///
/// Note that the suffix is NOT necessarily the same as the suffix added by
/// bindgen to disambiguate overloads it discovers. Its suffix is global
/// across all functions, whereas ours is local within a given scope. If
/// bindgen adds a suffix it will be included in `found_name` but not
/// `original_name`, which the patch series adds to the vendored bindgen.
///
/// A generated suffix must not collide with the name of a real function
/// elsewhere in the scope (e.g. overloads of `byteSwap` alongside a real
/// `byteSwap2` - see google/autocxx#1316). Callers therefore
/// [`NameIndex::reserve`] every real name up front; suffix generation then
/// skips reserved and given names.
#[derive(Default)]
pub struct OverloadTracker {
    counters: HashMap<Scope, Counters>,
    /// The functions of each scope requesting each Rust name, as noted by
    /// [`Self::note_member`].
    members: HashMap<(Scope, String), Vec<NotedMember>>,
    /// The scope and name of each member already put after the rest.
    deferred_taken: HashSet<(Scope, String)>,
}

/// A function, as far as which of several functions requesting one Rust name
/// gets it is concerned.
pub struct NotedMember {
    /// Whether autocxx once gave this member a name of bindgen's own instead
    /// of the one it requests: the first declaration of a member whose C++
    /// name ends in `_`, which bindgen calls `<class>_<name>`.
    pub(crate) was_named_by_bindgen: bool,
    /// Whether it requests the name as the escape of a C++ name which is a
    /// Rust keyword: `type` requesting `type_`.
    pub(crate) is_keyword_escape: bool,
    /// How many parameters it takes, the receiver included.
    pub(crate) arity: usize,
    /// Whether it counts for the keyword rule alone: a virtual method, which
    /// the arity rule has never seen.
    pub(crate) keyword_rule_only: bool,
}

/// Whether `requested` is the escape of `cpp_name`, a Rust keyword.
fn is_keyword_escape(requested: &str, cpp_name: &str) -> bool {
    requested.strip_suffix('_') == Some(cpp_name) && validate_str_ok_for_rust(cpp_name).is_err()
}

impl OverloadTracker {
    /// Note a function of `scope` which will request `name`, so that the
    /// functions requesting one name can be told apart before any is named.
    pub fn note_member(&mut self, scope: &Scope, name: &str, member: NotedMember) {
        self.members
            .entry((scope.clone(), name.to_string()))
            .or_default()
            .push(member);
    }

    /// Where the function requesting `name` as `original_name` is numbered
    /// after the others requesting it, the number to start from.
    ///
    /// A keyword's escape is derived from C++, so a function C++ spells with
    /// the escaped name outranks it: `type_` is the genuine `type_`, and
    /// `type`'s escape is numbered after every genuine one, whatever order
    /// they come in.
    ///
    /// Among a type's members, the first declaration of a C++ name ending in
    /// `_` is numbered after the rest where an overload of the same arity
    /// shares the name: it once had a name of bindgen's own, and taking the
    /// requested one would hand another member's established name to it with
    /// a call to it still type-checking.
    fn deferral(
        &mut self,
        names: &NameIndex,
        scope: &Scope,
        name: &str,
        original_name: &str,
    ) -> Option<usize> {
        let key = (scope.clone(), name.to_string());
        let members = self.members.get(&key)?;
        let genuine = members.iter().filter(|m| !m.is_keyword_escape).count();
        let reserved_numbered = names.reserved_numbered_forms(scope, name);
        if is_keyword_escape(name, original_name) {
            return (genuine > 0).then_some(genuine + reserved_numbered);
        }
        if !matches!(scope, Scope::Members(..)) || !original_name.ends_with('_') {
            return None;
        }
        let arity_rule = || members.iter().filter(|m| !m.keyword_rule_only);
        let deferred = arity_rule().find(|m| m.was_named_by_bindgen)?;
        let shares_arity = arity_rule()
            .filter(|m| !m.is_keyword_escape && m.arity == deferred.arity)
            .count()
            > 1;
        let genuine = arity_rule().filter(|m| !m.is_keyword_escape).count();
        (shares_arity && self.deferred_taken.insert(key)).then_some(genuine - 1 + reserved_numbered)
    }

    /// The Rust name a function of `scope` gets, and - where that is not the
    /// name it asked for - how many declarations of the same C++ name came
    /// through this scope first. That count is what tells a reader of the
    /// generated code which C++ declaration a numbered name came from, and is
    /// not recoverable from the suffix: the suffix skips numbers taken by real
    /// functions.
    ///
    /// The count is keyed by `original_name` - what C++ calls the function -
    /// not by the requested Rust name: `type`'s keyword rename `type_` beside
    /// a genuine `type_` collides in Rust while C++ declares each name once,
    /// so neither is an overload of anything. `None` marks a function with no
    /// C++ declaration behind it (synthesized, or standing for a whole
    /// overload set), which must not shift any declaration's count.
    pub fn get_name(
        &mut self,
        names: &mut NameIndex,
        scope: &Scope,
        found_name: String,
        original_name: Option<&str>,
    ) -> (String, Option<usize>) {
        let kind = if matches!(scope, Scope::Members(..)) {
            Kind::Method
        } else {
            Kind::Function
        };
        let entry = Entry::from_cpp(kind, Phase::Functions, &found_name, original_name);
        let deferred_from =
            original_name.and_then(|original| self.deferral(names, scope, &found_name, original));
        let counters = self.counters.entry(scope.clone()).or_default();
        let declaration_ordinal = original_name.map(|original| {
            let count = counters
                .declarations
                .entry(original.to_string())
                .or_default();
            let prior = *count;
            *count += 1;
            prior
        });
        if let Some(first) = deferred_from {
            let because = if original_name.is_some_and(|o| is_keyword_escape(&found_name, o)) {
                Because::Outranked
            } else {
                Because::Overload {
                    ordinal: declaration_ordinal,
                }
            };
            let name = names.allocate_numbered(
                scope,
                &found_name,
                first,
                entry.numbered(&found_name, because),
            );
            return (name, declaration_ordinal);
        }
        let offset = counters.offsets.entry(found_name.clone()).or_default();
        let this_offset = *offset;
        *offset += 1;
        // The first occurrence keeps the real name - unless some other
        // name's suffix already landed on it, which `foo` and `foo1`
        // between them can do. Handing it out twice would generate two
        // Rust items of the same name.
        if this_offset == 0 && names.give(scope, &found_name, entry.clone()) {
            return (found_name, None);
        }
        let because = if this_offset == 0 {
            if names.entry(scope, &found_name).is_some_and(|holder| {
                holder.is_spelled_as_requested() && holder.origin > entry.origin
            }) {
                Because::Outranked
            } else {
                Because::Taken
            }
        } else {
            Because::Overload {
                ordinal: declaration_ordinal,
            }
        };
        let entry = entry.numbered(&found_name, because);
        let name = names.allocate_numbered(scope, &found_name, this_offset.max(1), entry);
        (name, declaration_ordinal)
    }
}

#[cfg(test)]
mod tests {
    use super::{NotedMember, OverloadTracker};
    use crate::{
        conversion::name_index::{Entry, Kind, NameIndex, Phase, Scope},
        types::Namespace,
    };

    #[derive(Default)]
    struct Names {
        index: NameIndex,
        tracker: OverloadTracker,
    }

    fn free() -> Scope {
        Scope::Values(Namespace::new())
    }

    fn of(ty: &str) -> Scope {
        Scope::Members(Namespace::new(), ty.to_string())
    }

    impl Names {
        fn name(
            &mut self,
            scope: &Scope,
            requested: &str,
            cpp: Option<&str>,
        ) -> (String, Option<usize>) {
            self.tracker
                .get_name(&mut self.index, scope, requested.into(), cpp)
        }

        /// The name assigned, plus the ordinal reported alongside it: `None`
        /// where the function kept the name it asked for, and otherwise how
        /// many declarations of the same C++ name came through this scope
        /// first. Here the C++ name is the requested name, as it is wherever
        /// no keyword rename is in play.
        fn fun(&mut self, name: &str) -> (String, Option<usize>) {
            self.name(&free(), name, Some(name))
        }

        fn method(&mut self, ty: &str, name: &str) -> (String, Option<usize>) {
            self.name(&of(ty), name, Some(name))
        }

        fn reserve(&mut self, scope: &Scope, name: &str) {
            let entry = Entry::from_cpp(Kind::Function, Phase::Functions, name, Some(name));
            self.index.reserve(scope, name, entry);
        }

        /// Note a function C++ calls `cpp`, which requests `requested`. None
        /// was named by bindgen: that deferral is a matter of arity alone.
        fn note(&mut self, scope: &Scope, cpp: &str, requested: &str) {
            self.tracker.note_member(
                scope,
                requested,
                NotedMember {
                    was_named_by_bindgen: false,
                    is_keyword_escape: cpp != requested,
                    arity: 1,
                    keyword_rule_only: false,
                },
            );
        }
    }

    #[test]
    fn test_genuine_name_beats_keyword_escape_in_either_order() {
        for scope in [of("A"), free()] {
            for keyword_first in [true, false] {
                let mut names = Names::default();
                let order = if keyword_first {
                    ["type", "type_"]
                } else {
                    ["type_", "type"]
                };
                for cpp in order {
                    names.note(&scope, cpp, "type_");
                }
                let mut given = order.map(|cpp| (cpp, names.name(&scope, "type_", Some(cpp)).0));
                given.sort();
                assert_eq!(
                    given,
                    [
                        ("type", "type_1".to_string()),
                        ("type_", "type_".to_string())
                    ]
                );
            }
        }
    }

    #[test]
    fn test_keyword_escapes_follow_every_genuine_overload() {
        for keyword_first in [true, false] {
            let mut names = Names::default();
            let scope = of("A");
            names.note(&scope, "type", "type_");
            names.note(&scope, "type_", "type_");
            names.note(&scope, "type_", "type_");
            let escape = |names: &mut Names| names.name(&scope, "type_", Some("type")).0;
            let (escape, genuine) = if keyword_first {
                let escape = escape(&mut names);
                (
                    escape,
                    [names.method("A", "type_").0, names.method("A", "type_").0],
                )
            } else {
                let genuine = [names.method("A", "type_").0, names.method("A", "type_").0];
                (escape(&mut names), genuine)
            };
            assert_eq!(escape, "type_2");
            assert_eq!(genuine, ["type_".to_string(), "type_1".to_string()]);
        }
    }

    #[test]
    fn test_first_bindgen_named_overload_of_one_arity_follows_the_rest() {
        let mut names = Names::default();
        let scope = of("A");
        for was_named_by_bindgen in [true, false] {
            names.tracker.note_member(
                &scope,
                "bar_",
                NotedMember {
                    was_named_by_bindgen,
                    is_keyword_escape: false,
                    arity: 2,
                    keyword_rule_only: false,
                },
            );
        }
        assert_eq!(names.method("A", "bar_"), ("bar_1".into(), Some(0)));
        assert_eq!(names.method("A", "bar_"), ("bar_".into(), None));
    }

    #[test]
    fn test_virtual_overload_leaves_the_arity_rule_alone() {
        let mut names = Names::default();
        let scope = of("A");
        for (was_named_by_bindgen, keyword_rule_only) in [(true, false), (false, true)] {
            names.tracker.note_member(
                &scope,
                "bar_",
                NotedMember {
                    was_named_by_bindgen,
                    is_keyword_escape: false,
                    arity: 2,
                    keyword_rule_only,
                },
            );
        }
        assert_eq!(names.method("A", "bar_"), ("bar_".into(), None));
        assert_eq!(names.method("A", "bar_"), ("bar_1".into(), Some(1)));
    }

    #[test]
    fn test_lone_keyword_escape_keeps_its_name() {
        let mut names = Names::default();
        names.note(&free(), "type", "type_");
        assert_eq!(
            names.name(&free(), "type_", Some("type")),
            ("type_".into(), None)
        );
    }

    #[test]
    fn test_by_function() {
        let mut names = Names::default();
        assert_eq!(names.fun("bob"), ("bob".into(), None));
        assert_eq!(names.fun("bob"), ("bob1".into(), Some(1)));
        assert_eq!(names.fun("bob"), ("bob2".into(), Some(2)));
    }

    #[test]
    fn test_by_method() {
        let mut names = Names::default();
        assert_eq!(names.method("Ty1", "bob"), ("bob".into(), None));
        assert_eq!(names.method("Ty1", "bob"), ("bob1".into(), Some(1)));
        assert_eq!(names.method("Ty2", "bob"), ("bob".into(), None));
        assert_eq!(names.method("Ty2", "bob"), ("bob1".into(), Some(1)));
    }

    #[test]
    fn test_suffix_avoids_reserved_real_name() {
        // google/autocxx#1316: overload suffix must not take the name
        // of a real function, regardless of processing order.
        let mut names = Names::default();
        names.reserve(&of("Ty"), "bob");
        names.reserve(&of("Ty"), "bob2");
        assert_eq!(names.method("Ty", "bob"), ("bob".into(), None));
        assert_eq!(names.method("Ty", "bob"), ("bob1".into(), Some(1)));
        // The suffix skipped a number, which is exactly why the ordinal is
        // reported rather than read back off the name.
        assert_eq!(names.method("Ty", "bob"), ("bob3".into(), Some(2)));
        assert_eq!(names.method("Ty", "bob2"), ("bob2".into(), None));
    }

    #[test]
    fn test_suffix_skips_reserved_chain() {
        let mut names = Names::default();
        names.reserve(&free(), "g");
        names.reserve(&free(), "g1");
        names.reserve(&free(), "g2");
        assert_eq!(names.fun("g"), ("g".into(), None));
        assert_eq!(names.fun("g"), ("g3".into(), Some(1)));
        assert_eq!(names.fun("g"), ("g4".into(), Some(2)));
        assert_eq!(names.fun("g1"), ("g1".into(), None));
        assert_eq!(names.fun("g2"), ("g2".into(), None));
    }

    #[test]
    fn test_real_name_keeps_name_even_when_reserved() {
        // Reservation of a function's own name must not affect its
        // first occurrence.
        let mut names = Names::default();
        names.reserve(&free(), "solo");
        assert_eq!(names.fun("solo"), ("solo".into(), None));
    }

    #[test]
    fn test_reserved_overloaded_real_name_with_own_overloads() {
        // f has overloads; f1 is real and itself overloaded.
        let mut names = Names::default();
        names.reserve(&free(), "f");
        names.reserve(&free(), "f1");
        assert_eq!(names.fun("f"), ("f".into(), None));
        assert_eq!(names.fun("f"), ("f2".into(), Some(1)));
        assert_eq!(names.fun("f1"), ("f1".into(), None));
        // f1's own overload takes f11; that's free.
        assert_eq!(names.fun("f1"), ("f11".into(), Some(1)));
    }

    #[test]
    fn test_given_name_is_numbered() {
        let mut names = Names::default();
        let enumerator = Entry::from_cpp(
            Kind::Variable,
            Phase::Functions,
            "operator_bitor",
            Some("operator_bitor"),
        );
        names.index.give(&of("Mode"), "operator_bitor", enumerator);
        assert_eq!(names.method("Mode", "operator_bitor").0, "operator_bitor1");
        assert_eq!(names.method("Other", "operator_bitor").0, "operator_bitor");
    }

    #[test]
    fn test_reservations_scoped_per_type() {
        // A reservation on Ty2 must not perturb Ty1's numbering
        // (backward compatibility for unrelated types), but must be
        // honoured within Ty2 itself.
        let mut names = Names::default();
        names.reserve(&of("Ty2"), "bob1");
        assert_eq!(names.method("Ty1", "bob"), ("bob".into(), None));
        assert_eq!(names.method("Ty1", "bob"), ("bob1".into(), Some(1)));
        assert_eq!(names.method("Ty2", "bob"), ("bob".into(), None));
        assert_eq!(names.method("Ty2", "bob"), ("bob2".into(), Some(1)));
    }

    #[test]
    fn test_free_fn_reservation_does_not_affect_methods() {
        let mut names = Names::default();
        names.reserve(&free(), "bob1");
        assert_eq!(names.method("Ty", "bob"), ("bob".into(), None));
        assert_eq!(names.method("Ty", "bob"), ("bob1".into(), Some(1)));
    }

    #[test]
    fn test_a_name_taken_by_another_names_suffix_reports_no_earlier_overload() {
        // `foo1` arriving after `foo`'s suffix already took that name is the
        // first `foo1`, however it ends up spelled, so there is no overload
        // ordinal to report for it.
        let mut names = Names::default();
        assert_eq!(names.fun("foo"), ("foo".into(), None));
        assert_eq!(names.fun("foo"), ("foo1".into(), Some(1)));
        assert_eq!(names.fun("foo1"), ("foo11".into(), Some(0)));
    }

    #[test]
    fn test_ordinal_counts_cpp_declarations_not_rust_requests() {
        // `void type_(); void type(int);` - the keyword rename of `type`
        // requests `type_` and collides with the genuine `type_`, but C++
        // declares each name once, so neither has an earlier declaration
        // to count.
        let mut names = Names::default();
        assert_eq!(
            names.name(&free(), "type_", Some("type_")),
            ("type_".into(), None)
        );
        assert_eq!(
            names.name(&free(), "type_", Some("type")),
            ("type_1".into(), Some(0))
        );
    }

    #[test]
    fn test_ordinal_counts_every_declaration_of_the_cpp_name() {
        // `void type(); void type(int);` - two declarations of `type`, both
        // requesting the keyword rename `type_`.
        let mut names = Names::default();
        assert_eq!(
            names.name(&free(), "type_", Some("type")),
            ("type_".into(), None)
        );
        assert_eq!(
            names.name(&free(), "type_", Some("type")),
            ("type_1".into(), Some(1))
        );
    }

    #[test]
    fn test_no_original_name_reports_and_shifts_no_ordinal() {
        // A synthesized function has no C++ declaration behind it: it takes a
        // numbered name but neither reports a position nor shifts the count
        // of a real declaration arriving later.
        let mut names = Names::default();
        assert_eq!(names.name(&free(), "f", None), ("f".into(), None));
        assert_eq!(names.name(&free(), "f", None), ("f1".into(), None));
        assert_eq!(names.name(&free(), "f", Some("f")), ("f2".into(), Some(0)));
    }

    #[test]
    fn test_entries_say_why_a_name_is_numbered() {
        use crate::conversion::name_index::{Because, Derivation, Origin};
        let mut names = Names::default();
        names.note(&free(), "type_", "type_");
        names.note(&free(), "type", "type_");
        names.name(&free(), "type_", Some("type"));
        names.fun("type_");
        let escape = names.index.entry(&free(), "type_1").cloned();
        assert_eq!(
            escape.map(|entry| (entry.origin, entry.derivation)),
            Some((
                Origin::Derived,
                Derivation::Numbered {
                    stem: "type_".into(),
                    because: Because::Outranked
                }
            ))
        );
        let genuine = names
            .index
            .entry(&free(), "type_")
            .map(|entry| entry.origin);
        assert_eq!(genuine, Some(Origin::Spelled));
    }
}
