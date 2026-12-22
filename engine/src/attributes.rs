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

use crate::types::QualifiedName;
use crate::vendored_bindgen::callbacks;
use autocxx_parser::BorrowSource;
use indexmap::map::IndexMap as HashMap;
use indexmap::set::IndexSet as HashSet;
use syn::parse_quote;
use Action::{Borrow, Carry, Ignore, Layout, Refuse, Unsafe, Wrapper};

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
    /// The object a member function is called on.
    Receiver,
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

/// C++'s word that a result must not be dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MustUse {
    /// The message it says it with, if any.
    pub message: Option<String>,
}

/// The macros of a translation unit, as far as the condition of an
/// `enable_if` may be spelled through them.
#[derive(Debug, Default, Clone)]
pub struct MacroReplacements {
    /// The identifiers of each macro's replacements other than its own
    /// parameters, by the macro's name, over every definition of it.
    identifiers: HashMap<String, HashSet<String>>,
    /// The macros a replacement of which pastes tokens, which may form any
    /// name.
    pasting: HashSet<String>,
    /// The parameters of each function-like macro whose replacement writes
    /// `enable_if`: the condition of an attribute such a macro writes is
    /// read as the macro spells it, so a parameter stands for an argument
    /// of the macro which may be anything.
    enable_if_parameters: HashSet<String>,
}

impl MacroReplacements {
    /// Note a definition of the macro `name`, whose replacement's tokens are
    /// `replacement`. `parameters` are those of a function-like macro as
    /// written, `...` or `c...` for a variadic one.
    pub fn note<'a>(
        &mut self,
        name: &str,
        parameters: Option<&[&str]>,
        replacement: impl IntoIterator<Item = &'a str>,
    ) {
        let parameters: Vec<&str> = parameters
            .unwrap_or_default()
            .iter()
            .map(|parameter| match parameter.strip_suffix("...") {
                Some("") => "__VA_ARGS__",
                Some(named) => named,
                None => parameter,
            })
            .collect();
        let replacement: HashSet<&str> = replacement.into_iter().collect();
        if replacement.contains("##") {
            self.pasting.insert(name.to_owned());
        }
        if replacement
            .iter()
            .any(|token| matches!(*token, "enable_if" | "__enable_if__"))
        {
            self.enable_if_parameters
                .extend(parameters.iter().map(|parameter| (*parameter).to_owned()));
        }
        self.identifiers.entry(name.to_owned()).or_default().extend(
            replacement
                .into_iter()
                .filter(|token| {
                    token.starts_with(|c: char| c.is_alphabetic() || c == '_')
                        && !parameters.contains(token)
                })
                .map(str::to_owned),
        );
    }

    /// Whether `word` of a condition may stand for one of `parameters`: a
    /// parameter of a macro writing `enable_if`, which the condition's text
    /// cannot tell from another name, or a macro whose replacement, expanded,
    /// names one of either or pastes tokens.
    #[must_use]
    pub fn may_name(&self, word: &str, parameters: &[String]) -> bool {
        if self.enable_if_parameters.contains(word) {
            return true;
        }
        let mut seen = HashSet::new();
        let mut pending = vec![word];
        while let Some(name) = pending.pop() {
            if !seen.insert(name) {
                continue;
            }
            if self.pasting.contains(name) {
                return true;
            }
            let Some(identifiers) = self.identifiers.get(name) else {
                continue;
            };
            for identifier in identifiers {
                if self.enable_if_parameters.contains(identifier)
                    || parameters.iter().any(|parameter| parameter == identifier)
                {
                    return true;
                }
                pending.push(identifier);
            }
        }
        false
    }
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
    /// A function carrying it is called through a C++ wrapper, which names
    /// it, rather than through its address.
    Wrapper,
    /// A class with a member carrying it binds opaque, with C++'s size and
    /// alignment, and is refused as POD.
    Layout,
    /// A reference the function returns borrows from what carries it, where
    /// it is passed more than one it could borrow from.
    Borrow,
    /// The function is `unsafe`, with a note saying what its caller promises.
    Unsafe,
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

