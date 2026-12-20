// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Why a declaration was not bound, and what the user is told about it.

use super::api::ApiName;
use super::convert_error::{ErrorContext, ErrorContextType};
use autocxx_parser::{CALLBACK, DERIVE, ENUM_STYLE, MOVABLE, RETURNS_BORROW_FROM, SMART_POINTER};
use std::fmt::Display;
use syn::{ForeignItem, Ident, Item};

/// What the user is told about a declaration which was not bound.
#[derive(Clone, Debug)]
pub enum Note {
    /// A documentation stub standing in for the item.
    Stub(ErrorContext),
    /// Nothing of its own: [`Quiet`] says why none is owed.
    Quiet(Quiet),
}

impl Note {
    /// The note for an error raised about an item under `ctx`: a stub under
    /// it, or none where the item has no name.
    #[must_use]
    pub fn for_context(ctx: Option<ErrorContext>) -> Self {
        ctx.map_or(Self::Quiet(Quiet::Unnamed), Self::Stub)
    }
}

/// Why a declaration which was not bound has no note of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Quiet {
    /// A method a Rust subclass implements or calls through its superclass:
    /// the superclass carries the note.
    #[error("the superclass's member carries the note")]
    SubclassMember,
    /// An item with no name a stub could go under.
    #[error("it has no name a note could go under")]
    Unnamed,
    /// A constructor of an abstract class, which C++ cannot call.
    #[error("its class is abstract")]
    AbstractConstructor,
    /// A type an `extern_cpp_type!` directive binds to a Rust type instead.
    #[error("an extern_cpp_type! directive names a Rust type for it")]
    ReplacedByExternCppType,
    /// A second refusal, or a second variable, under a name already holding
    /// one.
    #[error("another item under its name is already noted")]
    Duplicate,
}

/// The doc line of the stub standing in for a declaration which was not
/// bound because of `reason`.
#[must_use]
pub fn stub_doc(reason: &impl Display) -> String {
    format!(" autocxx bindings couldn't be generated: {reason}")
}

/// The doc line saying which C++ declaration an item stands for and why its
/// name is not that declaration's: `why` completes the sentence.
#[must_use]
pub fn cpp_name_doc(cpp_name: &str, why: &str) -> String {
    format!(" C++: `{cpp_name}`, {why}.")
}

/// The doc line naming the C++ declaration an item's stub stands for, where
/// the stub's name is not that declaration's.
#[must_use]
pub fn stub_cpp_name_doc(name: &ApiName, stub: &ErrorContextType) -> Option<String> {
    let (ErrorContextType::Item(id) | ErrorContextType::SanitizedItem { display: id, .. }) = stub
    else {
        return None;
    };
    // Only a C++ name bindgen reported: one rebuilt from a Rust name can be
    // wrong.
    let cpp_name = name
        .nested_cpp_spelling()
        .or_else(|| name.renamed_cpp_spelling())?;
    let id = id.to_string();
    let renamed = cpp_name.rsplit("::").next().is_some_and(|last| last != id);
    renamed.then(|| cpp_name_doc(&cpp_name, &format!("noted as `{id}`")))
}

/// Kinds of declaration bindgen drops before autocxx sees them, so that no
/// reason is ever recorded for one. An entry goes when autocxx learns of its
/// kind.
const UNREPORTED_DECLARATIONS: &[&str] = &[
    "a function-like macro, or one whose value is not a constant",
    "a friend function defined only inside its class",
    "a function with hidden visibility",
    "a declaration in an anonymous namespace, which no directive can name",
];

/// The kinds of declaration of [`UNREPORTED_DECLARATIONS`], as one clause.
#[must_use]
pub fn unreported_declarations() -> String {
    UNREPORTED_DECLARATIONS.join("; ")
}

