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

/// One row of [`POLICY`].
#[derive(Debug, Clone, Copy)]
pub struct Rule {
    /// The attribute's name as [`Attribute::name`] gives it.
    pub name: &'static str,
    /// Whether C++ still lets a function carrying it have its address taken,
    /// in every spelling, under clang and GCC at `-Wall -Wextra -Werror`, and
    /// with clang for its MSVC and MinGW targets for the ones only Windows
    /// has.
    pub address_safe: bool,
}

/// What autocxx does about each attribute it knows. An attribute not listed
/// is [`UNKNOWN`].
pub const POLICY: &[Rule] = &[
    Rule {
        name: "always_inline",
        address_safe: true,
    },
    Rule {
        name: "cold",
        address_safe: true,
    },
    Rule {
        name: "const",
        address_safe: true,
    },
    // becomes `#[deprecated]` on the binding; read from the declaration's availability, which
    // also sees a macro's spelling. Naming the function warns, so its address is not taken
    Rule {
        name: "deprecated",
        address_safe: false,
    },
    Rule {
        name: "dllexport",
        address_safe: true,
    },
    Rule {
        name: "dllimport",
        address_safe: true,
    },
    // read from bindgen's own report of `final`
    Rule {
        name: "final",
        address_safe: true,
    },
    Rule {
        name: "flatten",
        address_safe: true,
    },
    Rule {
        name: "format",
        address_safe: true,
    },
    Rule {
        name: "hot",
        address_safe: true,
    },
    Rule {
        name: "malloc",
        address_safe: true,
    },
    Rule {
        name: "maybe_unused",
        address_safe: true,
    },
    Rule {
        name: "nodiscard",
        address_safe: true,
    },
    Rule {
        name: "noinline",
        address_safe: true,
    },
    // a pointer parameter stays a raw pointer, which may be null on the Rust side whatever C++
    // promises
    Rule {
        name: "nonnull",
        address_safe: true,
    },
    Rule {
        name: "noreturn",
        address_safe: true,
    },
    Rule {
        name: "nothrow",
        address_safe: true,
    },
    // read from bindgen's own report of virtual functions
    Rule {
        name: "override",
        address_safe: true,
    },
    Rule {
        name: "pure",
        address_safe: true,
    },
    // the result stays a raw pointer: C++ promises it is not null, which Rust cannot check
    Rule {
        name: "returns_nonnull",
        address_safe: true,
    },
    Rule {
        name: "unused",
        address_safe: true,
    },
    Rule {
        name: "used",
        address_safe: true,
    },
    // bindgen leaves out a function whose visibility is not the default
    Rule {
        name: "visibility",
        address_safe: true,
    },
    Rule {
        name: "warn_unused_result",
        address_safe: true,
    },
];

/// What autocxx does about an attribute [`POLICY`] does not list: it is
/// recorded and changes nothing, except that a function carrying one is not
/// taken to allow its address to be taken.
pub const UNKNOWN: Rule = Rule {
    name: "",
    address_safe: false,
};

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

    /// Whether C++ lets the function these are the facts of have its address
    /// taken, as far as its attributes say.
    #[must_use]
    pub fn address_may_be_taken(&self) -> bool {
        self.attributes
            .iter()
            .all(|attribute| leaves_the_address_alone(&attribute.name))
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