/// What autocxx does about each attribute it knows, by name, sorted. An
/// attribute not listed is [`UNKNOWN`].
#[rustfmt::skip]
pub const POLICY: &[Rule] = &[
    row("abi_tag", Ignore, false),
    row("always_inline", Ignore, true),
    row("annotate", Ignore, false),
    // Read from the declaration's availability. One introduced after the
    // deployment target is named in generated C++ which silences clang's
    // warning about its unguarded use.
    row("availability", Ignore, false),
    row("cold", Ignore, true),
    row("const", Ignore, true),
    // `#[deprecated]` with C++'s message on the binding of every kind of
    // declaration, members and enumerators too. Read from the declaration's
    // availability, which also sees a macro's spelling and a deprecated
    // enclosing namespace. Naming the function warns, so its address is not
    // taken.
    row("deprecated", Carry, false),
    // A wrapper's call passes its arguments on, which no condition on their
    // values can be checked against.
    row("diagnose_if", Ignore, false),
    row("dllexport", Ignore, true),
    row("dllimport", Ignore, true),
    // Taking the address of a member function with a condition is an error.
    // One whose condition names a parameter is refused instead: C++ may call
    // it only with constant arguments meeting the condition, and no argument
    // from Rust is constant.
    row("enable_if", Wrapper, false),
    row("exclude_from_explicit_instantiation", Ignore, false),
    // Read from bindgen's own report of `final`.
    row("final", Ignore, true),
    row("flatten", Ignore, true),
    row("format", Ignore, true),
    row("hot", Ignore, true),
    row("internal_linkage", Ignore, false),
    // The function keeps a reference to an argument past the call, which no
    // Rust signature says: it is `unsafe`, with a note.
    row("lifetime_capture_by", Unsafe, false),
    // Says which parameters, or the receiver, a returned reference borrows
    // from where it could borrow from several.
    row("lifetimebound", Borrow, false),
    row("malloc", Ignore, true),
    row("maybe_unused", Ignore, true),
    row("no_sanitize", Ignore, false),
    // C++ may overlap the member with others, at an offset no Rust field can
    // have: `[[msvc::no_unique_address]]` too, which the MSVC ABI honours
    // where it ignores the standard spelling.
    row("no_unique_address", Layout, false),
    row("nodebug", Ignore, false),
    // `#[must_use]` with C++'s message on the binding of a function, a
    // method, a constructor's recipe beside what the recipe says, a class or
    // an enum.
    row("nodiscard", Carry, true),
    row("noescape", Ignore, false),
    row("noinline", Ignore, true),
    // A pointer parameter stays a raw pointer, which Rust lets be null
    // whatever C++ promises.
    row("nonnull", Ignore, true),
    // `!` returned to Rust by a function or method C++ declares to return
    // `void`, or, where `throws!` makes it fallible, a `Result` whose success
    // cannot be built; one declared to return a value keeps it. Read in every
    // spelling, `[[noreturn]]`, GNU's and `__declspec(noreturn)`.
    row("noreturn", Carry, true),
    // Read from bindgen's exception specification, which clang gives a
    // function `nothrow` marks in either spelling: a subclass's override of
    // one is `noexcept`.
    row("nothrow", Ignore, true),
    // An overloaded one's address names no single function.
    row("overloadable", Wrapper, false),
    // Read from bindgen's own report of virtual functions.
    row("override", Ignore, true),
    // Taking the address of a function with such a parameter is an error.
    row("pass_object_size", Wrapper, false),
    row("pure", Ignore, true),
    row("reinitializes", Ignore, false),
    // The result stays a raw pointer: Rust cannot check C++'s promise.
    row("returns_nonnull", Ignore, true),
    // A class passed by value already goes through C++, which constructs and
    // destroys it, so its register-passing convention is C++'s alone; one in
    // a function type's signature is refused as any class by value is there.
    row("trivial_abi", Ignore, false),
    // Naming the declaration is an error, so there is nothing to bind. Read
    // from the declaration's availability, which also sees an `availability`
    // attribute making it unavailable for the target, and a macro's spelling.
    row("unavailable", Refuse, false),
    row("unused", Ignore, true),
    row("used", Ignore, true),
    // bindgen leaves out a function whose visibility is not the default.
    row("visibility", Ignore, true),
    // As `nodiscard`, which clang also reports under this name.
    row("warn_unused_result", Carry, true),
];

