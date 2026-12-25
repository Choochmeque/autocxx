// Copyright 2020 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use crate::conversion::generated_names;
use crate::conversion::name_index::{first_free_by, Entry, Kind, NameIndex, Phase, Scope};
use crate::types::Namespace;
use std::collections::HashMap;

/// Numbers the names functions take in the bridge. The names themselves live
/// in the [`NameIndex`], in [`Scope::Bridge`], beside the bridge's types.
#[derive(Default)]
pub struct BridgeNameTracker {
    /// Where the search for a prefix's next numbered form starts: each form
    /// before it is given.
    next_cxx_bridge_name_for_prefix: HashMap<String, usize>,
}

impl BridgeNameTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Figure out the least confusing unique name for this function in the
    /// `cxx::bridge` section, which has a flat namespace.
    /// We mostly just qualify the name with the `namespace_with_underscores`.
    /// It doesn't really matter; we'll rebind these things to
    /// better Rust-side names so it's really just a matter of how it shows up
    /// in stack traces and for our own sanity as maintainers of autocxx.
    /// This may become unnecessary if and when cxx supports hierarchic
    /// namespace mods.
    /// There is a slight advantage in using the same name as either the
    /// Rust or C++ symbols as it reduces the amount of rebinding required
    /// by means of `cxx_name` or `rust_name` attributes. In extreme cases it
    /// may even allow us to remove whole impl blocks. So we may wish to try
    /// harder to find better names in future instead of always prepending
    /// the namespace.
    ///
    /// Every name handed out, numbered ones included, is given in the index:
    /// a real function may be called what another's numbering produces.
    pub fn get_unique_cxx_bridge_name(
        &mut self,
        names: &mut NameIndex,
        type_name: Option<&str>,
        found_name: &str,
        ns: &Namespace,
    ) -> String {
        let entry = Entry::generated(Kind::Function, Phase::Functions);
        let found_name = if found_name == "new" {
            "new_autocxx"
        } else {
            found_name
        };
        if names.give(&Scope::Bridge, found_name, entry) {
            // Oh, good, we can use this function name as-is.
            return found_name.to_string();
        }
        self.get_qualified_cxx_bridge_name(names, type_name, found_name, ns)
    }

    /// The name [`Self::get_unique_cxx_bridge_name`] falls back on: the
    /// function's own behind its namespace and type, with a number where that
    /// is taken. The parts are joined without a `__`, so bindgen's `__` for a
    /// function C++ calls `_`, which cxx refuses, becomes `ns_`.
    pub fn get_qualified_cxx_bridge_name(
        &mut self,
        names: &mut NameIndex,
        type_name: Option<&str>,
        found_name: &str,
        ns: &Namespace,
    ) -> String {
        let entry = Entry::generated(Kind::Function, Phase::Functions);
        let type_name = type_name.map(std::string::ToString::to_string);
        let prefix = generated_names::join_without_double_underscores(
            ns.iter()
                .chain(type_name.iter().map(std::string::String::as_str))
                .chain(std::iter::once(found_name)),
        );
        let first = self
            .next_cxx_bridge_name_for_prefix
            .get(&prefix)
            .copied()
            .unwrap_or_default();
        let (name, n) = first_free_by(
            first,
            |n| match n {
                0 => prefix.clone(),
                n => generated_names::numbered_bridge_name(&prefix, n),
            },
            |candidate| names.is_given(&Scope::Bridge, candidate),
        );
        self.next_cxx_bridge_name_for_prefix
            .insert(prefix, n.saturating_add(1));
        names.give(&Scope::Bridge, &name, entry);
        name
    }
}

#[cfg(test)]
mod tests {
    use crate::{conversion::name_index::NameIndex, types::Namespace};

    use super::BridgeNameTracker;

