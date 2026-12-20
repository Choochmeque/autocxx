// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! What C++ wrote on a declaration, and what autocxx does about each
//! attribute.
//!
//! bindgen reports one [`AttributeFacts`] per declaration; every analysis
//! which acts on an attribute asks it, and what it answers is decided by the
//! one table here, [`POLICY`].

use crate::vendored_bindgen::callbacks;

/// Whether C++ lets a declaration be named.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Availability {
    /// Nothing restricts naming it.
    #[default]
    Available,
    /// Naming it warns.
    Deprecated {
        /// What the attribute says to do instead, where it says anything.
        message: Option<String>,
    },
    /// Naming it is an error.
    Unavailable {
        /// What the attribute says, where it says anything.
        message: Option<String>,
    },
}

/// Which part of a declaration an attribute is written on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttributeTarget {
    /// The declaration itself.
    Declaration,
    /// The parameter at this index, `this` not counted.
    Parameter(usize),
}

/// One attribute written on a declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attribute {
    /// The name without scope or GNU `__` wrapping; empty where nothing
    /// names it.
    pub name: String,
    /// The scope it was written with, `gnu` in `[[gnu::noreturn]]`.
    pub scope: Option<String>,
    /// The text of each argument.
    pub arguments: Vec<String>,
    /// What it is written on.
    pub target: AttributeTarget,
    /// The text of the first argument, where it is a string literal.
    pub message: Option<String>,
}

/// What C++ wrote on one declaration: whether it may be named, and the
/// attributes on it and its parameters, over all its declarations.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AttributeFacts {
    availability: Availability,
    attributes: Vec<Attribute>,
}

/// What autocxx does about one attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Recorded; the binding is what it would be without it.
    Ignore,
    /// Carried onto the Rust binding.
    Carry,
    /// The declaration is not bound, and a note says why.
    Refuse,
}

/// One row of [`POLICY`].
#[derive(Debug, Clone, Copy)]
pub struct Rule {
    /// The attribute's name as [`Attribute::name`] gives it.
    pub name: &'static str,
    /// What autocxx does about it.
    pub action: Action,
    /// Whether C++ still lets a function carrying it have its address taken,
    /// in every spelling, under clang and GCC at `-Wall -Wextra -Werror`, and
    /// with clang for its MSVC and MinGW targets for the ones only Windows
    /// has.
    pub address_safe: bool,
}

const fn row(name: &'static str, action: Action, address_safe: bool) -> Rule {
    Rule {
        name,
        action,
        address_safe,
    }
}

use Action::{Carry, Ignore, Refuse};

/// What autocxx does about each attribute it knows, by name, sorted. An
/// attribute not listed is [`UNKNOWN`].
#[rustfmt::skip]
pub const POLICY: &[Rule] = &[
    row("always_inline", Ignore, true),
    row("cold", Ignore, true),
    row("const", Ignore, true),
    // `#[deprecated]` on the binding. Read from the declaration's
    // availability, which also sees a macro's spelling. Naming the function
    // warns, so its address is not taken.
    row("deprecated", Carry, false),
    row("dllexport", Ignore, true),
    row("dllimport", Ignore, true),
    // Read from bindgen's own report of `final`.
    row("final", Ignore, true),
    row("flatten", Ignore, true),
    row("format", Ignore, true),
    row("hot", Ignore, true),
    row("malloc", Ignore, true),
    row("maybe_unused", Ignore, true),
    row("nodiscard", Ignore, true),
    row("noinline", Ignore, true),
    // A pointer parameter stays a raw pointer, which Rust lets be null
    // whatever C++ promises.
    row("nonnull", Ignore, true),
    row("noreturn", Ignore, true),
    row("nothrow", Ignore, true),
    // Read from bindgen's own report of virtual functions.
    row("override", Ignore, true),
    row("pure", Ignore, true),
    // The result stays a raw pointer: Rust cannot check C++'s promise.
    row("returns_nonnull", Ignore, true),
    // Naming the declaration is an error, so there is nothing to bind. Read
    // from the declaration's availability, which also sees an `availability`
    // attribute making it unavailable for the target, and a macro's spelling.
    row("unavailable", Refuse, false),
    row("unused", Ignore, true),
    row("used", Ignore, true),
    // bindgen leaves out a function whose visibility is not the default.
    row("visibility", Ignore, true),
    row("warn_unused_result", Ignore, true),
];

/// What autocxx does about an attribute [`POLICY`] does not list: it is
/// recorded and changes nothing, except that a function carrying one is not
/// taken to allow its address to be taken.
pub const UNKNOWN: Rule = row("", Ignore, false);

/// The row of [`POLICY`] for `name`, or [`UNKNOWN`].
#[must_use]
pub fn rule(name: &str) -> &'static Rule {
    POLICY
        .iter()
        .find(|rule| rule.name == name)
        .unwrap_or(&UNKNOWN)
}

/// Whether C++ lets a function carrying the attribute called `name` have its
/// address taken, in either of the spellings GCC accepts for its own, `x` and
/// `__x__`.
#[must_use]
pub fn leaves_the_address_alone(name: &str) -> bool {
    rule(name.trim_start_matches("__").trim_end_matches("__")).address_safe
}