/// What a directive which matched nothing is told: advice of its own for a
/// directive which has some, the shared advice otherwise.
#[must_use]
pub fn directive_matched_nothing(directive: &str, request: &str) -> String {
    match directive {
        CALLBACK => format!("The 'callback' directive for '{request}' matched no function autocxx saw, so it did nothing. Perhaps it was mis-spelled, or written without the namespace or class which declares the function, or names one no 'generate' directive brings in?"),
        DERIVE => format!("The 'derive' directive for '{request}' matched nothing autocxx generated. Perhaps this was mis-spelled, or you didn't qualify the name with any namespaces, or there is no 'generate' directive for it?"),
        ENUM_STYLE => format!("The 'enum_style' directive for '{request}' matched no enum, so its style applies to nothing: none bindgen wrote out, and none with enumerators which the headers declare. Name the enum as C++ spells it, with its namespaces and any enclosing class: 'ns::Outer::Status'. An anonymous enum is named by one of its enumerators."),
        MOVABLE => format!("The 'movable' directive for '{request}' named no class autocxx found as the mapped type of a bound std::map or std::unordered_map, the element of a std::list, std::deque or std::forward_list or the mapped type of a std::multimap or std::unordered_multimap, so it permitted nothing. Name the class in full as C++ spells it, with any enclosing class: 'ns::Outer::Value'."),
        RETURNS_BORROW_FROM => format!("The 'returns_borrow_from' directive for '{request}' reached no function which returns a reference, so it promised nothing about anything. Perhaps it was mis-spelled, or written without the namespace or the class which declares the function, or names something no 'generate' directive brings in - or names a function which returns something other than a reference, which has no lifetime for a directive to be about."),
        SMART_POINTER => format!("The 'smart_pointer' directive for '{request}' matched no template instantiation. Name the class template - 'smart_pointer!(\"MyPtr\")', not 'MyPtr<Widget>' - and check that something autocxx generates uses an instantiation of it; a directive which matches nothing would leave you without the accessor you asked for."),
        _ => format!("The '{directive}' directive for '{request}' matched nothing autocxx saw, so it did nothing. Perhaps it was mis-spelled, or written without the namespace which declares the item, or names something no 'generate' directive brings in?"),
    }
}

/// The name of an item bindgen wrote, where the item has one: the name a
/// note about it goes under.
#[must_use]
pub fn item_ident(item: &Item) -> Option<&Ident> {
    match item {
        Item::Const(i) => Some(&i.ident),
        Item::Enum(i) => Some(&i.ident),
        Item::ExternCrate(i) => Some(&i.ident),
        Item::Fn(i) => Some(&i.sig.ident),
        Item::Macro(i) => i.ident.as_ref(),
        Item::Mod(i) => Some(&i.ident),
        Item::Static(i) => Some(&i.ident),
        Item::Struct(i) => Some(&i.ident),
        Item::Trait(i) => Some(&i.ident),
        Item::TraitAlias(i) => Some(&i.ident),
        Item::Type(i) => Some(&i.ident),
        Item::Union(i) => Some(&i.ident),
        _ => None,
    }
}

/// [`item_ident`], for an item of a foreign module.
#[must_use]
pub fn foreign_item_ident(item: &ForeignItem) -> Option<&Ident> {
    match item {
        ForeignItem::Fn(i) => Some(&i.sig.ident),
        ForeignItem::Static(i) => Some(&i.ident),
        ForeignItem::Type(i) => Some(&i.ident),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{foreign_item_ident, item_ident};
    use syn::{parse_quote, ForeignItem, Item};

    /// An item of a kind autocxx does not expect is noted under its own
    /// name where it has one, and goes unnamed where it has none.
    #[test]
    fn unexpected_items_are_noted_under_their_names() {
        let named: Item = parse_quote! { pub trait Unexpected {} };
        assert_eq!(
            item_ident(&named).map(ToString::to_string).as_deref(),
            Some("Unexpected")
        );
        let unnamed: Item = parse_quote! { impl Unexpected for u8 {} };
        assert!(item_ident(&unnamed).is_none());
        let foreign: ForeignItem = parse_quote! { pub type Opaque; };
        assert_eq!(
            foreign_item_ident(&foreign)
                .map(ToString::to_string)
                .as_deref(),
            Some("Opaque")
        );
        let verbatim: ForeignItem = parse_quote! { some_macro!(); };
        assert!(foreign_item_ident(&verbatim).is_none());
    }
}