/// What autocxx does about an attribute [`POLICY`] does not list: it is
/// recorded, and a function carrying one is called through a wrapper rather
/// than taken to allow its address to be taken.
pub const UNKNOWN: Rule = row("", Wrapper, false);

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
                    callbacks::AttributeTarget::Receiver => AttributeTarget::Receiver,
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
            if rule("unavailable").action == Refuse {
                return Some(AttributeRefusal {
                    attribute: "unavailable".to_owned(),
                    message: message.clone(),
                });
            }
        }
        self.attributes
            .iter()
            .find(|attribute| rule(&attribute.name).action == Action::Refuse)
            .map(|attribute| AttributeRefusal {
                attribute: attribute.name.clone(),
                message: attribute.message.clone(),
            })
    }

    /// Where C++ says a result must not be dropped and [`POLICY`] carries
    /// that.
    #[must_use]
    pub fn must_use(&self) -> Option<MustUse> {
        self.attributes
            .iter()
            .filter(|attribute| {
                matches!(attribute.name.as_str(), "nodiscard" | "warn_unused_result")
                    && rule(&attribute.name).action == Carry
            })
            .map(|attribute| attribute.message.clone())
            .reduce(Option::or)
            .map(|message| MustUse { message })
    }

    /// The `#[must_use]` the Rust binding carries, with C++'s message.
    #[must_use]
    pub fn rust_must_use(&self) -> Option<syn::Attribute> {
        let must_use = self.must_use()?;
        Some(must_use.message.map_or_else(
            || parse_quote! { #[must_use] },
            |note| parse_quote! { #[must_use = #note] },
        ))
    }

    /// Whether C++ says the function never returns, and [`POLICY`] carries
    /// that into Rust.
    #[must_use]
    pub fn never_returns(&self) -> bool {
        rule("noreturn").action == Carry
            && self
                .attributes
                .iter()
                .any(|attribute| attribute.name == "noreturn")
    }

    /// The `#[deprecated]` the Rust binding carries, with C++'s message,
    /// where naming the declaration warns.
    #[must_use]
    pub fn rust_deprecation(&self) -> Option<syn::Attribute> {
        if rule("deprecated").action != Carry {
            return None;
        }
        match &self.availability {
            Availability::Deprecated {
                message: Some(note),
            } => Some(parse_quote! { #[deprecated(note = #note)] }),
            Availability::Deprecated { message: None } => Some(parse_quote! { #[deprecated] }),
            Availability::Available | Availability::Unavailable { .. } => None,
        }
    }

    /// Whether the function these are the facts of is called through a C++
    /// wrapper, which names it, for an attribute on it or its parameters.
    #[must_use]
    pub fn needs_wrapper(&self) -> bool {
        self.attributes
            .iter()
            .any(|attribute| rule(&attribute.name).action == Wrapper)
    }

    /// The `enable_if` whose condition names one of `parameters`, the names
    /// of the function's parameters, where one does.
    #[must_use]
    pub fn condition_on_arguments(&self, parameters: &[String]) -> Option<&Attribute> {
        self.enable_if_naming(|word| parameters.iter().any(|parameter| parameter == word))
            .map(|(attribute, _)| attribute)
    }

    /// The `enable_if` whose condition may name one of `parameters` through
    /// a macro, and the macro's name or parameter, where one may. Its
    /// condition is read as written, so a macro could stand for a parameter
    /// of the function which no word of it names.
    #[must_use]
    pub fn condition_through_macro<'a>(
        &'a self,
        macros: &MacroReplacements,
        parameters: &[String],
    ) -> Option<(&'a Attribute, &'a str)> {
        self.enable_if_naming(|word| macros.may_name(word, parameters))
    }

    /// The `enable_if` a word of whose condition `names` picks, with the word.
    fn enable_if_naming(&self, names: impl Fn(&str) -> bool) -> Option<(&Attribute, &str)> {
        self.attributes
            .iter()
            .filter(|attribute| attribute.name == "enable_if")
            .find_map(|attribute| {
                let condition = attribute.arguments.first()?;
                condition
                    .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .find(|word| names(word))
                    .map(|word| (attribute, word))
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

    /// What C++ marks as what a returned reference borrows from: parameters
    /// by position, and the receiver.
    #[must_use]
    pub fn borrow_sources(&self) -> Vec<BorrowSource> {
        self.attributes
            .iter()
            .filter(|attribute| rule(&attribute.name).action == Borrow)
            .filter_map(|attribute| match attribute.target {
                AttributeTarget::Parameter(index) => Some(BorrowSource::Position(index)),
                AttributeTarget::Receiver => Some(BorrowSource::Receiver),
                AttributeTarget::Declaration => None,
            })
            .collect()
    }

    /// Whether C++ says the function keeps a reference to an argument past
    /// the call, which no Rust signature can say.
    #[must_use]
    pub fn captures_argument(&self) -> bool {
        self.attributes
            .iter()
            .any(|attribute| rule(&attribute.name).action == Unsafe)
    }

    /// Whether C++ may overlap the data member with others, which no Rust
    /// field can be.
    #[must_use]
    pub fn overlaps(&self) -> bool {
        self.attributes
            .iter()
            .any(|attribute| rule(&attribute.name).action == Layout)
    }
}

/// The attributes each declaration other than a function carries in Rust, by
/// the name of its binding: `#[deprecated]`, and `#[must_use]` on a type; and
/// the `#[deprecated]` of the members and enumerators it declares, by their
/// Rust names.
#[derive(Debug, Default)]
pub struct CarriedAttributes {
    deprecated: HashMap<QualifiedName, syn::Attribute>,
    must_use: HashMap<QualifiedName, syn::Attribute>,
    members: HashMap<QualifiedName, HashMap<String, syn::Attribute>>,
    /// The deprecated bitfields of each class, by what their accessors read.
    bitfields: HashMap<QualifiedName, Vec<DeprecatedBitfield>>,
    /// C++'s layout of each non-POD class with a member C++ may overlap with
    /// others, or holding such a class, which bindgen's struct cannot have.
    storage: HashMap<QualifiedName, callbacks::TypeLayout>,
}

impl CarriedAttributes {
    /// Record what `facts` say of the declaration bound as `name`.
    pub fn add_item(&mut self, name: &QualifiedName, facts: &AttributeFacts) {
        if let Some(attribute) = facts.rust_deprecation() {
            self.deprecated.insert(name.clone(), attribute);
        }
    }

    /// Record what `facts` say of the class or enum bound as `name`.
    pub fn add_type(&mut self, name: &QualifiedName, facts: &AttributeFacts) {
        self.add_item(name, facts);
        if let Some(attribute) = facts.rust_must_use() {
            self.must_use.insert(name.clone(), attribute);
        }
    }

    /// Record what `facts` say of `member`, declared in `owner`.
    pub fn add_member(&mut self, owner: &QualifiedName, member: &str, facts: &AttributeFacts) {
        if let Some(attribute) = facts.rust_deprecation() {
            self.members
                .entry(owner.clone())
                .or_default()
                .insert(member.to_owned(), attribute);
        }
    }

    /// Record what `facts` say of a bitfield of `owner` whose accessors read
    /// `width` bits from `offset_into_unit` in the allocation unit
    /// `unit_field`.
    pub fn add_bitfield(
        &mut self,
        owner: &QualifiedName,
        unit_field: &str,
        offset_into_unit: usize,
        width: u32,
        facts: &AttributeFacts,
    ) {
        if let Some(attribute) = facts.rust_deprecation() {
            self.bitfields
                .entry(owner.clone())
                .or_default()
                .push(DeprecatedBitfield {
                    unit_field: unit_field.to_owned(),
                    offset_into_unit,
                    width,
                    attribute,
                });
        }
    }

    /// The deprecated bitfields of `owner`.
    #[must_use]
    pub fn bitfields(&self, owner: &QualifiedName) -> &[DeprecatedBitfield] {
        self.bitfields.get(owner).map_or(&[], Vec::as_slice)
    }

    /// Record that the non-POD class bound as `name` has a member C++ may
    /// overlap with others, and the layout C++ gives it.
    pub fn add_overlapping(&mut self, name: &QualifiedName, layout: callbacks::TypeLayout) {
        self.storage.insert(name.clone(), layout);
    }

    /// The layout of the opaque storage of the class bound as `name`, where
    /// bindgen's struct cannot give it.
    #[must_use]
    pub fn storage(&self, name: &QualifiedName) -> Option<callbacks::TypeLayout> {
        self.storage.get(name).copied()
    }

    /// The `#[deprecated]` of the declaration bound as `name`.
    #[must_use]
    pub fn deprecation(&self, name: &QualifiedName) -> Option<&syn::Attribute> {
        self.deprecated.get(name)
    }

    /// The `#[must_use]` of the class or enum bound as `name`.
    #[must_use]
    pub fn must_use(&self, name: &QualifiedName) -> Option<&syn::Attribute> {
        self.must_use.get(name)
    }

    /// The `#[deprecated]` of `member` of `owner`.
    #[must_use]
    pub fn member_deprecation(
        &self,
        owner: &QualifiedName,
        member: &str,
    ) -> Option<&syn::Attribute> {
        self.members.get(owner)?.get(member)
    }

    /// Whether nothing carries anything.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.deprecated.is_empty() && self.must_use.is_empty() && self.members.is_empty()
    }
}

/// A deprecated bitfield, by what tells its accessors from any other
/// function: the allocation unit they read and the bits.
#[derive(Debug, Clone)]
pub struct DeprecatedBitfield {
    /// The field holding the allocation unit.
    pub unit_field: String,
    /// The first bit, counted from the start of the unit.
    pub offset_into_unit: usize,
    /// How many bits.
    pub width: u32,
    /// The `#[deprecated]` its accessors carry.
    pub attribute: syn::Attribute,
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