impl From<&callbacks::AttributeFacts> for AttributeFacts {
    fn from(reported: &callbacks::AttributeFacts) -> Self {
        let availability = match &reported.availability {
            callbacks::Availability::Deprecated { message } => Availability::Deprecated {
                message: message.clone(),
            },
            callbacks::Availability::Unavailable { message } => Availability::Unavailable {
                message: message.clone(),
            },
            _ => Availability::Available,
        };
        let attributes = reported
            .attributes
            .iter()
            .map(|attribute| Attribute {
                name: attribute.name.clone(),
                scope: attribute.scope.clone(),
                arguments: attribute.arguments.clone(),
                target: match attribute.target {
                    callbacks::AttributeTarget::Parameter(index) => {
                        AttributeTarget::Parameter(index)
                    }
                    _ => AttributeTarget::Declaration,
                },
                message: attribute.string_argument(0),
            })
            .collect();
        Self {
            availability,
            attributes,
        }
    }
}

impl AttributeFacts {
    /// Whether the declaration may be named.
    #[must_use]
    pub const fn availability(&self) -> &Availability {
        &self.availability
    }

    /// Whether naming the declaration warns.
    #[must_use]
    pub const fn is_deprecated(&self) -> bool {
        matches!(self.availability, Availability::Deprecated { .. })
    }

    /// Add what another declaration of the same name says, for facts which
    /// stand for every declaration of one name.
    pub fn merge(&mut self, other: &Self) {
        const fn rank(availability: &Availability) -> u8 {
            match availability {
                Availability::Available => 0,
                Availability::Deprecated { .. } => 1,
                Availability::Unavailable { .. } => 2,
            }
        }
        if rank(&other.availability) > rank(&self.availability) {
            self.availability = other.availability.clone();
        }
        for attribute in &other.attributes {
            if !self.attributes.contains(attribute) {
                self.attributes.push(attribute.clone());
            }
        }
    }

    /// Why the declaration is not bound, where an attribute on it says it
    /// cannot be: one [`POLICY`] refuses, or an availability making naming it
    /// an error.
    #[must_use]
    pub fn refusal(&self) -> Option<AttributeRefusal> {
        if let Availability::Unavailable { message } = &self.availability {
            return Some(AttributeRefusal {
                attribute: "unavailable".to_owned(),
                message: message.clone(),
            });
        }
        self.attributes
            .iter()
            .find(|attribute| rule(&attribute.name).action == Action::Refuse)
            .map(|attribute| AttributeRefusal {
                attribute: attribute.name.clone(),
                message: attribute.message.clone(),
            })
    }

    /// Whether C++ lets the function these are the facts of have its address
    /// taken, as far as its attributes say.
    #[must_use]
    pub fn address_may_be_taken(&self) -> bool {
        self.attributes
            .iter()
            .all(|attribute| leaves_the_address_alone(&attribute.name))
    }
}

/// An attribute which stops autocxx binding the declaration carrying it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttributeRefusal {
    /// The attribute's name.
    pub attribute: String,
    /// What the attribute was written with, where it was written with a
    /// message.
    pub message: Option<String>,
}

impl std::fmt::Display for AttributeRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "C++ marks it `{}`", self.attribute)?;
        if let Some(message) = &self.message {
            write!(f, " (\"{message}\")")?;
        }
        f.write_str(", so naming it, as a binding has to, is an error")
    }
}

#[cfg(test)]
mod tests {
    use super::{leaves_the_address_alone, POLICY};

    #[test]
    fn attributes_which_may_restrict_the_address_are_not_checked() {
        let address_safe: Vec<_> = POLICY
            .iter()
            .filter(|rule| rule.address_safe)
            .map(|rule| rule.name)
            .collect();
        assert_eq!(
            address_safe,
            [
                "always_inline",
                "cold",
                "const",
                "dllexport",
                "dllimport",
                "final",
                "flatten",
                "format",
                "hot",
                "malloc",
                "maybe_unused",
                "nodiscard",
                "noinline",
                "nonnull",
                "noreturn",
                "nothrow",
                "override",
                "pure",
                "returns_nonnull",
                "unused",
                "used",
                "visibility",
                "warn_unused_result",
            ]
        );
        for harmless in ["warn_unused_result", "__visibility__", "nonnull"] {
            assert!(leaves_the_address_alone(harmless), "{harmless}");
        }
        for restricting in [
            "pass_object_size",
            "enable_if",
            "deprecated",
            "warn_unused",
            "",
            "OBJECT_SIZE",
            "overloadable",
        ] {
            assert!(!leaves_the_address_alone(restricting), "{restricting}");
        }
    }

    #[test]
    fn the_table_is_sorted_and_names_each_attribute_once() {
        assert!(POLICY.windows(2).all(|pair| pair[0].name < pair[1].name));
        assert!(POLICY.iter().all(|rule| !rule.name.is_empty()));
    }
}
