// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Whether code autocxx generates may name a C++ declaration.
//!
//! Generated C++ is free functions and classes of its own, none of them a
//! friend or a member of any class it binds, so C++ access decides what they
//! may name: a public member of a public class, at every level of nesting.

use crate::parse_callbacks::ParseCallbackResults;
use crate::types::QualifiedName;
use crate::vendored_bindgen::callbacks::Visibility as CppVisibility;

use super::analysis::type_converter::enclosing_scopes;
use super::api::{AnalysisPhase, Api};
use super::apivec::ApiVec;
use super::convert_error::{ConvertErrorFromCpp, ErrorContext};

/// Who C++ lets use a declaration from outside its class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// Any code, generated code included.
    Anyone,
    /// The class's own members and those of classes derived from it.
    Subclass,
    /// The class's own members and its friends.
    Nobody,
}

impl Reach {
    /// The reach of a member declared with `access`.
    #[must_use]
    pub const fn of(access: CppVisibility) -> Self {
        match access {
            CppVisibility::Public => Self::Anyone,
            CppVisibility::Protected => Self::Subclass,
            CppVisibility::Private => Self::Nobody,
        }
    }

    /// Whether generated code may name the declaration.
    #[must_use]
    pub const fn anyone(self) -> bool {
        matches!(self, Self::Anyone)
    }
}

/// Answers [`Reach`] questions from what bindgen reported.
#[derive(Clone, Copy)]
pub struct AccessGate<'a> {
    results: &'a ParseCallbackResults,
}

impl<'a> AccessGate<'a> {
    #[must_use]
    pub const fn new(results: &'a ParseCallbackResults) -> Self {
        Self { results }
    }

    /// The reach of the type bindgen generated as `name`: its own access,
    /// narrowed by that of every class enclosing it, since a public member of
    /// a private class is as far out of reach as the class.
    #[must_use]
    pub fn type_reach(&self, name: &QualifiedName) -> Reach {
        let own = self.own_type_reach(name);
        if !own.anyone() {
            return own;
        }
        self.enclosing_reach(name)
    }

    /// The reach of what `name` stands for: [`Self::type_reach`], less an
    /// alias's own access, which code looking through the alias to its target
    /// never writes.
    #[must_use]
    pub fn target_reach(&self, name: &QualifiedName) -> Reach {
        if self.results.is_alias(name) {
            self.enclosing_reach(name)
        } else {
            self.type_reach(name)
        }
    }

    fn enclosing_reach(&self, name: &QualifiedName) -> Reach {
        self.results
            .get_original_name(name)
            .and_then(|cpp_name| {
                enclosing_scopes(name.get_namespace(), cpp_name.for_original_name_map())
                    .map(|scope| self.own_type_reach(&scope))
                    .find(|reach| !reach.anyone())
            })
            .unwrap_or(Reach::Anyone)
    }

    fn own_type_reach(&self, name: &QualifiedName) -> Reach {
        Reach::of(self.results.get_cpp_visibility(name))
    }
}

/// Refuse each typedef declared protected or private in a class, which Rust
/// would otherwise export under a name C++ keeps to the class. Run once
/// refused items' dependents are gone: what uses such a typedef looks through
/// it to its target, which is all generated code writes, and stays bound.
pub fn refuse_unreachable_aliases<P: AnalysisPhase>(
    apis: ApiVec<P>,
    gate: AccessGate<'_>,
) -> ApiVec<P> {
    apis.into_iter()
        .map(|api| match api {
            Api::Typedef { ref name, .. } if !gate.type_reach(&name.name).anyone() => {
                let ctx = Some(ErrorContext::new_for_item(name.name.get_final_ident()));
                Api::IgnoredItem {
                    name: api.name_info().clone(),
                    err: ConvertErrorFromCpp::NonPublicNestedType,
                    ctx,
                }
            }
            other => other,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{CppVisibility, Reach};

    #[test]
    fn test_only_public_reaches_anyone() {
        assert!(Reach::of(CppVisibility::Public).anyone());
        assert_eq!(Reach::of(CppVisibility::Protected), Reach::Subclass);
        assert_eq!(Reach::of(CppVisibility::Private), Reach::Nobody);
        assert!(!Reach::Subclass.anyone());
    }
}