    #[test]
    fn test() {
        let mut bnt = BridgeNameTracker::new();
        let mut names = NameIndex::default();
        let ns_root = Namespace::new();
        let ns_a = Namespace::from_user_input("A");
        let ns_b = Namespace::from_user_input("B");
        let ns_ab = Namespace::from_user_input("A::B");
        assert_eq!(
            bnt.get_unique_cxx_bridge_name(&mut names, None, "do", &ns_root),
            "do"
        );
        assert_eq!(
            bnt.get_unique_cxx_bridge_name(&mut names, None, "do", &ns_root),
            "do_autocxx1"
        );
        assert_eq!(
            bnt.get_unique_cxx_bridge_name(&mut names, None, "did", &ns_root),
            "did"
        );
        assert_eq!(
            bnt.get_unique_cxx_bridge_name(&mut names, Some("ty1"), "do", &ns_root),
            "ty1_do"
        );
        assert_eq!(
            bnt.get_unique_cxx_bridge_name(&mut names, Some("ty1"), "do", &ns_root),
            "ty1_do_autocxx1"
        );
        assert_eq!(
            bnt.get_unique_cxx_bridge_name(&mut names, Some("ty2"), "do", &ns_root),
            "ty2_do"
        );
        assert_eq!(
            bnt.get_unique_cxx_bridge_name(&mut names, Some("ty"), "do", &ns_a),
            "A_ty_do"
        );
        assert_eq!(
            bnt.get_unique_cxx_bridge_name(&mut names, Some("ty"), "do", &ns_b),
            "B_ty_do"
        );
        assert_eq!(
            bnt.get_unique_cxx_bridge_name(&mut names, Some("ty"), "do", &ns_ab),
            "A_B_ty_do"
        );
    }

    #[test]
    fn test_skips_names_already_handed_out() {
        let mut bnt = BridgeNameTracker::new();
        let mut names = NameIndex::default();
        let ns_root = Namespace::new();
        assert_eq!(
            bnt.get_unique_cxx_bridge_name(&mut names, None, "foo1", &ns_root),
            "foo1"
        );
        assert_eq!(
            bnt.get_unique_cxx_bridge_name(&mut names, None, "Bob_foo1", &ns_root),
            "Bob_foo1"
        );
        assert_eq!(
            bnt.get_unique_cxx_bridge_name(&mut names, None, "Bob_foo1_autocxx1", &ns_root),
            "Bob_foo1_autocxx1"
        );
        // Qualified and first numbered names both taken by real functions.
        assert_eq!(
            bnt.get_unique_cxx_bridge_name(&mut names, Some("Bob"), "foo1", &ns_root),
            "Bob_foo1_autocxx2"
        );
        // A real function arriving after a numbered name took its name.
        assert_eq!(
            bnt.get_unique_cxx_bridge_name(&mut names, None, "do", &ns_root),
            "do"
        );
        assert_eq!(
            bnt.get_unique_cxx_bridge_name(&mut names, None, "do", &ns_root),
            "do_autocxx1"
        );
        assert_eq!(
            bnt.get_unique_cxx_bridge_name(&mut names, None, "do_autocxx1", &ns_root),
            "do_autocxx1_autocxx1"
        );
    }

    #[test]
    fn test_names_ending_or_starting_in_underscore() {
        let mut bnt = BridgeNameTracker::new();
        let mut names = NameIndex::default();
        let ns_root = Namespace::new();
        let ns_underscored = Namespace::from_user_input("ns_");
        let ns = Namespace::from_user_input("ns");
        for _ in 0..2 {
            bnt.get_unique_cxx_bridge_name(&mut names, None, "y_", &ns_root);
            bnt.get_unique_cxx_bridge_name(&mut names, None, "new", &ns_root);
        }
        assert_eq!(
            bnt.get_unique_cxx_bridge_name(&mut names, Some("Range_"), "y_", &ns_root),
            "Range_y_"
        );
        assert_eq!(
            bnt.get_unique_cxx_bridge_name(&mut names, Some("Range_"), "y_", &ns_root),
            "Range_y_autocxx_underscored1"
        );
        assert_eq!(
            bnt.get_unique_cxx_bridge_name(&mut names, Some("Inner"), "new", &ns_underscored),
            "ns_Inner_new_autocxx"
        );
        assert_eq!(
            bnt.get_unique_cxx_bridge_name(&mut names, Some("_Lead"), "new", &ns),
            "ns_Lead_new_autocxx"
        );
        assert_eq!(
            bnt.get_unique_cxx_bridge_name(&mut names, Some("Lead"), "new", &ns),
            "ns_Lead_new_autocxx_autocxx1"
        );
    }

    #[test]
    fn test_name_cxx_refuses_is_qualified() {
        let mut bnt = BridgeNameTracker::new();
        let mut names = NameIndex::default();
        let ns = Namespace::from_user_input("ns");
        assert_eq!(
            bnt.get_qualified_cxx_bridge_name(&mut names, None, "__", &ns),
            "ns_"
        );
        assert_eq!(
            bnt.get_qualified_cxx_bridge_name(&mut names, Some("Ty"), "__", &Namespace::new()),
            "Ty_"
        );
    }
}
