// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Repairs the bindgen-generated mod, which autocxx emits verbatim,
//! in the cases where bindgen hands us Rust that could never compile.
//!
//! # Unbound template parameters
//!
//! With some standard library headers (particularly newer libc++,
//! e.g. Xcode 26), bindgen emits type aliases for class-scoped
//! typedefs where the right-hand side still names a template
//! parameter of the enclosing C++ class, but the alias itself
//! declares no such generic parameter:
//!
//! ```text
//! pub type basic_string___self_view = root::std::basic_string_view<_CharT>;
//! ```
//!
//! `_CharT` is not declared anywhere, so the generated code fails
//! with E0425 "cannot find type `_CharT` in this scope". See
//! google/autocxx#1480 and google/autocxx#1051. Since autocxx
//! includes bindgen's output verbatim, we must prune such items
//! before emitting the mod.
//!
//! Removal is safe for anything that referenced a pruned alias by
//! that bare name or by its path from `root`: it could not have
//! compiled either, and alias chains are handled by pruning to a
//! fixpoint. Known limitation:
//! a struct *field* typed via a multi-segment path to a pruned
//! alias (e.g. `root::std::__tree___end_node_t`) is left dangling —
//! the struct was equally uncompilable before, but fixing it needs
//! a cascade to opaque the containing struct, tracked separately.
//!
//! # Colliding names
//!
//! bindgen names a member of a class by joining the names of its
//! ancestors, so `Outer::Inner` becomes `Outer_Inner` and two such
//! `Inner`s never collide. That breaks down for members of a class
//! *template specialization*: bindgen does not record the
//! specialization as the member's parent, so the member is emitted
//! into an enclosing module under its own bare name. Two distinct
//! C++ types then land on one Rust name:
//!
//! ```text
//! pub type iterator = root::pointer;      // absl::cj<l>::iterator
//! pub struct iterator { _unused: [u8; 0] } // absl::j::ct<..>::iterator
//! ```
//!
//! which is E0428, "the name `iterator` is defined multiple times".
//! See google/autocxx#490. (Not to be confused with
//! google/autocxx#486, where two types from *different* namespaces
//! collide in the flat `cxx::bridge` namespace; `check_names` catches
//! that one and reports it.)
//!
//! We cannot repair this by renaming. Every reference bindgen emitted
//! (`root::iterator` in a field, in a type alias, in an `extern "C"`
//! signature) names whichever of the two types the C++ meant, and
//! bindgen's output no longer records which — so renaming one of them
//! would have to guess at each reference site, and guessing wrong
//! silently rewires an FFI signature to the wrong type. Instead we
//! collapse the collision into a single opaque placeholder, so that
//! every reference still resolves and the mod compiles. The placeholder
//! derives `Default`, which the struct holding a field of the collapsed
//! type already claims - see below for why that derive is there.
//!
//! That is only sound for a name the *parse phase* recorded as
//! duplicated, which is why the caller passes that set in rather than
//! letting us infer it from the emitted mod. For such a name,
//! `ApiVec::push` has already replaced every API with an
//! `Api::IgnoredItem`, so nothing depending on it can be generated and
//! the references left behind are debris. A name which merely *looks*
//! duplicated carries no such guarantee: the parse phase skips some
//! declarations (an unrepresentable struct, say) while a type alias of
//! the same name survives, is re-exported verbatim, and may be
//! genuinely referenced. Collapsing that would quietly turn an alias
//! of a pointer into a zero-sized struct, so we leave it alone.
//!
//! # Unwanted `Default`
//!
//! We ask bindgen to `derive_default`, because a struct containing
//! bitfields is otherwise built in Rust only by naming each allocation
//! unit and padding field bindgen wrote for it.
//! For a struct whose fields are all default-able that is exactly what
//! we want - bindgen adds `#[derive(Default)]` and every field
//! supplies its own default. It also has a consequence we don't want,
//! which this pass withdraws. (An enum gets no `Default` derive: the
//! vendored bindgen leaves it out.)
//!
//! For a type which *cannot* derive `Default`, bindgen instead writes
//! an `impl Default` of its own which zeroes the object's bytes. That
//! is a defensible default for C, and wrong for us: a struct holding a
//! Rust `enum` whose discriminants don't include 0 - precisely the
//! shape `enum_style!(RustifiedEnum, ...)` exists to produce - would
//! hand out an enum value which is none of its variants, which is
//! undefined behaviour, reachable from entirely safe Rust.
//!
//! bindgen offers no switch separating the two: its `no_default`
//! blocklist suppresses the derive as well, being consulted by the
//! derive analysis itself. So we keep the derives and drop the
//! zero-filling impls here. For the types that had one, this restores
//! exactly the previous behaviour: before we turned `derive_default`
//! on, bindgen wrote neither a derive nor an impl for them.
//!
//! "Zero-filling" is meant literally, and is what the pass matches on.
//! Not every hand-written `Default` in the bindgen output is one:
//! bindgen also writes `Default` for its own `__BindgenUnionField` and
//! `__BindgenOpaqueArray` helpers, regardless of `derive_default`, and
//! those construct a value properly rather than zeroing bytes. They
//! are none of our business and are left alone.
//!
//! # Bitfield accessors which transmute
//!
//! A bitfield lives in an allocation unit bindgen represents as a byte
//! array, and its accessors move the bits between that array and the
//! field's own Rust type with `mem::transmute`: the getter reads a
//! `u64` out of the unit, casts it to the unsigned integer of the
//! field's width, and transmutes that to the field's type; the setter
//! and the `new_bitfield_N` constructor go the other way.
//!
//! Where such a transmute is between two scalars that `as` could
//! convert just as well - `u32` to `i32`, `bool` to `u8` - rustc's
//! `unnecessary_transmutes` lint says so. It warns by default, so
//! anyone building the generated code with `-D warnings` cannot
//! compile a struct containing a bitfield at all; that is how it
//! reached us, through `llvm::ErrorOr` in `examples/llvm`.
//!
//! So this pass writes those conversions the way the lint asks for:
//!
//! | field type | getter | setter |
//! |---|---|---|
//! | the unit's own integer | the unit's value unchanged | the value unchanged |
//! | another integer of that width | `as` the field's type | `as` the unit's integer |
//! | `bool` | `!= 0` | `as` the unit's integer |
//!
//! Each is exactly what the transmute did. Two same-width integers
//! differing only in signedness have the same object representation,
//! so an `as` cast between them reinterprets the bits and changes
//! nothing else - and the width is bindgen's own, since it picks the
//! unit's integer from the layout of the field's type. A `bool` is
//! `0` or `1` and nothing else, so `as` produces the byte the
//! transmute would have; back the other way `!= 0` agrees with the
//! transmute on those two values and, unlike it, is not undefined
//! behaviour on any other.
//!
//! The first row covers more than it looks: `unsigned` reaches Rust as
//! `::std::os::raw::c_uint` while the allocation unit deals in `u32`,
//! and those are one type under two names. Casting between them would
//! be `clippy::unnecessary_cast` - this same problem in another lint's
//! clothing - so the pass writes no cast whenever both sides are
//! fixed-width unsigned types, and lets rustc confirm they agree.
//!
//! Which row a field lands in is a question about the type it finally
//! names rather than the name it was declared with, since that is what
//! rustc lints, so the pass follows the mod's own `typedef`s: a field
//! declared `Handle h : 4` is seen for the `int` it is.
//!
//! Anything else keeps its transmute. In particular a bitfield of C++
//! `enum` type transmutes an integer into a Rust enum, which no cast
//! can express - and rustc knows that, which is why the lint leaves it
//! alone too.
//!
//! Dropping the transmute from a getter or setter empties the `unsafe`
//! block around it, and an `unsafe` block with nothing unsafe left in
//! it is `unused_unsafe`: the same problem again, wearing a different
//! lint. So the pass has to decide about that block too, and only does
//! so for accessors it recognizes in full - it has to be able to see
//! what is left:
//!
//! * a bitfield of a struct reads its allocation unit as
//!   `self._bitfield_1.get(..)` or `get_const::<..>()`, inherent methods of
//!   bindgen's `__BindgenBitfieldUnit` and safe, so the block goes;
//! * a bitfield of a `union` reaches the unit through
//!   `self._bitfield_1.as_ref().get(..)`, and
//!   `__BindgenUnionField::as_ref` is an `unsafe fn`, so the block
//!   stays;
//! * a union whose members are all bitfields is a Rust `union`, whose
//!   accessors read `self._bitfield_1` as a struct's do, but reading a
//!   field of a `union` is `unsafe`, so the block stays there too;
//! * the `_raw` accessors, which are `unsafe fn`s that dereference the
//!   pointer they are handed, keep theirs whatever else they do.
//!
//! bindgen marks each accessor `#[allow(unnecessary_transmutes)]`. The
//! attribute goes from an accessor the pass recognizes once the transmute
//! left in it, if any, converts an integer to a type the pass can see is not
//! a scalar, such as an `enum`, which the lint does not cover. A type it
//! cannot see through keeps the attribute.
//!
//! An accessor of some other shape is emitted exactly as bindgen wrote
//! it, transmute and all. The `new_bitfield_N` constructor needs none of
//! this reasoning - each field there is converted inside an `unsafe`
//! block holding that transmute and nothing else, so the block goes with
//! the transmute it wrapped - but it is matched just as narrowly, so
//! that the pass only ever reaches the statements documented below.
//!
//! What makes it safe to do all this by matching on syntax, without
//! knowing any of the types involved, is that rustc checks every
//! assumption afterwards. A cast between types of different widths is
//! not a silent truncation here: it is written where bindgen wrote its
//! own type annotation or return type, so a disagreement about the
//! width is a type error. A cast we write for two names of one type is
//! merely redundant. And an `unsafe` block removed from a body that
//! still needed one is E0133, a hard error, not a quiet loss of
//! checking. If a future bindgen writes some different shape, the
//! worst it can do is stop matching, which brings the lint back and
//! fails the test that brought us here.
//!
//! # Newtype enum fields
//!
//! bindgen writes a newtype enum's field as the C type of its underlying
//! type, and that is not always the type autocxx reads it as. `c_char` is
//! Rust's view of the target's `char`, which options such as
//! `-funsigned-char` change for C++ and not for Rust; a typedef of the
//! underlying type is written as the typedef. So the field becomes the
//! fixed-width integer of the signedness and width clang reported, or for a
//! character type other than `char` autocxx's newtype of it
//! (`autocxx::c_char16_t`), in which case bindgen's bare integer in each
//! enumerator's constant is wrapped in that newtype too. The enum also
//! derives `Copy`, which bindgen leaves to `derive_copy` for every type.
//! A variable C++ declares with the enum's name in the same scope is
//! dropped: the tuple struct's constructor holds that name in Rust's value
//! namespace, and the parse phase keeps the name for the enum. A bitfield of
//! the enum's type is stored by the newtype's field, as bindgen's
//! `val as _` casts only a Rust enum.

use indexmap::map::IndexMap as HashMap;
use indexmap::set::IndexSet as HashSet;
use proc_macro2::{TokenStream, TokenTree};
use quote::ToTokens;
use syn::{
    parse_quote, Attribute, BinOp, Block, Expr, FnArg, ForeignItem, GenericArgument, GenericParam,
    Ident, ImplItem, ImplItemFn, Item, ItemMod, Local, Pat, Path, PathArguments, ReturnType,
    Signature, Stmt, Type, TypeParamBound, UseTree,
};

use crate::attributes::{CarriedAttributes, DeprecatedBitfield};
use crate::conversion::derives::DeriveRequests;
use crate::types::{is_va_list, make_ident, Namespace, QualifiedName};

/// What the generated code outside the bindgen mod names: each identifier it
/// spells.
pub(super) struct NamedOutside {
    idents: HashSet<String>,
}

impl NamedOutside {
    pub(super) fn of<'a>(items: impl IntoIterator<Item = &'a Item>) -> Self {
        let mut idents = HashSet::new();
        for item in items {
            idents_in(item.to_token_stream(), &mut idents);
        }
        Self { idents }
    }
}

fn idents_in(tokens: TokenStream, idents: &mut HashSet<String>) {
    for tree in tokens {
        match tree {
            TokenTree::Ident(ident) => {
                idents.insert(ident.to_string());
            }
            TokenTree::Group(group) => idents_in(group.stream(), idents),
            TokenTree::Punct(_) | TokenTree::Literal(_) => {}
        }
    }
}

/// Removes the functions bindgen declares which nothing in the generated code
/// calls, and the inherent methods bindgen writes only to call them.
///
/// autocxx calls C++ through cxx, so these declarations are left over from
/// parsing. They are not harmless: two `include_cpp!` blocks each declare a
/// class's members against their own copy of the class, and where rustc
/// cannot prove the copies alike - a layout which reaches itself through a
/// function pointer, as `std::ios_base` does - it reports each pair as
/// `clashing_extern_declarations`. A class template's members have no symbol
/// at all: bindgen gives each its own name as its `#[link_name]`, shared by
/// overloads and by like-named members in another namespace.
///
/// Kept are a declaration named elsewhere - by path from its own module or
/// another, by import, in a macro, or anywhere outside the bindgen mod.
/// bindgen's methods go from every type, a re-exported one included: autocxx
/// binds each member it can through cxx, and refuses the others with a note.
/// Variables are left to [`remove_unused_variables`].
pub(super) fn remove_unused_functions(bindgen_mod: &mut ItemMod, outside: &NamedOutside) {
    let mut declared = HashSet::new();
    declarations_in(bindgen_mod, &mut Vec::new(), &mut declared);
    if declared.is_empty() {
        return;
    }
    let names: HashSet<String> = declared.iter().map(|(_, name)| name.clone()).collect();
    let forwarders = Forwarders {
        declared: &declared,
        names: &names,
        outside,
    };
    forwarders.remove_from(bindgen_mod, &mut Vec::new());
    let mut used = HashSet::new();
    uses_in(bindgen_mod, &mut Vec::new(), &names, &mut used);
    remove_unused_declarations(bindgen_mod, &mut Vec::new(), &used, outside);
}

/// Allows `improper_ctypes` on each variable bindgen declares, and on nothing
/// else in the mod. A variable is declared with its C++ type, which bindgen
/// may render as a struct of no fields where it cannot lay the class out, and
/// rustc before 1.89 reports a 128-bit integer there. Neither is read through a
/// wrong layout: only a scalar, enum, POD class or pointer to none of bindgen's
/// types is re-exported, any other class is reached by reference through a cxx
/// getter, and `i128`/`u128` have `__int128`'s layout since Rust 1.77, older
/// than the MSRV.
pub(super) fn allow_improper_ctypes_on_variables(item_mod: &mut ItemMod) {
    for item in item_mod.content.iter_mut().flat_map(|(_, items)| items) {
        match item {
            Item::ForeignMod(foreign) => {
                for foreign_item in &mut foreign.items {
                    if let syn::ForeignItem::Static(s) = foreign_item {
                        s.attrs.push(parse_quote! { #[allow(improper_ctypes)] });
                    }
                }
            }
            Item::Mod(m) => allow_improper_ctypes_on_variables(m),
            _ => {}
        }
    }
}

/// Removes the variables and constants bindgen declares at module scope which
/// nothing in the generated code names, as [`remove_unused_functions`] does
/// for functions. A directive naming one re-exports it, which names it; the
/// accessors of a static data member reach it through cxx.
///
/// The `pub use .. as` aliases bindgen writes for typedefs of enums go the same
/// way: the bindgen mod is private, so rustc reports one nothing names as an
/// unused import.
pub(super) fn remove_unused_variables(bindgen_mod: &mut ItemMod, outside: &NamedOutside) {
    // A constant or alias may be named only by another which goes.
    loop {
        let mut declared = HashSet::new();
        variables_in(bindgen_mod, &mut Vec::new(), &mut declared);
        let names: HashSet<String> = declared.iter().map(|(_, name)| name.clone()).collect();
        let mut used = HashSet::new();
        uses_in(bindgen_mod, &mut Vec::new(), &names, &mut used);
        uses_in_declarations(bindgen_mod, &mut Vec::new(), &names, &mut used);
        declared.retain(|variable @ (_, name)| {
            !outside.idents.contains(name) && !used.contains(variable)
        });
        if declared.is_empty() {
            return;
        }
        remove_variables(bindgen_mod, &mut Vec::new(), &declared);
    }
}

/// Removes the record bindgen writes for `va_list` where the target makes it
/// one, with its impls and the aliases naming it, when nothing else names
/// them: `__va_list_tag` on x86-64 System V, `std::__va_list` on AAPCS64,
/// which newer libclang hands over at the top level. autocxx binds `va_list`
/// on no target (see [`crate::types::is_va_list`]), so the record is left
/// over from parsing once the declarations using it are gone. Anything
/// still named elsewhere is kept.
pub(super) fn remove_va_list_records(bindgen_mod: &mut ItemMod, outside: &NamedOutside) {
    let mut removable = HashSet::new();
    va_list_records_in(bindgen_mod, &mut Vec::new(), &mut removable);
    if removable.is_empty() {
        return;
    }
    // An alias of the record goes with it, unless something names the alias.
    aliases_of(bindgen_mod, &mut removable);
    loop {
        let mut named = HashSet::new();
        names_beside(bindgen_mod, &removable, &mut named);
        let before = removable.len();
        removable.retain(|name| !outside.idents.contains(name) && !named.contains(name));
        if removable.len() == before {
            break;
        }
    }
    if !removable.is_empty() {
        remove_named_types(bindgen_mod, &removable);
    }
}

/// The records directly in `item_mod` and its modules which
/// [`crate::types::is_va_list`] recognises, by bare name. `scope` starts at
/// the bindgen mod, whose first module is bindgen's `root`.
fn va_list_records_in(item_mod: &ItemMod, scope: &mut Vec<String>, found: &mut HashSet<String>) {
    let Some((_, items)) = &item_mod.content else {
        return;
    };
    for item in items {
        match item {
            Item::Struct(s) => {
                let ident = s.ident.to_string();
                let cpp_name = scope
                    .iter()
                    .skip(1)
                    .map(String::as_str)
                    .chain(std::iter::once(ident.as_str()))
                    .collect::<Vec<_>>()
                    .join("::");
                if is_va_list(&QualifiedName::new_from_cpp_name(&cpp_name)) {
                    found.insert(ident);
                }
            }
            Item::Mod(m) => {
                scope.push(m.ident.to_string());
                va_list_records_in(m, scope, found);
                scope.pop();
            }
            _ => {}
        }
    }
}

/// Adds to `names` each type alias which names one of them.
fn aliases_of(item_mod: &ItemMod, names: &mut HashSet<String>) {
    loop {
        let mut aliases = HashSet::new();
        for_each_item(item_mod, &mut |item| {
            if let Item::Type(alias) = item {
                let mut idents = HashSet::new();
                idents_in(alias.ty.to_token_stream(), &mut idents);
                if idents.iter().any(|ident| names.contains(ident)) {
                    aliases.insert(alias.ident.to_string());
                }
            }
        });
        let before = names.len();
        names.extend(aliases);
        if names.len() == before {
            return;
        }
    }
}

/// The idents of `names` spelled by an item which is none of them and no
/// impl of one.
fn names_beside(item_mod: &ItemMod, names: &HashSet<String>, named: &mut HashSet<String>) {
    for_each_item(item_mod, &mut |item| {
        if declared_type_name(item).is_some_and(|name| names.contains(&name)) {
            return;
        }
        let mut idents = HashSet::new();
        idents_in(item.to_token_stream(), &mut idents);
        named.extend(idents.into_iter().filter(|ident| names.contains(ident)));
    });
}

/// The type a struct or alias declares, or an impl is for.
fn declared_type_name(item: &Item) -> Option<String> {
    match item {
        Item::Struct(s) => Some(s.ident.to_string()),
        Item::Type(alias) => Some(alias.ident.to_string()),
        Item::Impl(imp) => match imp.self_ty.as_ref() {
            Type::Path(path) => path
                .path
                .segments
                .last()
                .map(|segment| segment.ident.to_string()),
            _ => None,
        },
        _ => None,
    }
}

/// Calls `f` on each item of `item_mod` and its modules, other than the
/// modules themselves.
fn for_each_item(item_mod: &ItemMod, f: &mut impl FnMut(&Item)) {
    let Some((_, items)) = &item_mod.content else {
        return;
    };
    for item in items {
        if let Item::Mod(m) = item {
            for_each_item(m, f);
        } else {
            f(item);
        }
    }
}

/// Removes the structs and aliases named `names`, and their impls.
fn remove_named_types(item_mod: &mut ItemMod, names: &HashSet<String>) {
    let Some((_, items)) = &mut item_mod.content else {
        return;
    };
    items.retain_mut(|item| {
        if let Item::Mod(m) = item {
            remove_named_types(m, names);
            return true;
        }
        !declared_type_name(item).is_some_and(|name| names.contains(&name))
    });
}

/// An item in a module, by the module's path within the bindgen module.
type Scoped = (Vec<String>, String);

/// The `static`s, named `const`s and enum aliases each module declares.
fn variables_in(item_mod: &ItemMod, scope: &mut Vec<String>, found: &mut HashSet<Scoped>) {
    for item in item_mod.content.iter().flat_map(|(_, items)| items) {
        match item {
            Item::Use(item_use) => {
                if let Some(alias) = alias_of(item_use) {
                    found.insert((scope.clone(), alias.to_string()));
                }
            }
            Item::ForeignMod(foreign) => {
                for foreign_item in &foreign.items {
                    if let syn::ForeignItem::Static(s) = foreign_item {
                        found.insert((scope.clone(), s.ident.to_string()));
                    }
                }
            }
            Item::Const(c) if c.ident != "_" => {
                found.insert((scope.clone(), c.ident.to_string()));
            }
            Item::Mod(m) => {
                scope.push(m.ident.to_string());
                variables_in(m, scope, found);
                scope.pop();
            }
            _ => {}
        }
    }
}

fn remove_variables(item_mod: &mut ItemMod, scope: &mut Vec<String>, unused: &HashSet<Scoped>) {
    let Some((_, items)) = &mut item_mod.content else {
        return;
    };
    items.retain_mut(|item| match item {
        Item::ForeignMod(foreign) => {
            let before = foreign.items.len();
            foreign.items.retain(|foreign_item| match foreign_item {
                syn::ForeignItem::Static(s) => {
                    !unused.contains(&(scope.clone(), s.ident.to_string()))
                }
                _ => true,
            });
            before == 0 || !foreign.items.is_empty()
        }
        Item::Const(c) => !unused.contains(&(scope.clone(), c.ident.to_string())),
        Item::Use(item_use) => alias_of(item_use)
            .is_none_or(|alias| !unused.contains(&(scope.clone(), alias.to_string()))),
        Item::Mod(m) => {
            scope.push(m.ident.to_string());
            remove_variables(m, scope, unused);
            scope.pop();
            true
        }
        _ => true,
    });
}

/// The name a `pub use .. as` binds, which is how bindgen writes a typedef of
/// an enum.
fn alias_of(item_use: &syn::ItemUse) -> Option<&Ident> {
    if !matches!(item_use.vis, syn::Visibility::Public(_)) {
        return None;
    }
    let mut tree = &item_use.tree;
    while let UseTree::Path(path) = tree {
        tree = &path.tree;
    }
    let UseTree::Rename(rename) = tree else {
        return None;
    };
    Some(&rename.rename)
}

/// `pub use a::b as C;` as `pub type C = a::b;`, carrying `attribute`.
fn use_as_type_alias(item_use: &syn::ItemUse, attribute: &Attribute) -> Option<syn::ItemType> {
    let mut segments: Vec<&Ident> = Vec::new();
    let mut tree = &item_use.tree;
    while let UseTree::Path(path) = tree {
        segments.push(&path.ident);
        tree = &path.tree;
    }
    let UseTree::Rename(rename) = tree else {
        return None;
    };
    let target = &rename.ident;
    let alias = &rename.rename;
    let attrs = &item_use.attrs;
    Some(parse_quote! {
        #(#attrs)*
        #attribute
        pub type #alias = #(#segments::)* #target;
    })
}

/// Notes what the items of extern blocks name: a kept static's type may name
/// an alias.
fn uses_in_declarations(
    item_mod: &mut ItemMod,
    scope: &mut Vec<String>,
    names: &HashSet<String>,
    used: &mut HashSet<Scoped>,
) {
    let Some((_, items)) = &mut item_mod.content else {
        return;
    };
    for item in items {
        match item {
            Item::ForeignMod(foreign) => {
                for foreign_item in &mut foreign.items {
                    syn::visit_mut::VisitMut::visit_foreign_item_mut(
                        &mut Uses { scope, names, used },
                        foreign_item,
                    );
                }
            }
            Item::Mod(m) => {
                scope.push(m.ident.to_string());
                uses_in_declarations(m, scope, names, used);
                scope.pop();
            }
            _ => {}
        }
    }
}

fn declarations_in(item_mod: &ItemMod, scope: &mut Vec<String>, found: &mut HashSet<Scoped>) {
    let Some((_, items)) = &item_mod.content else {
        return;
    };
    for item in items {
        match item {
            Item::ForeignMod(foreign) => {
                for foreign_item in &foreign.items {
                    if let syn::ForeignItem::Fn(f) = foreign_item {
                        found.insert((scope.clone(), f.sig.ident.to_string()));
                    }
                }
            }
            Item::Mod(m) => {
                scope.push(m.ident.to_string());
                declarations_in(m, scope, found);
                scope.pop();
            }
            _ => {}
        }
    }
}

/// Finds the inherent methods bindgen writes to call a declared function.
struct Forwarders<'a> {
    declared: &'a HashSet<Scoped>,
    names: &'a HashSet<String>,
    outside: &'a NamedOutside,
}

impl Forwarders<'_> {
    fn remove_from(&self, item_mod: &mut ItemMod, scope: &mut Vec<String>) {
        let Some((_, items)) = &mut item_mod.content else {
            return;
        };
        items.retain_mut(|item| match item {
            Item::Impl(imp) if imp.trait_.is_none() => {
                let before = imp.items.len();
                imp.items
                    .retain_mut(|member| !self.only_forwards(member, scope));
                before == 0 || !imp.items.is_empty()
            }
            Item::Mod(m) => {
                scope.push(m.ident.to_string());
                self.remove_from(m, scope);
                scope.pop();
                true
            }
            _ => true,
        });
    }

    fn only_forwards(&self, member: &mut ImplItem, scope: &[String]) -> bool {
        let ImplItem::Fn(f) = member else {
            return false;
        };
        if self.outside.idents.contains(&f.sig.ident.to_string()) {
            return false;
        }
        let mut used = HashSet::new();
        syn::visit_mut::VisitMut::visit_block_mut(
            &mut Uses {
                scope,
                names: self.names,
                used: &mut used,
            },
            &mut f.block,
        );
        used.iter().any(|call| self.declared.contains(call))
    }
}

/// The function a path written in `scope` names, as bindgen writes paths:
/// relative to the module, through `self` and `super`, or from the `root`
/// module every one of its modules imports.
fn resolve(scope: &[String], segments: &[String]) -> Option<Scoped> {
    let (name, modules) = segments.split_last()?;
    let mut module = scope.to_vec();
    for (i, segment) in modules.iter().enumerate() {
        match segment.as_str() {
            "self" => {}
            "super" => {
                module.pop()?;
            }
            "crate" | "" => return None,
            "root" if i == 0 => module = vec![segment.clone()],
            _ => module.push(segment.clone()),
        }
    }
    Some((module, name.clone()))
}

/// Notes the declared functions the code it visits names.
struct Uses<'a> {
    scope: &'a [String],
    names: &'a HashSet<String>,
    used: &'a mut HashSet<Scoped>,
}

impl Uses<'_> {
    fn note(&mut self, segments: &[String]) {
        let named = segments
            .last()
            .is_some_and(|last| self.names.contains(last));
        if let Some(found) = resolve(self.scope, segments).filter(|_| named) {
            self.used.insert(found);
        }
    }

    fn note_tree(&mut self, prefix: &mut Vec<String>, tree: &UseTree) {
        match tree {
            UseTree::Path(path) => {
                prefix.push(path.ident.to_string());
                self.note_tree(prefix, &path.tree);
                prefix.pop();
            }
            UseTree::Name(name) => {
                prefix.push(name.ident.to_string());
                self.note(prefix);
                prefix.pop();
            }
            UseTree::Rename(rename) => {
                prefix.push(rename.ident.to_string());
                self.note(prefix);
                prefix.pop();
            }
            // Everything the module holds may be reached through the glob.
            UseTree::Glob(_) => {
                for name in self.names {
                    prefix.push(name.clone());
                    let found = resolve(self.scope, prefix);
                    prefix.pop();
                    if let Some(found) = found {
                        self.used.insert(found);
                    }
                }
            }
            UseTree::Group(group) => {
                for tree in &group.items {
                    self.note_tree(prefix, tree);
                }
            }
        }
    }

    fn note_tokens(&mut self, tokens: TokenStream) {
        for tree in tokens {
            match tree {
                TokenTree::Ident(ident) if self.names.contains(&ident.to_string()) => {
                    self.used.insert((self.scope.to_vec(), ident.to_string()));
                }
                TokenTree::Group(group) => self.note_tokens(group.stream()),
                _ => {}
            }
        }
    }
}

impl syn::visit_mut::VisitMut for Uses<'_> {
    fn visit_path_mut(&mut self, path: &mut Path) {
        let segments: Vec<String> = path
            .segments
            .iter()
            .map(|seg| seg.ident.to_string())
            .collect();
        self.note(&segments);
        syn::visit_mut::visit_path_mut(self, path);
    }
    fn visit_item_use_mut(&mut self, item: &mut syn::ItemUse) {
        self.note_tree(&mut Vec::new(), &item.tree);
    }
    fn visit_macro_mut(&mut self, mac: &mut syn::Macro) {
        self.note_tokens(mac.tokens.clone());
        syn::visit_mut::visit_macro_mut(self, mac);
    }
    // Declarations are not uses, and each module is its own scope.
    fn visit_item_foreign_mod_mut(&mut self, _: &mut syn::ItemForeignMod) {}
    fn visit_item_mod_mut(&mut self, _: &mut ItemMod) {}
}

fn uses_in(
    item_mod: &mut ItemMod,
    scope: &mut Vec<String>,
    names: &HashSet<String>,
    used: &mut HashSet<Scoped>,
) {
    let Some((_, items)) = &mut item_mod.content else {
        return;
    };
    for item in items {
        if let Item::Mod(m) = item {
            scope.push(m.ident.to_string());
            uses_in(m, scope, names, used);
            scope.pop();
        } else {
            syn::visit_mut::VisitMut::visit_item_mut(&mut Uses { scope, names, used }, item);
        }
    }
}

fn remove_unused_declarations(
    item_mod: &mut ItemMod,
    scope: &mut Vec<String>,
    used: &HashSet<Scoped>,
    outside: &NamedOutside,
) {
    let Some((_, items)) = &mut item_mod.content else {
        return;
    };
    items.retain_mut(|item| match item {
        Item::ForeignMod(foreign) => {
            let before = foreign.items.len();
            foreign.items.retain(|foreign_item| match foreign_item {
                syn::ForeignItem::Fn(f) => {
                    let name = f.sig.ident.to_string();
                    outside.idents.contains(&name) || used.contains(&(scope.clone(), name))
                }
                _ => true,
            });
            before == 0 || !foreign.items.is_empty()
        }
        Item::Mod(m) => {
            scope.push(m.ident.to_string());
            remove_unused_declarations(m, scope, used, outside);
            scope.pop();
            true
        }
        _ => true,
    });
}

/// Remove type aliases in the bindgen mod (recursively) which refer
/// to type names that are not bound anywhere: not a generic parameter
/// of the alias, not a type defined or imported in the bindgen output,
/// and not a Rust primitive.
///
/// Pruning iterates to a fixpoint: removing an alias takes its name
/// out of scope, which can in turn invalidate aliases that referenced
/// it (`type Good = BadAlias;`, `type Good = root::ns::BadAlias;`).
pub(super) fn remove_unbound_type_aliases(bindgen_mod: &mut ItemMod) {
    let mut names = BoundNames::default();
    collect_defined_type_names(bindgen_mod, &mut names.defined);
    loop {
        let mut pruned = Vec::new();
        prune_mod(bindgen_mod, &names, &mut Vec::new(), &mut pruned);
        if pruned.is_empty() {
            break;
        }
        for path in pruned {
            if let Some(name) = path.last() {
                if let Some(count) = names.defined.get_mut(name) {
                    *count -= 1;
                    if *count == 0 {
                        names.defined.swap_remove(name);
                    }
                }
            }
            names.pruned.insert(path);
        }
    }
}

/// What [`remove_unbound_type_aliases`] knows to be in scope, and what it
/// has taken out of it.
#[derive(Default)]
struct BoundNames {
    /// The bare names bound in the type namespace anywhere in the mod, with
    /// how many items bind each.
    defined: HashMap<String, usize>,
    /// Each alias pruned, by its path from the mod's top: `root::ns::Alias`.
    pruned: HashSet<Vec<String>>,
}

/// Withdraw the `impl Default` blocks bindgen wrote by hand, which zero the
/// object's bytes.
///
/// A struct's `#[derive(Default)]` is left alone: it delegates to each field's
/// own `Default`, and is the reason we turn `derive_default` on at all.
///
/// See the module documentation for the rationale.
/// The field type autocxx gives a newtype enum, and whether each enumerator's
/// integer has to be wrapped to be one.
pub(super) struct NewtypeEnumField {
    pub(super) ty: Type,
    pub(super) wrapped: bool,
}

/// Give each newtype enum in `fields` its field type, wrapping its constants'
/// integers where that type is a newtype. See the module documentation.
pub(super) fn normalise_newtype_enums(
    bindgen_mod: &mut ItemMod,
    fields: &HashMap<QualifiedName, NewtypeEnumField>,
) {
    if fields.is_empty() {
        return;
    }
    let Some((_, items)) = &mut bindgen_mod.content else {
        return;
    };
    for item in items {
        if let Item::Mod(root_mod) = item {
            if root_mod.ident == "root" {
                let mut aliases = HashMap::new();
                collect_type_aliases(root_mod, &Namespace::new(), &mut aliases);
                let enums = NewtypeEnums { fields, aliases };
                normalise_newtype_enums_in_mod(root_mod, &Namespace::new(), &enums);
            }
        }
    }
}

/// The newtype enums of a bindgen mod, and its aliases, by which a typedef
/// of one names it.
struct NewtypeEnums<'a> {
    fields: &'a HashMap<QualifiedName, NewtypeEnumField>,
    aliases: HashMap<QualifiedName, QualifiedName>,
}

impl NewtypeEnums<'_> {
    /// The newtype enum `ty` names, through any chain of aliases.
    fn field_of_type(&self, ty: &Type) -> Option<&NewtypeEnumField> {
        let Type::Path(path) = ty else {
            return None;
        };
        if path.qself.is_some() {
            return None;
        }
        let mut name = QualifiedName::from_type_path(path);
        let mut followed = HashSet::new();
        loop {
            if let Some(field) = self.fields.get(&name) {
                return Some(field);
            }
            if !followed.insert(name.clone()) {
                return None;
            }
            name = self.aliases.get(&name)?.clone();
        }
    }
}

/// Every alias in `item_mod`, which is `ns`, and the mods within: a
/// `pub type`, or the `pub use .. as` bindgen writes for an alias of an enum.
fn collect_type_aliases(
    item_mod: &ItemMod,
    ns: &Namespace,
    aliases: &mut HashMap<QualifiedName, QualifiedName>,
) {
    let Some((_, items)) = &item_mod.content else {
        return;
    };
    for item in items {
        match item {
            Item::Type(alias) if alias.generics.params.is_empty() => {
                if let Type::Path(target) = &*alias.ty {
                    if target.qself.is_none() {
                        aliases.insert(
                            QualifiedName::new(ns, make_ident(alias.ident.to_string())),
                            QualifiedName::from_type_path(target),
                        );
                    }
                }
            }
            Item::Use(item_use) => {
                let mut segments = Vec::new();
                let mut tree = &item_use.tree;
                while let UseTree::Path(path) = tree {
                    segments.push(path.ident.clone());
                    tree = &path.tree;
                }
                if let UseTree::Rename(rename) = tree {
                    let segments: Vec<&Ident> = segments
                        .iter()
                        .skip_while(|seg| *seg == "self" || *seg == "super")
                        .collect();
                    if segments.first().is_some_and(|seg| *seg == "root") {
                        let target = segments[1..]
                            .iter()
                            .fold(Namespace::new(), |ns, seg| ns.push(seg.to_string()));
                        aliases.insert(
                            QualifiedName::new(ns, make_ident(rename.rename.to_string())),
                            QualifiedName::new(&target, make_ident(rename.ident.to_string())),
                        );
                    }
                }
            }
            Item::Mod(m) => collect_type_aliases(m, &ns.push(m.ident.to_string()), aliases),
            _ => {}
        }
    }
}

fn normalise_newtype_enums_in_mod(item_mod: &mut ItemMod, ns: &Namespace, enums: &NewtypeEnums) {
    let Some((_, items)) = &mut item_mod.content else {
        return;
    };
    let field_of = |ident: &Ident| {
        enums
            .fields
            .get(&QualifiedName::new(ns, make_ident(ident.to_string())))
    };
    for item in items.iter_mut() {
        match item {
            Item::Struct(s) => {
                if let (Some(field), syn::Fields::Unnamed(unnamed)) =
                    (field_of(&s.ident), &mut s.fields)
                {
                    if let Some(only) = unnamed.unnamed.first_mut() {
                        only.ty = field.ty.clone();
                    }
                    s.attrs.push(parse_quote! { #[derive(Copy)] });
                }
            }
            Item::Impl(imp) if imp.trait_.is_none() => {
                for impl_item in &mut imp.items {
                    if let ImplItem::Fn(f) = impl_item {
                        cast_newtype_enum_bitfields(f, enums);
                    }
                }
                let field = match &*imp.self_ty {
                    Type::Path(path) => path
                        .path
                        .segments
                        .last()
                        .and_then(|seg| field_of(&seg.ident)),
                    _ => None,
                };
                let Some(field) = field.filter(|field| field.wrapped) else {
                    continue;
                };
                let ty = &field.ty;
                for impl_item in &mut imp.items {
                    if let ImplItem::Const(c) = impl_item {
                        if let Expr::Call(call) = &mut c.expr {
                            if let Some(arg) = call.args.first_mut() {
                                *arg = parse_quote! { #ty { 0: #arg } };
                            }
                        }
                    }
                }
            }
            // A variable named as the enum is: the tuple struct's constructor
            // takes its name in Rust's value namespace. No API is made for it
            // either, as the enum holds the name.
            Item::ForeignMod(foreign) => foreign.items.retain(|item| match item {
                syn::ForeignItem::Static(s) => field_of(&s.ident).is_none(),
                _ => true,
            }),
            // An enumerator of an anonymous enum, which bindgen writes at the
            // level of the enclosing namespace.
            Item::Const(c) => {
                if let Some(field) = enums.field_of_type(&c.ty).filter(|field| field.wrapped) {
                    let ty = &field.ty;
                    if let Expr::Call(call) = &mut *c.expr {
                        if let Some(arg) = call.args.first_mut() {
                            *arg = parse_quote! { #ty { 0: #arg } };
                        }
                    }
                }
            }
            Item::Mod(m) => {
                let inner = ns.push(m.ident.to_string());
                normalise_newtype_enums_in_mod(m, &inner, enums);
            }
            _ => {}
        }
    }
}

/// In a bitfield setter or constructor, store a newtype enum by its field:
/// bindgen writes `let val: u32 = val as _;`, which only a Rust enum casts.
fn cast_newtype_enum_bitfields(f: &mut ImplItemFn, enums: &NewtypeEnums) {
    struct Casts(HashMap<String, bool>);

    impl syn::visit_mut::VisitMut for Casts {
        fn visit_expr_cast_mut(&mut self, cast: &mut syn::ExprCast) {
            syn::visit_mut::visit_expr_cast_mut(self, cast);
            if !matches!(*cast.ty, Type::Infer(_)) {
                return;
            }
            let Expr::Path(path) = &*cast.expr else {
                return;
            };
            let Some(ident) = path.path.get_ident() else {
                return;
            };
            match self.0.get(&ident.to_string()) {
                Some(false) => *cast.expr = parse_quote! { #ident.0 },
                Some(true) => *cast.expr = parse_quote! { #ident.0.0 },
                None => {}
            }
        }
    }

    let params: HashMap<String, bool> = f
        .sig
        .inputs
        .iter()
        .filter_map(|arg| match arg {
            FnArg::Typed(pat) => match &*pat.pat {
                Pat::Ident(ident) => enums
                    .field_of_type(&pat.ty)
                    .map(|field| (ident.ident.to_string(), field.wrapped)),
                _ => None,
            },
            FnArg::Receiver(_) => None,
        })
        .collect();
    if params.is_empty() {
        return;
    }
    syn::visit_mut::VisitMut::visit_block_mut(&mut Casts(params), &mut f.block);
}

pub(super) fn remove_zero_filling_defaults(bindgen_mod: &mut ItemMod) {
    if let Some((_, items)) = &mut bindgen_mod.content {
        items.retain(|item| !is_zero_filling_default_impl(item));
        for item in items {
            if let Item::Mod(m) = item {
                remove_zero_filling_defaults(m);
            }
        }
    }
}

/// Whether `item` is an `impl Default` whose `default` zeroes the object's
/// bytes.
///
/// The test is the body, not the trait name, because the trait name alone
/// catches impls we must keep: bindgen emits `Default` for its own
/// `__BindgenUnionField` (which calls `Self::new()`) and `__BindgenOpaqueArray`
/// (which initializes each element), and does so whether or not
/// `derive_default` was asked for. Neither zeroes anything, and neither is ours
/// to remove.
///
/// Every zero-filling body bindgen generates goes through `ptr::write_bytes` -
/// it uses that rather than `mem::zeroed` so that padding is zeroed too - in
/// one of two shapes depending on whether the target supports `MaybeUninit`.
/// Looking for that call recognizes both, and says in the code what the actual
/// objection is.
fn is_zero_filling_default_impl(item: &Item) -> bool {
    let Item::Impl(imp) = item else {
        return false;
    };
    let Some((trait_path, _)) = &imp.trait_ else {
        return false;
    };
    if imp.modifiers.polarity.is_some() {
        return false;
    }
    if trait_path
        .segments
        .last()
        .is_none_or(|seg| seg.ident != "Default")
    {
        return false;
    }
    imp.items.iter().any(|item| match item {
        ImplItem::Fn(f) if f.sig.ident == "default" => {
            mentions_ident(f.block.to_token_stream(), "write_bytes")
        }
        _ => false,
    })
}

/// Whether `tokens` mentions `wanted` anywhere, at any nesting depth.
fn mentions_ident(tokens: TokenStream, wanted: &str) -> bool {
    tokens.into_iter().any(|tt| match tt {
        TokenTree::Ident(id) => id == wanted,
        TokenTree::Group(g) => mentions_ident(g.stream(), wanted),
        _ => false,
    })
}

/// Replace the `mem::transmute` in each of bindgen's bitfield accessors with
/// the cast which does the same thing, so that the generated code does not
/// trip `unnecessary_transmutes`.
///
/// Only the exact shapes bindgen writes are matched, and only for the scalar
/// types a cast can convert; anything else is left as bindgen wrote it. See
/// the module documentation.
pub(super) fn simplify_bitfield_transmutes(bindgen_mod: &mut ItemMod) {
    let mut aliases = TypeAliases::default();
    aliases.collect_from(bindgen_mod, &[]);
    simplify_bitfield_transmutes_in_mod(bindgen_mod, &aliases);
}

fn simplify_bitfield_transmutes_in_mod(item_mod: &mut ItemMod, aliases: &TypeAliases) {
    if let Some((_, items)) = &mut item_mod.content {
        let unions: HashSet<Ident> = items
            .iter()
            .filter_map(|item| match item {
                Item::Union(u) => Some(u.ident.clone()),
                _ => None,
            })
            .collect();
        for item in items {
            match item {
                // Inherent impls only: the bitfield accessors are inherent
                // methods, and no trait impl bindgen writes has one.
                Item::Impl(imp) if imp.trait_.is_none() => {
                    let receiver = if implements_one_of(&imp.self_ty, &unions) {
                        Receiver::Union
                    } else {
                        Receiver::Struct
                    };
                    for impl_item in &mut imp.items {
                        if let ImplItem::Fn(f) = impl_item {
                            simplify_bitfield_accessor(f, aliases, receiver);
                        }
                    }
                }
                Item::Mod(m) => simplify_bitfield_transmutes_in_mod(m, aliases),
                _ => {}
            }
        }
    }
}

/// Whether `self_ty` is a bare name from `names`, as bindgen writes the
/// `Self` of an inherent impl next to its type.
fn implements_one_of(self_ty: &Type, names: &HashSet<Ident>) -> bool {
    matches!(self_ty, Type::Path(tp)
        if tp.qself.is_none() && tp.path.get_ident().is_some_and(|id| names.contains(id)))
}

/// What the `self` of an accessor is, which decides whether reading one of
/// its fields is `unsafe`.
#[derive(PartialEq, Eq, Clone, Copy)]
enum Receiver {
    Struct,
    /// A Rust `union`: reading any field of one is `unsafe`.
    Union,
}

/// What a recognized accessor still transmutes once its scalar conversions
/// are casts.
#[derive(PartialEq, Eq, PartialOrd, Ord, Clone, Copy)]
enum Leftover {
    /// Nothing `unnecessary_transmutes` covers: whatever still transmutes
    /// converts to or from a type which is not a scalar, such as an `enum`.
    Unlinted,
    /// A conversion involving a type this pass cannot see through, which may
    /// be a scalar the lint covers.
    Unknown,
}

/// What is left of a conversion `safe_conversion` declined: nothing the lint
/// covers if both types are plain paths once their aliases are followed,
/// because a scalar would have been converted.
fn declined_conversion(source: &Type, dest: &Type, aliases: &TypeAliases) -> Leftover {
    let plain = |ty: &Type| {
        matches!(aliases.resolve(ty), Type::Path(tp)
            if tp.qself.is_none() && tp.path.segments.iter().all(|seg| seg.arguments.is_none()))
    };
    if plain(source) && plain(dest) {
        Leftover::Unlinted
    } else {
        Leftover::Unknown
    }
}

/// Rewrite whichever of bindgen's three bitfield shapes `f` is, if any.
///
/// bindgen marks each of them `#[allow(unnecessary_transmutes)]`. Once the
/// scalar conversions are casts, what transmutes is left converts an integer
/// to an `enum`, which the lint does not cover, so the attribute goes with
/// them rather than allowing the lint over code it can no longer fire on. A
/// conversion this pass cannot see through keeps it.
fn simplify_bitfield_accessor(f: &mut ImplItemFn, aliases: &TypeAliases, receiver: Receiver) {
    let leftover = rewrite_bitfield_getter(f, aliases, receiver)
        .or_else(|| rewrite_bitfield_setter(f, aliases, receiver))
        .or_else(|| rewrite_bitfield_unit_constructor(f, aliases));
    if leftover == Some(Leftover::Unlinted) {
        f.attrs.retain(|attr| !allows_unnecessary_transmutes(attr));
    }
}

/// Whether `attr` is `#[allow(unnecessary_transmutes)]`, exactly.
fn allows_unnecessary_transmutes(attr: &Attribute) -> bool {
    attr.path().is_ident("allow")
        && attr
            .parse_args::<Ident>()
            .is_ok_and(|lint| lint == "unnecessary_transmutes")
}

/// The type aliases the bindgen mod declares, so that a bitfield of a
/// `typedef`'d type - `typedef int Handle; struct S { Handle h : 4; };` - can
/// be seen for the integer it is. Without this the pass would decline to touch
/// it and the lint would still fire on the alias's underlying type, which is
/// what rustc sees.
///
/// Keyed by the path a reference to the alias is written with. bindgen writes
/// those from the mod root - `root::Handle`, `root::ns::Handle` - which is
/// exactly the path from the bindgen mod down to where the alias is declared.
///
/// The generic aliases followed are those which stand for their argument,
/// `type __bindgen_marker_Const<T> = T;`, which is how autocxx's bindgen
/// marks a `const` or `volatile` type.
#[derive(Default)]
struct TypeAliases {
    plain: HashMap<Vec<String>, Type>,
    transparent: HashSet<Vec<String>>,
}

impl TypeAliases {
    fn collect_from(&mut self, item_mod: &ItemMod, prefix: &[String]) {
        if let Some((_, items)) = &item_mod.content {
            for item in items {
                match item {
                    Item::Type(t) if t.generics.params.is_empty() => {
                        let mut path = prefix.to_vec();
                        path.push(t.ident.to_string());
                        self.plain.insert(path, (*t.ty).clone());
                    }
                    // Any other generic alias needs its arguments substituting
                    // to mean anything, which is more than this is for.
                    Item::Type(t) if stands_for_its_argument(t) => {
                        let mut path = prefix.to_vec();
                        path.push(t.ident.to_string());
                        self.transparent.insert(path);
                    }
                    Item::Mod(m) => {
                        let mut path = prefix.to_vec();
                        path.push(m.ident.to_string());
                        self.collect_from(m, &path);
                    }
                    _ => {}
                }
            }
        }
    }

    /// The type `ty` finally names, following it through however many aliases
    /// it takes. A type which is not an alias is returned as it stands.
    ///
    /// The chain is followed to its end rather than to any fixed depth: a
    /// header is free to define as many aliases as it likes, and stopping
    /// early would silently leave the transmute in place and the lint firing.
    /// The only thing that stops the walk short is an alias which leads back
    /// to one already followed - a cycle, which no mod containing it could
    /// compile, so there is nothing there to get right.
    fn resolve<'a>(&'a self, ty: &'a Type) -> &'a Type {
        let mut current = ty;
        let mut followed: HashSet<Vec<String>> = HashSet::new();
        loop {
            if let Some(argument) = self.transparent_argument(current) {
                current = argument;
                continue;
            }
            let Some(key) = alias_key(current) else {
                return current;
            };
            let Some(next) = self.plain.get(&key) else {
                return current;
            };
            if !followed.insert(key) {
                return current;
            }
            current = next;
        }
    }

    /// `T`, if `ty` is `Alias<T>` for an alias which stands for its argument.
    fn transparent_argument<'a>(&self, ty: &'a Type) -> Option<&'a Type> {
        let Type::Path(tp) = ty else {
            return None;
        };
        if tp.qself.is_some() || tp.path.leading_colon.is_some() {
            return None;
        }
        let mut segments = tp.path.segments.iter().rev();
        let last = segments.next()?;
        if segments.any(|seg| !seg.arguments.is_none()) {
            return None;
        }
        let PathArguments::AngleBracketed(args) = &last.arguments else {
            return None;
        };
        let [GenericArgument::Type(argument)] = args.args.iter().collect::<Vec<_>>()[..] else {
            return None;
        };
        let key: Vec<String> = tp
            .path
            .segments
            .iter()
            .map(|seg| seg.ident.to_string())
            .collect();
        self.transparent.contains(&key).then_some(argument)
    }
}

/// Whether `t` is `type Alias<T> = T;`.
fn stands_for_its_argument(t: &syn::ItemType) -> bool {
    let [GenericParam::Type(param)] = t.generics.params.iter().collect::<Vec<_>>()[..] else {
        return false;
    };
    matches!(&*t.ty, Type::Path(tp) if tp.qself.is_none() && tp.path.is_ident(&param.ident))
}

/// The path by which an alias declared in the bindgen mod would be named, if
/// `ty` is written as such a path at all. A leading `::` means an absolute
/// path to somewhere outside the mod - `::std::os::raw::c_int` - and never
/// names one of these.
fn alias_key(ty: &Type) -> Option<Vec<String>> {
    let Type::Path(tp) = ty else {
        return None;
    };
    if tp.qself.is_some() || tp.path.leading_colon.is_some() {
        return None;
    }
    tp.path
        .segments
        .iter()
        .map(|seg| seg.arguments.is_none().then(|| seg.ident.to_string()))
        .collect()
}

/// ```text
/// fn field(&self) -> Ty {
///     unsafe { ::std::mem::transmute(self._bitfield_1.get(0usize, 3u8) as u8) }
/// }
/// ```
///
/// or with `get_const::<0usize, 3u8>()` for the read, or with the read
/// sign-extended - see [`unit_read`].
///
/// `Some` for an accessor of this shape, whether or not its conversion has a
/// cast to become.
fn rewrite_bitfield_getter(
    f: &mut ImplItemFn,
    aliases: &TypeAliases,
    receiver: Receiver,
) -> Option<Leftover> {
    let ReturnType::Type(_, dest) = &f.sig.output else {
        return None;
    };
    let inner = sole_unsafe_block(&f.block)?;
    let [Stmt::Expr(expr, None)] = &inner.stmts[..] else {
        return None;
    };
    let arg = transmute_argument(expr)?;
    // The `as` to the allocation unit's integer type, which is what tells us
    // what the transmute is converting from.
    let Expr::Cast(cast) = arg else {
        return None;
    };
    let needs_unsafe = remaining_unsafety(&f.sig, unit_read(&cast.expr), "get", receiver)?;
    match safe_conversion(arg.clone(), &cast.ty, dest, aliases) {
        Some(converted) => {
            f.block = accessor_body(needs_unsafe, &[Stmt::Expr(converted, None)]);
            Some(Leftover::Unlinted)
        }
        None => Some(declined_conversion(&cast.ty, dest, aliases)),
    }
}

/// The allocation unit read at the heart of a getter's conversion.
///
/// A signed field's getter sign-extends the read before converting it,
/// `((((read) as U) << N) as S) >> N`, and the read is what says whether the
/// accessor needs `unsafe`. Anything else is returned as it stands.
fn unit_read(expr: &Expr) -> &Expr {
    sign_extended_read(expr).unwrap_or(expr)
}

fn sign_extended_read(expr: &Expr) -> Option<&Expr> {
    let shr = shift_of(expr, |op| matches!(op, BinOp::Shr(_)))?;
    let Expr::Cast(signed) = shr else {
        return None;
    };
    let shl = shift_of(&signed.expr, |op| matches!(op, BinOp::Shl(_)))?;
    let Expr::Cast(unsigned) = shl else {
        return None;
    };
    let Expr::Paren(read) = &*unsigned.expr else {
        return None;
    };
    Some(&read.expr)
}

/// The left operand of `(left OP literal)`, where `op` accepts OP.
fn shift_of(expr: &Expr, op: impl Fn(&BinOp) -> bool) -> Option<&Expr> {
    let Expr::Paren(paren) = expr else {
        return None;
    };
    let Expr::Binary(binary) = &*paren.expr else {
        return None;
    };
    if !op(&binary.op) || !matches!(&*binary.right, Expr::Lit(_)) {
        return None;
    }
    match &*binary.left {
        Expr::Paren(inner) => Some(&inner.expr),
        _ => None,
    }
}

/// Whether the accessor's `unsafe` block must stay once the transmute has gone
/// from it, or `None` if this is not an accessor we recognize well enough to
/// say.
///
/// An `unsafe fn` here is one of bindgen's `_raw` accessors, which dereferences
/// the raw pointer it is handed and calls the allocation unit's own `unsafe`
/// `raw_get`/`raw_set`. There is no shape to check: it needs the block whatever
/// else it does.
fn remaining_unsafety(
    sig: &Signature,
    unit_access: &Expr,
    method: &str,
    receiver: Receiver,
) -> Option<StillUnsafe> {
    if matches!(sig.safety, syn::Safety::Unsafe(_)) {
        return Some(StillUnsafe::Yes);
    }
    let access = allocation_unit_access(unit_access, method)?;
    Some(match receiver {
        Receiver::Struct => access,
        Receiver::Union => StillUnsafe::Yes,
    })
}

/// ```text
/// fn set_field(&mut self, val: Ty) {
///     unsafe {
///         let val: u8 = ::std::mem::transmute(val);
///         self._bitfield_1.set(0usize, 3u8, val as u64)
///     }
/// }
/// ```
fn rewrite_bitfield_setter(
    f: &mut ImplItemFn,
    aliases: &TypeAliases,
    receiver: Receiver,
) -> Option<Leftover> {
    let inner = sole_unsafe_block(&f.block)?;
    let [Stmt::Local(local), tail @ Stmt::Expr(tail_expr, None)] = &inner.stmts[..] else {
        return None;
    };
    let needs_unsafe = remaining_unsafety(&f.sig, tail_expr, "set", receiver)?;
    if !is_transmuted_parameter(local) {
        return None;
    }
    match rewrite_transmuted_parameter(local, &f.sig, aliases) {
        Ok(rewritten) => {
            let stmts = vec![Stmt::Local(rewritten), tail.clone()];
            f.block = accessor_body(needs_unsafe, &stmts);
            Some(Leftover::Unlinted)
        }
        Err(leftover) => Some(leftover),
    }
}

/// ```text
/// fn new_bitfield_1(field: Ty) -> __BindgenBitfieldUnit<[u8; 1usize]> {
///     let mut __bindgen_bitfield_unit: ... = Default::default();
///     __bindgen_bitfield_unit.set(0usize, 3u8, {
///         let field: u8 = unsafe { ::std::mem::transmute(field) };
///         field as u64
///     });
///     __bindgen_bitfield_unit
/// }
/// ```
///
/// Each field gets its own `unsafe` block wrapping its own transmute and
/// nothing else, so unlike the accessors above there is no shared block to
/// reason about: rewriting one field's conversion takes that field's `unsafe`
/// with it and leaves the others alone. That is what lets an `enum` field
/// keep its transmute while the integers beside it lose theirs.
///
/// The statement is matched as tightly as the accessors are - a three-argument
/// `set`, or a one-argument `set_const::<OFFSET, WIDTH>`, on the local bindgen
/// declares by name, with a block for its value - so that the pass reaches
/// only the shape documented above.
///
/// `Some` where at least one field's conversion has this shape, with the
/// worst of what the fields leave.
fn rewrite_bitfield_unit_constructor(
    f: &mut ImplItemFn,
    aliases: &TypeAliases,
) -> Option<Leftover> {
    // Destructured so that the signature can be read while the body is being
    // rewritten.
    let ImplItemFn { sig, block, .. } = f;
    let mut recognized: Option<Leftover> = None;
    for stmt in &mut block.stmts {
        let Stmt::Expr(Expr::MethodCall(call), Some(_)) = stmt else {
            continue;
        };
        let value = match (call.method.to_string().as_str(), call.args.len()) {
            ("set", 3) => 2,
            ("set_const", 1) => 0,
            _ => continue,
        };
        if !is_path_ident(&call.receiver, "__bindgen_bitfield_unit") {
            continue;
        }
        let Some(Expr::Block(field)) = call.args.iter_mut().nth(value) else {
            continue;
        };
        for stmt in &mut field.block.stmts {
            let Stmt::Local(local) = stmt else {
                continue;
            };
            if !is_transmuted_parameter(local) {
                continue;
            }
            let leftover = match rewrite_transmuted_parameter(local, sig, aliases) {
                Ok(rewritten) => {
                    *local = rewritten;
                    Leftover::Unlinted
                }
                Err(leftover) => leftover,
            };
            recognized = recognized.max(Some(leftover));
        }
    }
    recognized
}

/// Whether `local` is `let val: Ty = ::std::mem::transmute(val);`, with or
/// without an `unsafe` block of its own around the transmute.
fn is_transmuted_parameter(local: &Local) -> bool {
    let Some(init) = &local.init else {
        return false;
    };
    let transmute = match &*init.expr {
        Expr::Unsafe(block) => match &block.block.stmts[..] {
            [Stmt::Expr(expr, None)] => expr,
            _ => return false,
        },
        expr => expr,
    };
    matches!(local.pat, Pat::Type(_)) && transmute_argument(transmute).is_some()
}

/// Given `let val: u8 = ::std::mem::transmute(val);` - optionally with the
/// transmute in an `unsafe` block of its own, as the bitfield unit
/// constructor writes it - the same `let` with the transmute replaced by a
/// cast, and the `unsafe` block gone with it.
///
/// What the transmute leaves if this is some other `let`, or if the
/// parameter's type is not one a cast can convert.
fn rewrite_transmuted_parameter(
    local: &Local,
    sig: &Signature,
    aliases: &TypeAliases,
) -> Result<Local, Leftover> {
    let Pat::Type(annotated) = &local.pat else {
        return Err(Leftover::Unknown);
    };
    let dest = &*annotated.ty;
    let Some(init) = local.init.as_ref().filter(|init| init.diverge.is_none()) else {
        return Err(Leftover::Unknown);
    };
    let transmute = match &*init.expr {
        Expr::Unsafe(block) => match &block.block.stmts[..] {
            [Stmt::Expr(expr, None)] => expr,
            _ => return Err(Leftover::Unknown),
        },
        expr => expr,
    };
    let arg = transmute_argument(transmute).ok_or(Leftover::Unknown)?;
    // The value being transmuted is a parameter, whose declared type is what
    // the transmute is converting from.
    let source = parameter_type(sig, arg).ok_or(Leftover::Unknown)?;
    let converted = safe_conversion(arg.clone(), source, dest, aliases)
        .ok_or_else(|| declined_conversion(source, dest, aliases))?;
    let mut rewritten = local.clone();
    if let Some(init) = &mut rewritten.init {
        *init.expr = converted;
    }
    Ok(rewritten)
}

/// The expression which produces exactly what `transmute::<Source, Dest>(expr)`
/// produces, for the scalar pairs a bitfield accessor converts between.
///
/// `None` for any other pair, which leaves bindgen's transmute in place: a
/// bitfield of `enum` type is the case that matters, and there is no cast from
/// an integer to a Rust enum.
///
/// `expr` is always a cast or a bare identifier here, both of which bind more
/// tightly than the operators below, so the result needs no parentheses. The
/// cast is written to `dest` as bindgen spelled it, alias and all, which reads
/// better and means the same thing.
fn safe_conversion(expr: Expr, source: &Type, dest: &Type, aliases: &TypeAliases) -> Option<Expr> {
    // What the types are is a question about what they finally name, not about
    // how the field was declared: rustc lints the underlying type, so a
    // `typedef` of `int` has to be treated as the `int` it is.
    let source = aliases.resolve(source);
    let resolved_dest = aliases.resolve(dest);
    if is_bool_type(resolved_dest) {
        // The transmute reads the allocation unit's byte as a `bool`, which
        // has no meaning for any value but 0 and 1. `!= 0` agrees with it on
        // those and is defined on the rest.
        return integer_kind(source)
            .is_some()
            .then(|| parse_quote! { #expr != 0 });
    }
    let dest_kind = integer_kind(resolved_dest)?;
    if is_bool_type(source) {
        // `as` on a `bool` produces 1 or 0, which is its object
        // representation, which is what the transmute produced.
        return Some(parse_quote! { #expr as #dest });
    }
    let source_kind = integer_kind(source)?;
    // Two integers of the same width have the same object representation
    // whatever their signedness, so an `as` cast between them is exactly the
    // transmute. bindgen guarantees the widths match: it picks the allocation
    // unit's integer type from the layout of the field's own type.
    //
    // Except that half the time no conversion is called for at all, because
    // the two names are the same type - `unsigned` reaches Rust as
    // `::std::os::raw::c_uint` and the allocation unit deals in `u32`. Writing
    // a cast there would be `clippy::unnecessary_cast`, which is the problem
    // we are fixing wearing yet another hat. Since the unit's integer is
    // always one of `u8` to `u128`, any other fixed-width unsigned type of the
    // same width *is* that type; leaving the cast out asks rustc to confirm
    // it, and rustc says so loudly if bindgen ever disagrees with itself about
    // the width.
    let identical = same_type(source, resolved_dest)
        || (source_kind == IntegerKind::FixedUnsigned && dest_kind == IntegerKind::FixedUnsigned);
    if identical {
        return Some(expr);
    }
    Some(parse_quote! { #expr as #dest })
}

/// Whether two types are spelled identically.
fn same_type(a: &Type, b: &Type) -> bool {
    a.to_token_stream().to_string() == b.to_token_stream().to_string()
}

fn is_bool_type(ty: &Type) -> bool {
    match ty {
        Type::Path(tp) => tp.qself.is_none() && tp.path.is_ident("bool"),
        _ => false,
    }
}

/// What we know about an integer type without knowing the target platform.
#[derive(PartialEq, Eq, Clone, Copy)]
enum IntegerKind {
    /// One of `u8` to `u128`, or an alias for one of them.
    FixedUnsigned,
    /// One of `i8` to `i128`, or an alias for one of them.
    FixedSigned,
    /// An integer which is neither: `usize` and `isize`, which are their own
    /// types however wide they turn out to be, and `c_char`, whose signedness
    /// is the platform's business (`u8` on ARM Linux, `i8` on x86-64). Both
    /// need writing out as a cast rather than assuming which fixed-width type
    /// they coincide with.
    ///
    /// For `c_char` that costs a cast which is redundant on the platforms
    /// where `char` is unsigned - `clippy::unnecessary_cast` would say so
    /// about a `char` bitfield built for ARM Linux. Since which platforms
    /// those are is not something this pass can see, the alternative is to
    /// write no cast and fail to compile on the other half of them.
    Other,
}

/// What kind of integer `ty` is: one of Rust's own primitives, or one of the
/// aliases bindgen writes for a plain C type. `None` for anything else,
/// including a C++ `enum` and any type we don't recognize.
///
/// The C aliases are matched against the whole path, absolute leading `::`
/// and all, because that is how bindgen writes them and nothing else can
/// produce one: `codegen::helpers::ast_ty::raw_type` emits
/// `::std::os::raw::c_int`, or `::core::ffi::c_int` for a `use_core` build,
/// and autocxx sets no `ctypes_prefix` which would change that. Anything
/// bindgen derives from the C++ in front of it is a *relative* path under
/// `root`, so a C++ `namespace raw { enum c_int ... }` arrives as
/// `root::raw::c_int` and is none of our business. Recognizing it as an
/// integer would have us emit `x as root::raw::c_int`, which is E0605.
fn integer_kind(ty: &Type) -> Option<IntegerKind> {
    let Type::Path(tp) = ty else {
        return None;
    };
    if tp.qself.is_some() {
        return None;
    }
    // A generic argument anywhere means this is not one of the plain names
    // below, whatever the idents say.
    if tp.path.segments.iter().any(|seg| !seg.arguments.is_none()) {
        return None;
    }
    let idents: Vec<String> = tp
        .path
        .segments
        .iter()
        .map(|seg| seg.ident.to_string())
        .collect();
    let segments: Vec<&str> = idents.iter().map(String::as_str).collect();
    let name = match (tp.path.leading_colon.is_some(), segments.as_slice()) {
        // A Rust primitive is a bare name and nothing else.
        (false, [name]) => *name,
        (true, ["std", "os", "raw", name] | ["core", "ffi", name]) => *name,
        _ => return None,
    };
    match name {
        "u8" | "u16" | "u32" | "u64" | "u128" | "c_uchar" | "c_ushort" | "c_uint" | "c_ulong"
        | "c_ulonglong" => Some(IntegerKind::FixedUnsigned),
        "i8" | "i16" | "i32" | "i64" | "i128" | "c_schar" | "c_short" | "c_int" | "c_long"
        | "c_longlong" => Some(IntegerKind::FixedSigned),
        "usize" | "isize" | "c_char" => Some(IntegerKind::Other),
        _ => None,
    }
}

/// The block of `{ unsafe { ... } }`, which is how bindgen writes the body of
/// every bitfield getter and setter.
fn sole_unsafe_block(block: &Block) -> Option<&Block> {
    match &block.stmts[..] {
        [Stmt::Expr(Expr::Unsafe(unsafe_block), None)] => Some(&unsafe_block.block),
        _ => None,
    }
}

/// The single argument of a call to `mem::transmute`, however the path to it
/// is spelled.
fn transmute_argument(expr: &Expr) -> Option<&Expr> {
    let Expr::Call(call) = expr else {
        return None;
    };
    let Expr::Path(path) = &*call.func else {
        return None;
    };
    if path.qself.is_some() {
        return None;
    }
    let mut segments = path.path.segments.iter().rev();
    if segments.next()?.ident != "transmute" || segments.next()?.ident != "mem" {
        return None;
    }
    match call.args.iter().collect::<Vec<_>>()[..] {
        [arg] => Some(arg),
        _ => None,
    }
}

/// The declared type of the parameter `expr` names, if it names one.
fn parameter_type<'a>(sig: &'a Signature, expr: &Expr) -> Option<&'a Type> {
    let Expr::Path(path) = expr else {
        return None;
    };
    if path.qself.is_some() {
        return None;
    }
    let name = path.path.get_ident()?;
    sig.inputs.iter().find_map(|arg| match arg {
        FnArg::Typed(typed) => match &*typed.pat {
            Pat::Ident(ident) if ident.ident == *name => Some(&*typed.ty),
            _ => None,
        },
        FnArg::Receiver(_) => None,
    })
}

/// Whether an accessor which has lost its transmute still needs the `unsafe`
/// block that transmute was in.
#[derive(PartialEq, Eq, Clone, Copy)]
enum StillUnsafe {
    Yes,
    No,
}

/// How a getter or setter reaches the bitfield allocation unit stored in the
/// struct, and whether reaching it that way needs `unsafe`. `None` for
/// anything else, which stops the accessor being rewritten at all: knowing
/// what is left in the body is the whole basis for deciding what to do with
/// the `unsafe` block around it.
///
/// `method` is `get` for a getter and `set` for a setter; the two shapes are
/// otherwise identical. Either may be its `_const` form, which takes the
/// offset and width as const generic arguments, and a field of a struct is
/// read and written that way.
fn allocation_unit_access(expr: &Expr, method: &str) -> Option<StillUnsafe> {
    let Expr::MethodCall(call) = expr else {
        return None;
    };
    let called = call.method.to_string();
    if called != method && called.strip_suffix("_const") != Some(method) {
        return None;
    }
    match &*call.receiver {
        // `self._bitfield_1.get(..)`, for a bitfield in a struct.
        // `__BindgenBitfieldUnit::get` and `set` are safe.
        Expr::Field(field) if is_self(&field.base) => Some(StillUnsafe::No),
        // `self._bitfield_1.as_ref().get(..)`, for a bitfield in a union
        // bindgen could not make a Rust `union`. `__BindgenUnionField::as_ref`
        // and `as_mut` are `unsafe fn`s, so the block has to stay.
        Expr::MethodCall(unwrap)
            if matches!(unwrap.method.to_string().as_str(), "as_ref" | "as_mut")
                && unwrap.args.is_empty()
                && matches!(&*unwrap.receiver, Expr::Field(field) if is_self(&field.base)) =>
        {
            Some(StillUnsafe::Yes)
        }
        _ => None,
    }
}

/// Whether `expr` is the bare name `name` and nothing more.
fn is_path_ident(expr: &Expr, name: &str) -> bool {
    matches!(expr, Expr::Path(path)
        if path.qself.is_none() && path.path.is_ident(name))
}

fn is_self(expr: &Expr) -> bool {
    is_path_ident(expr, "self")
}

/// An accessor body holding `stmts`, inside an `unsafe` block or not.
fn accessor_body(needs_unsafe: StillUnsafe, stmts: &[Stmt]) -> Block {
    match needs_unsafe {
        StillUnsafe::Yes => parse_quote! { { unsafe { #(#stmts)* } } },
        StillUnsafe::No => parse_quote! { { #(#stmts)* } },
    }
}

/// Collapse type-namespace items which share a name within the same
/// bindgen module into a single opaque placeholder, so that the mod
/// compiles instead of hitting E0428.
///
/// `names_duplicated_by_bindgen` is the set gathered by the parse
/// phase. A name outside it is left exactly as bindgen wrote it, even
/// if it does collide, because we have no evidence that both
/// definitions are unusable - see the module documentation.
///
/// Only `struct`/`enum`/`union`/`type` are considered: those are the
/// items bindgen derives from C++ types, and a collision among them
/// is the one we have seen in the wild. Two other collisions are
/// possible in principle and are deliberately left to fail loudly
/// rather than be papered over: one in the value namespace (two
/// `const`s, say), and one between a type and a namespace module,
/// where collapsing would mean deleting the module and everything
/// inside it.
///
/// `impl` blocks for a collapsed name go too. autocxx never uses
/// bindgen's inherent impls (it binds the `extern "C"` declarations
/// instead), and keeping impls from two different C++ types on one
/// placeholder risks a fresh duplicate-method error.
pub(super) fn collapse_colliding_type_names(
    bindgen_mod: &mut ItemMod,
    names_duplicated_by_bindgen: &HashSet<QualifiedName>,
) {
    if names_duplicated_by_bindgen.is_empty() {
        return;
    }
    let Some((_, items)) = &mut bindgen_mod.content else {
        return;
    };
    for item in items {
        // With namespaces enabled bindgen puts everything in a mod
        // called `root`, which is the C++ global namespace; the items
        // beside it are autocxx's own and can never collide.
        if let Item::Mod(root_mod) = item {
            if root_mod.ident == "root" {
                collapse_in_mod(root_mod, &Namespace::new(), names_duplicated_by_bindgen);
            }
        }
    }
}

/// Put the traits `derive!` asked for onto the bindgen definitions of the
/// types which asked.
///
/// It has to be the bindgen definition: a POD struct or an enum is what
/// `ffi::Thing` resolves to, autocxx re-exporting it with a `use` rather than
/// writing a type of its own. (For everything else autocxx does write its own
/// type - an opaque one with no fields - which is why `derive!` refuses to
/// name one of those rather than decorating a definition nobody can reach.)
///
/// Runs after the passes above, so that we never decorate a placeholder
/// [`collapse_colliding_type_names`] left behind.
pub(super) fn add_requested_derives(bindgen_mod: &mut ItemMod, requested: &DeriveRequests) {
    if requested.is_empty() {
        return;
    }
    let Some((_, items)) = &mut bindgen_mod.content else {
        return;
    };
    for item in items {
        // With namespaces enabled bindgen puts everything in a mod called
        // `root`, which is the C++ global namespace; the items beside it are
        // autocxx's own and are never named by a directive.
        if let Item::Mod(root_mod) = item {
            if root_mod.ident == "root" {
                derive_in_mod(root_mod, &Namespace::new(), requested);
            }
        }
    }
}

fn derive_in_mod(item_mod: &mut ItemMod, ns: &Namespace, requested: &DeriveRequests) {
    let Some((_, items)) = &mut item_mod.content else {
        return;
    };
    for item in items {
        if let Item::Mod(m) = item {
            let child_ns = ns.push(m.ident.to_string());
            derive_in_mod(m, &child_ns, requested);
            continue;
        }
        let Some(ident) = type_namespace_item_ident(item) else {
            continue;
        };
        let Some(traits) = requested.get(&QualifiedName::new(ns, make_ident(ident.to_string())))
        else {
            continue;
        };
        let attrs = match item {
            Item::Struct(s) => &mut s.attrs,
            Item::Enum(e) => &mut e.attrs,
            Item::Union(u) => &mut u.attrs,
            // A type alias cannot derive anything, and `derive!` only ever
            // resolves to a struct or an enum, so this is unreachable in
            // practice.
            _ => continue,
        };
        add_derives_to_attrs(attrs, traits);
    }
}

/// Add each of `wanted` to `attrs`, skipping any which is derived already.
///
/// The skipping matters: bindgen writes `Clone, Hash, PartialEq, Eq` onto
/// every enum of its own accord, and a second `#[derive(Clone)]` is a
/// conflicting implementation rather than a no-op. Traits are compared by
/// their final path segment, which is how they are spelled in the lists
/// bindgen writes; two different traits of the same name would be taken for
/// one, and erring that way costs a derive rather than a compile error.
fn add_derives_to_attrs(attrs: &mut Vec<Attribute>, wanted: &[Path]) {
    let mut already: HashSet<String> = HashSet::new();
    for attr in attrs.iter() {
        if !attr.path().is_ident("derive") {
            continue;
        }
        // A derive list we cannot read is one we cannot check against, so
        // leave it be and add ours regardless; a duplicate is a clearer
        // complaint than a silently missing trait.
        let _ = attr.parse_nested_meta(|meta| {
            if let Some(name) = final_segment(&meta.path) {
                already.insert(name);
            }
            Ok(())
        });
    }
    let to_add: Vec<&Path> = wanted
        .iter()
        .filter(|path| !final_segment(path).is_some_and(|name| already.contains(&name)))
        .collect();
    if to_add.is_empty() {
        return;
    }
    attrs.push(parse_quote! { #[derive(#(#to_add),*)] });
}

/// Put the `#[deprecated]` of each deprecated declaration, and the
/// `#[must_use]` of a class or enum, onto bindgen's definition of it: a POD
/// struct, an enum, an alias, a constant or a variable is what `ffi::Thing`
/// resolves to through autocxx's `use` of it, and a field, an enumerator or a
/// bitfield's accessors are named through it.
pub(super) fn add_carried_attributes(bindgen_mod: &mut ItemMod, carried: &CarriedAttributes) {
    if carried.is_empty() {
        return;
    }
    let Some((_, items)) = &mut bindgen_mod.content else {
        return;
    };
    for item in items {
        // With namespaces enabled bindgen puts everything in a mod called
        // `root`, which is the C++ global namespace.
        if let Item::Mod(root_mod) = item {
            if root_mod.ident == "root" {
                carry_in_mod(root_mod, &Namespace::new(), carried);
            }
        }
    }
}

fn carry_in_mod(item_mod: &mut ItemMod, ns: &Namespace, carried: &CarriedAttributes) {
    let Some((_, items)) = &mut item_mod.content else {
        return;
    };
    let name = |ident: &Ident| QualifiedName::new(ns, make_ident(ident.to_string()));
    for item in items {
        match item {
            Item::Mod(m) => {
                let child_ns = ns.push(m.ident.to_string());
                carry_in_mod(m, &child_ns, carried);
            }
            Item::Struct(s) => {
                let owner = name(&s.ident);
                carry(&mut s.attrs, carried.deprecation(&owner));
                carry(&mut s.attrs, carried.must_use(&owner));
                for field in &mut s.fields {
                    if let Some(ident) = &field.ident {
                        let member = member_deprecation(carried, &owner, &ident.to_string());
                        carry(&mut field.attrs, member);
                    }
                }
            }
            Item::Union(u) => {
                let owner = name(&u.ident);
                carry(&mut u.attrs, carried.deprecation(&owner));
                carry(&mut u.attrs, carried.must_use(&owner));
                for field in &mut u.fields.named {
                    if let Some(ident) = &field.ident {
                        let member = member_deprecation(carried, &owner, &ident.to_string());
                        carry(&mut field.attrs, member);
                    }
                }
            }
            Item::Enum(e) => {
                let owner = name(&e.ident);
                carry(&mut e.attrs, carried.deprecation(&owner));
                carry(&mut e.attrs, carried.must_use(&owner));
                for variant in &mut e.variants {
                    let member = member_deprecation(carried, &owner, &variant.ident.to_string());
                    carry(&mut variant.attrs, member);
                }
            }
            Item::Type(t) => carry(&mut t.attrs, carried.deprecation(&name(&t.ident))),
            // An alias of an enum, which bindgen writes as a `use`, where
            // `#[deprecated]` has no effect: an alias of the same type does.
            Item::Use(u) => {
                let Some(deprecation) =
                    alias_of(u).and_then(|alias| carried.deprecation(&name(alias)))
                else {
                    continue;
                };
                if let Some(alias) = use_as_type_alias(u, deprecation) {
                    *item = Item::Type(alias);
                }
            }
            Item::Const(c) => carry(&mut c.attrs, carried.deprecation(&name(&c.ident))),
            Item::ForeignMod(foreign) => {
                for foreign_item in &mut foreign.items {
                    if let ForeignItem::Static(s) = foreign_item {
                        carry(&mut s.attrs, carried.deprecation(&name(&s.ident)));
                    }
                }
            }
            Item::Impl(_) => {
                let Some(owner) = impl_self_type_name(item) else {
                    continue;
                };
                let owner = QualifiedName::new(ns, make_ident(owner));
                let Item::Impl(block) = item else {
                    continue;
                };
                for impl_item in &mut block.items {
                    match impl_item {
                        // An enumerator of a newtype enum.
                        ImplItem::Const(c) => {
                            let member = member_deprecation(carried, &owner, &c.ident.to_string());
                            carry(&mut c.attrs, member);
                        }
                        ImplItem::Fn(f) => {
                            let bitfield = bitfield_accessed(f, carried.bitfields(&owner));
                            carry(&mut f.attrs, bitfield.map(|bitfield| &bitfield.attribute));
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
}

/// The one of `bitfields` which `f` is an accessor of, as bindgen writes
/// them: a method, or a `_raw` function taking a pointer to the object,
/// whose body passes the bitfield's offset and width to its allocation
/// unit's accessor, `self._bitfield_1.get_const::<0usize, 3u8>()` and the
/// like. A constructor of the units takes no object, and sets every bitfield.
fn bitfield_accessed<'a>(
    f: &ImplItemFn,
    bitfields: &'a [DeprecatedBitfield],
) -> Option<&'a DeprecatedBitfield> {
    if bitfields.is_empty() {
        return None;
    }
    let takes_object = f.sig.receiver().is_some()
        || f.sig.inputs.first().is_some_and(|input| {
            matches!(input, FnArg::Typed(typed) if matches!(&*typed.ty, Type::Ptr(ptr)
                if matches!(&*ptr.elem, Type::Path(path) if path.path.is_ident("Self"))))
        });
    if !takes_object {
        return None;
    }
    let mut accesses = UnitAccesses::default();
    syn::visit_mut::VisitMut::visit_block_mut(&mut accesses, &mut f.block.clone());
    let mut matching = bitfields.iter().filter(|bitfield| {
        let offset = format!("{}usize", bitfield.offset_into_unit);
        let width = format!("{}u8", bitfield.width);
        accesses.0.iter().any(|access| {
            access.unit.contains(&bitfield.unit_field)
                && access.offset == offset
                && access.width == width
        })
    });
    match (matching.next(), matching.next()) {
        (Some(bitfield), None) => Some(bitfield),
        _ => None,
    }
}

/// The calls of a bitfield allocation unit's `get`, `set`, `raw_get` and
/// `raw_set`, or their `_const` forms, in a body.
#[derive(Default)]
struct UnitAccesses(Vec<UnitAccess>);

struct UnitAccess {
    /// The identifiers of the expression naming the unit.
    unit: HashSet<String>,
    offset: String,
    width: String,
}

impl UnitAccesses {
    /// Record an access whose offset and width are the const arguments of
    /// `turbofish`, or else the first two of `args`.
    fn note<'a>(
        &mut self,
        unit: &Expr,
        turbofish: Option<&syn::AngleBracketedGenericArguments>,
        mut args: impl Iterator<Item = &'a Expr>,
    ) {
        fn spelled(arg: &impl ToTokens) -> String {
            arg.to_token_stream().to_string()
        }
        let (offset, width) = turbofish.map_or_else(
            || (args.next().map(spelled), args.next().map(spelled)),
            |turbofish| {
                let mut generics = turbofish.args.iter();
                (generics.next().map(spelled), generics.next().map(spelled))
            },
        );
        if let (Some(offset), Some(width)) = (offset, width) {
            let mut leaves = HashSet::new();
            token_leaves(unit.to_token_stream(), &mut leaves);
            self.0.push(UnitAccess {
                unit: leaves,
                offset,
                width,
            });
        }
    }
}

impl syn::visit_mut::VisitMut for UnitAccesses {
    fn visit_expr_method_call_mut(&mut self, call: &mut syn::ExprMethodCall) {
        if matches!(
            call.method.to_string().as_str(),
            "get" | "set" | "get_const" | "set_const"
        ) {
            self.note(&call.receiver, call.turbofish.as_ref(), call.args.iter());
        }
        syn::visit_mut::visit_expr_method_call_mut(self, call);
    }

    fn visit_expr_call_mut(&mut self, call: &mut syn::ExprCall) {
        if let Expr::Path(path) = &*call.func {
            if let Some(segment) = path.path.segments.last().filter(|segment| {
                matches!(
                    segment.ident.to_string().as_str(),
                    "raw_get" | "raw_set" | "raw_get_const" | "raw_set_const"
                )
            }) {
                let turbofish = match &segment.arguments {
                    PathArguments::AngleBracketed(turbofish) => Some(turbofish),
                    _ => None,
                };
                let mut args = call.args.iter();
                if let Some(unit) = args.next() {
                    self.note(unit, turbofish, args);
                }
            }
        }
        syn::visit_mut::visit_expr_call_mut(self, call);
    }
}

/// Every identifier and literal in `tokens`, at any depth.
fn token_leaves(tokens: TokenStream, leaves: &mut HashSet<String>) {
    for token in tokens {
        match token {
            TokenTree::Group(group) => token_leaves(group.stream(), leaves),
            TokenTree::Ident(ident) => {
                leaves.insert(ident.to_string());
            }
            TokenTree::Literal(literal) => {
                leaves.insert(literal.to_string());
            }
            TokenTree::Punct(_) => {}
        }
    }
}

/// The `#[deprecated]` of the member of `owner` bindgen named `rust_name`:
/// one named for a Rust keyword has `_` appended.
fn member_deprecation<'a>(
    carried: &'a CarriedAttributes,
    owner: &QualifiedName,
    rust_name: &str,
) -> Option<&'a Attribute> {
    carried.member_deprecation(owner, rust_name).or_else(|| {
        rust_name
            .strip_suffix('_')
            .filter(|name| syn::parse_str::<Ident>(name).is_err())
            .and_then(|name| carried.member_deprecation(owner, name))
    })
}

/// Add `attribute` to `attrs`, unless they already have one of its name: a
/// second `#[deprecated]` or `#[must_use]` is an error.
fn carry(attrs: &mut Vec<Attribute>, attribute: Option<&Attribute>) {
    if let Some(attribute) = attribute {
        if !attrs.iter().any(|attr| attr.path() == attribute.path()) {
            attrs.push(attribute.clone());
        }
    }
}

fn final_segment(path: &Path) -> Option<String> {
    path.segments.last().map(|seg| seg.ident.to_string())
}

fn collapse_in_mod(
    item_mod: &mut ItemMod,
    ns: &Namespace,
    names_duplicated_by_bindgen: &HashSet<QualifiedName>,
) {
    let Some((_, items)) = &mut item_mod.content else {
        return;
    };
    // A name is only worth collapsing if it really is defined more than
    // once here. The parse phase can record a duplicate whose emitted
    // definitions are not both type items, and rewriting a lone
    // definition would change its meaning for no gain.
    let mut counts: HashMap<String, usize> = HashMap::new();
    for item in items.iter() {
        if let Some(name) = type_namespace_item_name(item) {
            *counts.entry(name).or_default() += 1;
        }
    }
    let to_collapse: HashSet<String> = counts
        .into_iter()
        .filter(|(name, count)| {
            *count > 1
                && names_duplicated_by_bindgen.contains(&QualifiedName::new(ns, make_ident(name)))
        })
        .map(|(name, _)| name)
        .collect();
    if !to_collapse.is_empty() {
        let mut collapsed: HashSet<String> = HashSet::new();
        let mut replaced = Vec::with_capacity(items.len());
        for item in items.drain(..) {
            if let Some(ident) =
                type_namespace_item_ident(&item).filter(|id| to_collapse.contains(&id.to_string()))
            {
                // Emit the placeholder where the first of the colliding
                // definitions stood, so the surrounding items keep their
                // order, and drop the rest.
                if collapsed.insert(ident.to_string()) {
                    log::info!(
                        "Multiple bindgen items are named {ident}; replacing them all with an opaque type."
                    );
                    // `Default` because a struct with a field of one of the
                    // collapsed types keeps the `#[derive(Default)]` bindgen
                    // wrote for it, and would otherwise stop compiling - the
                    // one thing this pass exists to prevent. The placeholder
                    // is zero-sized, so that derive has a single inhabitant
                    // to produce. It is the only derive autocxx's bindgen
                    // configuration asks for: `derive_copy` and `derive_debug`
                    // are off (`engine/src/lib.rs`) and bindgen only derives
                    // `Clone` alongside `Copy`. A `derive=` annotation in a
                    // header can still ask bindgen for one directly, and a
                    // holder carrying that would fail as this one used to.
                    replaced.push(parse_quote! {
                        #[repr(C)]
                        #[derive(Default)]
                        pub struct #ident {
                            _unused: [u8; 0],
                        }
                    });
                }
            } else if impl_self_type_name(&item).is_some_and(|name| to_collapse.contains(&name)) {
                // Drop the impl block along with the type it was for.
            } else {
                replaced.push(item);
            }
        }
        *items = replaced;
    }
    for item in items {
        if let Item::Mod(m) = item {
            let child_ns = ns.push(m.ident.to_string());
            collapse_in_mod(m, &child_ns, names_duplicated_by_bindgen);
        }
    }
}

/// The identifier an item binds in the type namespace, for the kinds of
/// item bindgen generates from C++ types.
const fn type_namespace_item_ident(item: &Item) -> Option<&Ident> {
    match item {
        Item::Struct(s) => Some(&s.ident),
        Item::Enum(e) => Some(&e.ident),
        Item::Union(u) => Some(&u.ident),
        Item::Type(t) => Some(&t.ident),
        _ => None,
    }
}

fn type_namespace_item_name(item: &Item) -> Option<String> {
    type_namespace_item_ident(item).map(Ident::to_string)
}

/// The bare name of the type an inherent `impl` block is for, if it is
/// written as a single path segment (which is how bindgen writes them).
fn impl_self_type_name(item: &Item) -> Option<String> {
    match item {
        Item::Impl(i) if i.trait_.is_none() => match &*i.self_ty {
            Type::Path(tp) if tp.qself.is_none() && tp.path.segments.len() == 1 => {
                Some(tp.path.segments[0].ident.to_string())
            }
            _ => None,
        },
        _ => None,
    }
}

fn collect_defined_type_names(item_mod: &ItemMod, defined: &mut HashMap<String, usize>) {
    if let Some((_, items)) = &item_mod.content {
        for item in items {
            if let Some(name) = type_namespace_item_name(item) {
                *defined.entry(name).or_default() += 1;
                continue;
            }
            match item {
                // Imports bind bare names too. In particular autocxx
                // injects `use super::{...}` and `use autocxx::c_char16_t
                // as bindgen_cchar16_t` into every bindgen module, and
                // aliases like `pub type Foo = bindgen_cchar16_t;` are
                // legitimate.
                Item::Use(u) => collect_use_names(&u.tree, defined),
                Item::Mod(m) => collect_defined_type_names(m, defined),
                _ => {}
            }
        }
    }
}

fn collect_use_names(tree: &UseTree, defined: &mut HashMap<String, usize>) {
    match tree {
        UseTree::Path(p) => collect_use_names(&p.tree, defined),
        UseTree::Name(n) => {
            *defined.entry(n.ident.to_string()).or_default() += 1;
        }
        UseTree::Rename(r) => {
            *defined.entry(r.rename.to_string()).or_default() += 1;
        }
        UseTree::Group(g) => {
            for t in &g.items {
                collect_use_names(t, defined);
            }
        }
        UseTree::Glob(_) => {}
    }
}

fn prune_mod(
    item_mod: &mut ItemMod,
    names: &BoundNames,
    module_path: &mut Vec<String>,
    pruned: &mut Vec<Vec<String>>,
) {
    if let Some((_, items)) = &mut item_mod.content {
        items.retain(|item| match item {
            Item::Type(t) => {
                let params: HashSet<String> = t
                    .generics
                    .params
                    .iter()
                    .filter_map(|p| match p {
                        GenericParam::Type(tp) => Some(tp.ident.to_string()),
                        _ => None,
                    })
                    .collect();
                if has_unbound_ident(&t.ty, &params, names) {
                    let mut path = module_path.clone();
                    path.push(t.ident.to_string());
                    pruned.push(path);
                    false
                } else {
                    true
                }
            }
            _ => true,
        });
        for item in items {
            if let Item::Mod(m) = item {
                module_path.push(m.ident.to_string());
                prune_mod(m, names, module_path, pruned);
                module_path.pop();
            }
        }
    }
}

fn is_primitive(ident: &str) -> bool {
    matches!(
        ident,
        "bool"
            | "char"
            | "str"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "f32"
            | "f64"
    )
}

fn has_unbound_ident(ty: &Type, params: &HashSet<String>, names: &BoundNames) -> bool {
    match ty {
        Type::Path(tp) => {
            if let Some(qself) = &tp.qself {
                if has_unbound_ident(&qself.ty, params, names) {
                    return true;
                }
            }
            if tp.qself.is_none()
                && tp.path.leading_colon.is_none()
                && tp.path.segments.len() == 1
                && tp.path.segments[0].arguments.is_none()
            {
                let ident = tp.path.segments[0].ident.to_string();
                if !params.contains(&ident)
                    && !names.defined.contains_key(&ident)
                    && !is_primitive(&ident)
                {
                    return true;
                }
            }
            if tp.qself.is_none() && tp.path.leading_colon.is_none() {
                let path: Vec<String> = tp
                    .path
                    .segments
                    .iter()
                    .map(|seg| seg.ident.to_string())
                    .collect();
                if names.pruned.contains(&path) {
                    return true;
                }
            }
            tp.path.segments.iter().any(|seg| match &seg.arguments {
                PathArguments::AngleBracketed(ab) => ab.args.iter().any(|arg| match arg {
                    GenericArgument::Type(ty) => has_unbound_ident(ty, params, names),
                    GenericArgument::AssocType(at) => has_unbound_ident(&at.ty, params, names),
                    _ => false,
                }),
                PathArguments::Parenthesized(p) => {
                    p.inputs
                        .iter()
                        .any(|arg| has_unbound_ident(&arg.ty, params, names))
                        || match &p.output {
                            ReturnType::Type(_, ty) => has_unbound_ident(ty, params, names),
                            ReturnType::Default => false,
                        }
                }
                PathArguments::None => false,
            })
        }
        Type::Reference(r) => has_unbound_ident(&r.elem, params, names),
        Type::Ptr(p) => has_unbound_ident(&p.elem, params, names),
        Type::Slice(s) => has_unbound_ident(&s.elem, params, names),
        Type::Array(a) => has_unbound_ident(&a.elem, params, names),
        Type::Group(g) => has_unbound_ident(&g.elem, params, names),
        Type::Paren(p) => has_unbound_ident(&p.elem, params, names),
        Type::Tuple(t) => t
            .elems
            .iter()
            .any(|ty| has_unbound_ident(ty, params, names)),
        // For trait objects and impl-trait, only inspect the generic
        // arguments of the bounds; the trait names themselves are not
        // collected in `defined`, so checking them would false-positive.
        Type::TraitObject(t) => t
            .bounds
            .iter()
            .any(|b| bound_has_unbound_ident(b, params, names)),
        Type::ImplTrait(t) => t
            .bounds
            .iter()
            .any(|b| bound_has_unbound_ident(b, params, names)),
        Type::FnPtr(f) => {
            f.inputs
                .iter()
                .any(|arg| has_unbound_ident(&arg.ty, params, names))
                || match &f.output {
                    ReturnType::Type(_, ty) => has_unbound_ident(ty, params, names),
                    ReturnType::Default => false,
                }
        }
        // Type::Macro, Type::Verbatim etc.: we can't see inside, so
        // conservatively keep the alias (false negatives are safe;
        // false positives would remove legitimate API).
        _ => false,
    }
}

fn bound_has_unbound_ident(
    bound: &TypeParamBound,
    params: &HashSet<String>,
    names: &BoundNames,
) -> bool {
    match bound {
        TypeParamBound::Trait(tb) => tb.path.segments.iter().any(|seg| match &seg.arguments {
            PathArguments::AngleBracketed(ab) => ab.args.iter().any(|arg| match arg {
                GenericArgument::Type(ty) => has_unbound_ident(ty, params, names),
                GenericArgument::AssocType(at) => has_unbound_ident(&at.ty, params, names),
                _ => false,
            }),
            PathArguments::Parenthesized(p) => {
                p.inputs
                    .iter()
                    .any(|arg| has_unbound_ident(&arg.ty, params, names))
                    || match &p.output {
                        ReturnType::Type(_, ty) => has_unbound_ident(ty, params, names),
                        ReturnType::Default => false,
                    }
            }
            PathArguments::None => false,
        }),
        _ => false,
    }
}

/// Makes each function pointer field of a POD class whose signature autocxx
/// does not bind an `autocxx::UnboundFunctionPointer`, which has the same size
/// and alignment and cannot be called, with a note saying why.
pub(super) fn unbind_function_pointer_fields(
    bindgen_mod: &mut ItemMod,
    fields: &HashMap<QualifiedName, Vec<(String, String)>>,
) {
    if fields.is_empty() {
        return;
    }
    let Some((_, items)) = &mut bindgen_mod.content else {
        return;
    };
    for item in items {
        if let Item::Mod(root_mod) = item {
            if root_mod.ident == "root" {
                unbind_in_mod(root_mod, &Namespace::new(), fields);
            }
        }
    }
}

fn unbind_in_mod(
    module: &mut ItemMod,
    ns: &Namespace,
    fields: &HashMap<QualifiedName, Vec<(String, String)>>,
) {
    let Some((_, items)) = &mut module.content else {
        return;
    };
    for item in items {
        match item {
            Item::Mod(inner) => {
                let inner_ns = ns.push(inner.ident.to_string());
                unbind_in_mod(inner, &inner_ns, fields);
            }
            Item::Struct(s) => {
                let Some(unbound) = fields.get(&QualifiedName::new(ns, s.ident.clone().into()))
                else {
                    continue;
                };
                for field in &mut s.fields {
                    let Some((_, reason)) = unbound
                        .iter()
                        .find(|(name, _)| field.ident.as_ref().is_some_and(|id| id == name))
                    else {
                        continue;
                    };
                    let doc = format!(
                        "A C++ function pointer autocxx does not bind, because {reason}. \
                         It keeps its place in the struct, and Rust can neither call it \
                         nor set it to a Rust function."
                    );
                    field.attrs.push(syn::parse_quote! { #[doc = #doc] });
                    field.ty = syn::parse_quote! { autocxx::UnboundFunctionPointer };
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use syn::parse_quote;

    fn count_aliases(item_mod: &ItemMod) -> usize {
        fn walk(item_mod: &ItemMod, count: &mut usize) {
            if let Some((_, items)) = &item_mod.content {
                for item in items {
                    match item {
                        Item::Type(_) => *count += 1,
                        Item::Mod(m) => walk(m, count),
                        _ => {}
                    }
                }
            }
        }

        let mut count = 0;
        walk(item_mod, &mut count);
        count
    }

    fn declarations_mod(extra_a: &TokenStream, extra_b: &TokenStream) -> ItemMod {
        parse_quote! {
            mod bindgen {
                pub mod root {
                    pub mod a {
                        use self::super::super::root;
                        unsafe extern "C" {
                            #[link_name = "\u{1}data_bindgen_original"]
                            pub fn Cells_data_bindgen_original(this: *mut u8) -> *mut u32;
                        }
                        unsafe extern "C" {
                            #[link_name = "\u{1}data_bindgen_original"]
                            pub fn Cells_data_bindgen_original1(this: *const u8) -> *const u32;
                        }
                        unsafe extern "C" {
                            #[link_name = "\u{1}_ZN1a4Pair5firstEv"]
                            pub fn Pair_first_bindgen_original(this: *const u8) -> u32;
                            #[link_name = "\u{1}_ZN1a5COUNTE"]
                            pub static mut COUNT: u32;
                        }
                        #extra_a
                    }
                    pub mod b {
                        use self::super::super::root;
                        unsafe extern "C" {
                            #[link_name = "\u{1}data_bindgen_original"]
                            pub fn Cells_data_bindgen_original(this: *mut u16) -> *mut u64;
                        }
                        unsafe extern "C" {
                            #[link_name = "\u{1}data_bindgen_original"]
                            pub fn Cells_data_bindgen_original1(this: *const u16) -> *const u64;
                        }
                        #extra_b
                    }
                }
            }
        }
    }

    fn declared(m: &ItemMod) -> Vec<String> {
        let mut found = HashSet::new();
        let mut all = Vec::new();
        declarations_in(m, &mut Vec::new(), &mut found);
        for (scope, name) in found {
            all.push(format!("{}::{name}", scope.join("::")));
        }
        all.sort();
        all
    }

    fn nothing_outside() -> NamedOutside {
        NamedOutside::of(&[])
    }

    /// A class `Cells` in namespace `a`, with a method bindgen forwards to its
    /// declaration.
    fn cells_with_forwarding_method() -> TokenStream {
        quote::quote! {
            #[repr(C)]
            pub struct Cells {
                pub x: u32,
            }
            impl Cells {
                #[inline]
                pub unsafe fn data_bindgen_original_bindgen_original(&mut self) -> *mut u32 {
                    unsafe { Cells_data_bindgen_original(self) }
                }
            }
        }
    }

    #[test]
    fn declarations_nothing_names_are_removed_in_every_namespace() {
        let mut m = declarations_mod(&TokenStream::new(), &TokenStream::new());
        remove_unused_functions(&mut m, &nothing_outside());
        assert!(declared(&m).is_empty(), "{:?}", declared(&m));
        let rendered = m.to_token_stream().to_string();
        // A variable stays, and so does the block declaring it.
        assert!(rendered.contains("pub static mut COUNT"), "{rendered}");
        // The blocks left empty go.
        assert_eq!(rendered.matches("extern \"C\"").count(), 1, "{rendered}");
    }

    #[test]
    fn only_variables_allow_improper_ctypes() {
        let mut m = declarations_mod(&TokenStream::new(), &TokenStream::new());
        allow_improper_ctypes_on_variables(&mut m);
        let rendered = m.to_token_stream().to_string();
        assert_eq!(rendered.matches("improper_ctypes").count(), 1, "{rendered}");
        assert!(
            rendered.contains("# [allow (improper_ctypes)] pub static mut COUNT"),
            "{rendered}"
        );
    }

    fn variables(m: &ItemMod) -> Vec<String> {
        let mut found = HashSet::new();
        variables_in(m, &mut Vec::new(), &mut found);
        let mut all: Vec<String> = found
            .into_iter()
            .map(|(scope, name)| format!("{}::{name}", scope.join("::")))
            .collect();
        all.sort();
        all
    }

    fn variables_mod() -> ItemMod {
        parse_quote! {
            mod bindgen {
                pub mod root {
                    use self::super::root;
                    unsafe extern "C" {
                        pub static mut Used_cnt: u32;
                        pub static mut TOTAL: u32;
                    }
                    pub const Used_K: u32 = 3;
                    pub const LEN: usize = 4;
                    pub const DERIVED: u32 = root::BASE + 1;
                    pub const BASE: u32 = 1;
                    pub const _: () = ();
                    #[repr(C)]
                    pub struct Cells {
                        pub data: [u8; LEN],
                    }
                }
            }
        }
    }

    #[test]
    fn variables_nothing_names_are_removed() {
        let outside: Vec<Item> = vec![parse_quote! { pub use bindgen::root::TOTAL; }];
        let mut m = variables_mod();
        remove_unused_variables(&mut m, &NamedOutside::of(&outside));
        assert_eq!(variables(&m), vec!["root::LEN", "root::TOTAL"]);
        let rendered = m.to_token_stream().to_string();
        assert!(rendered.contains("const _"), "{rendered}");
    }

    #[test]
    fn a_constant_named_only_by_a_named_one_is_kept() {
        let outside: Vec<Item> = vec![parse_quote! { pub use bindgen::root::DERIVED; }];
        let mut m = variables_mod();
        remove_unused_variables(&mut m, &NamedOutside::of(&outside));
        assert_eq!(
            variables(&m),
            vec!["root::BASE", "root::DERIVED", "root::LEN"]
        );
        // Without the extern block's statics, the block goes.
        assert!(!m.to_token_stream().to_string().contains("extern"));
    }

    fn aliases_mod() -> ItemMod {
        parse_quote! {
            mod bindgen {
                pub mod root {
                    #[allow(unused_imports)]
                    use self::super::root;
                    pub struct Mode(pub u32);
                    pub use self::super::root::Mode as Cls_mode;
                    pub use self::super::root::Mode as Cls_state;
                    pub use self::super::root::Mode as Cls_kept;
                    pub use self::super::root::Mode as Cls_chained;
                    pub use self::super::root::Cls_chained as Cls_outer;
                    pub use self::super::root::Mode as Cls_named;
                    unsafe extern "C" {
                        pub static Cls_in: root::Cls_mode;
                        pub static Cls_out: root::Cls_kept;
                    }
                    #[repr(C)]
                    pub struct Cls {
                        state: root::Cls_state,
                    }
                }
            }
        }
    }

    /// An enum alias goes with the variables which alone named it, and stays
    /// where a field, a kept static, another kept alias or the code outside
    /// names it.
    #[test]
    fn enum_aliases_go_with_what_alone_named_them() {
        let outside: Vec<Item> = vec![parse_quote! {
            pub use bindgen::root::{Cls_named, Cls_out, Cls_outer};
        }];
        let mut m = aliases_mod();
        remove_unused_variables(&mut m, &NamedOutside::of(&outside));
        assert_eq!(
            variables(&m),
            vec![
                "root::Cls_chained",
                "root::Cls_kept",
                "root::Cls_named",
                "root::Cls_out",
                "root::Cls_outer",
                "root::Cls_state",
            ]
        );
        // The private import of `root` is not an alias.
        let rendered = m.to_token_stream().to_string();
        assert!(
            rendered.contains("use self :: super :: root ;"),
            "{rendered}"
        );
    }

    #[test]
    fn a_method_only_forwarding_to_a_declaration_goes_with_it() {
        let mut m = declarations_mod(&cells_with_forwarding_method(), &TokenStream::new());
        remove_unused_functions(&mut m, &nothing_outside());
        assert!(declared(&m).is_empty(), "{:?}", declared(&m));
        let rendered = m.to_token_stream().to_string();
        assert!(!rendered.contains("impl Cells"), "{rendered}");
        assert!(rendered.contains("pub struct Cells"), "{rendered}");
    }

    #[test]
    fn the_methods_of_a_reexported_type_go_with_what_they_call() {
        let outside: Vec<Item> = vec![
            parse_quote! { pub use bindgen::root::a::Cells; },
            parse_quote! { pub use bindgen::root::a::Grid; },
        ];
        let mut extra = cells_with_forwarding_method();
        extra.extend(quote::quote! { pub type Grid = root::a::Cells; });
        let mut m = declarations_mod(&extra, &TokenStream::new());
        remove_unused_functions(&mut m, &NamedOutside::of(&outside));
        assert!(declared(&m).is_empty(), "{:?}", declared(&m));
        let rendered = m.to_token_stream().to_string();
        assert!(!rendered.contains("impl Cells"), "{rendered}");
        assert!(rendered.contains("pub struct Cells"), "{rendered}");
    }

    #[test]
    fn a_declaration_named_outside_the_bindgen_mod_is_kept() {
        let outside: Vec<Item> = vec![parse_quote! {
            pub fn first(p: *const u8) -> u32 {
                unsafe { bindgen::root::a::Pair_first_bindgen_original(p) }
            }
        }];
        let mut m = declarations_mod(&TokenStream::new(), &TokenStream::new());
        remove_unused_functions(&mut m, &NamedOutside::of(&outside));
        assert_eq!(declared(&m), vec!["root::a::Pair_first_bindgen_original"]);
    }

    #[test]
    fn a_called_declaration_is_kept_in_its_own_namespace_only() {
        let mut m = declarations_mod(
            &quote::quote! {
                pub fn data(cells: *mut u8) -> *mut u32 {
                    unsafe { Cells_data_bindgen_original(cells) }
                }
            },
            &TokenStream::new(),
        );
        remove_unused_functions(&mut m, &nothing_outside());
        assert_eq!(declared(&m), vec!["root::a::Cells_data_bindgen_original"]);
    }

    #[test]
    fn a_declaration_named_by_path_import_or_macro_is_kept() {
        let mut m = declarations_mod(
            &quote::quote! {
                pub fn by_path() {
                    unsafe { root::b::Cells_data_bindgen_original1(core::ptr::null()) };
                }
                pub use super::b::Cells_data_bindgen_original as Imported;
            },
            &quote::quote! {
                pub fn in_macro() {
                    call!(Cells_data_bindgen_original1);
                }
            },
        );
        remove_unused_functions(&mut m, &nothing_outside());
        assert_eq!(
            declared(&m),
            vec![
                "root::b::Cells_data_bindgen_original",
                "root::b::Cells_data_bindgen_original1"
            ]
        );
    }

    #[test]
    fn removes_alias_with_unbound_param() {
        // The google/autocxx#1480 shape: RHS names _CharT but the
        // alias declares no generics and _CharT is defined nowhere.
        let mut m: ItemMod = parse_quote! {
            mod bindgen {
                pub struct basic_string_view {
                    _p: u8,
                }
                pub type basic_string___self_view = root::std::basic_string_view<_CharT>;
            }
        };
        remove_unbound_type_aliases(&mut m);
        assert_eq!(count_aliases(&m), 0);
    }

    #[test]
    fn keeps_alias_with_declared_param() {
        let mut m: ItemMod = parse_quote! {
            mod bindgen {
                pub struct basic_stream {
                    _p: u8,
                }
                pub type sentry_stream_type<_CharT> = root::basic_stream<_CharT>;
            }
        };
        remove_unbound_type_aliases(&mut m);
        assert_eq!(count_aliases(&m), 1);
    }

    #[test]
    fn keeps_alias_to_defined_and_primitive_types() {
        let mut m: ItemMod = parse_quote! {
            mod bindgen {
                pub struct Concrete {
                    _p: u8,
                }
                pub type A = Concrete;
                pub type B = u32;
                pub type C = *mut Concrete;
                pub type D = ::std::os::raw::c_char;
            }
        };
        remove_unbound_type_aliases(&mut m);
        assert_eq!(count_aliases(&m), 4);
    }

    #[test]
    fn keeps_alias_to_imported_name() {
        // autocxx injects imports (including a rename) into every
        // bindgen module; aliases to those names are legitimate.
        let mut m: ItemMod = parse_quote! {
            mod bindgen {
                #[allow(unused_imports)]
                use super::{cxxbridge, output};
                use autocxx::c_char16_t as bindgen_cchar16_t;
                pub type Foo = bindgen_cchar16_t;
            }
        };
        remove_unbound_type_aliases(&mut m);
        assert_eq!(count_aliases(&m), 1);
    }

    #[test]
    fn prunes_alias_chains_to_fixpoint() {
        // GoodLooking references BadAlias which itself gets pruned;
        // both must go.
        let mut m: ItemMod = parse_quote! {
            mod bindgen {
                pub struct Real {
                    _p: u8,
                }
                pub type BadAlias = Real<_CharT>;
                pub type GoodLooking = BadAlias;
                pub type Unaffected = Real;
            }
        };
        remove_unbound_type_aliases(&mut m);
        assert_eq!(count_aliases(&m), 1);
    }

    #[test]
    fn prunes_alias_naming_a_pruned_alias_by_path() {
        let mut m: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    pub mod ns {
                        pub struct Real {
                            _p: u8,
                        }
                        pub type Seq_iterator = root::std::vector<T>;
                        pub type Seq_reverse_iterator =
                            root::std::reverse_iterator<root::ns::Seq_iterator>;
                        pub type Unaffected = root::ns::Real;
                    }
                }
            }
        };
        remove_unbound_type_aliases(&mut m);
        assert_eq!(count_aliases(&m), 1);
    }

    #[test]
    fn pruning_one_of_two_same_named_items_keeps_the_name_bound() {
        let mut m: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    pub mod a {
                        pub type Bad = T;
                        pub type Shared = root::a::Bad;
                    }
                    pub mod b {
                        pub struct Shared;
                        pub type Keep = Shared;
                    }
                }
            }
        };
        remove_unbound_type_aliases(&mut m);
        assert_eq!(count_aliases(&m), 1);
    }

    #[test]
    fn removes_unbound_in_trait_object_bound_args() {
        let mut m: ItemMod = parse_quote! {
            mod bindgen {
                pub type Bad = *const dyn SomeTrait<_CharT>;
            }
        };
        remove_unbound_type_aliases(&mut m);
        assert_eq!(count_aliases(&m), 0);
    }

    #[test]
    fn removes_unbound_in_nested_mod_and_nested_position() {
        let mut m: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    pub mod std {
                        pub type bad = super::basic_thing<_Traits>;
                        pub type bad_ref = *const _Pointer;
                        pub type good = u8;
                    }
                }
            }
        };
        remove_unbound_type_aliases(&mut m);
        assert_eq!(count_aliases(&m), 1);
    }

    /// The names bound in the type namespace by the items directly
    /// inside the named module, in order.
    fn type_names_in(item_mod: &ItemMod, wanted: &str) -> Vec<String> {
        fn walk(item_mod: &ItemMod, wanted: &str, out: &mut Vec<String>) {
            if item_mod.ident == wanted {
                if let Some((_, items)) = &item_mod.content {
                    out.extend(items.iter().filter_map(type_namespace_item_name));
                }
            }
            if let Some((_, items)) = &item_mod.content {
                for item in items {
                    if let Item::Mod(m) = item {
                        walk(m, wanted, out);
                    }
                }
            }
        }
        let mut out = Vec::new();
        walk(item_mod, wanted, &mut out);
        out
    }

    /// The set the parse phase hands us, written in C++ form: `iterator`
    /// lives in the global namespace, `a::iterator` in namespace `a`.
    fn duplicated_names(names: &[&str]) -> HashSet<QualifiedName> {
        names
            .iter()
            .copied()
            .map(QualifiedName::new_from_cpp_name)
            .collect()
    }

    #[test]
    fn collapses_colliding_type_names() {
        // The google/autocxx#490 shape: members of two different class
        // template specializations both land on `root::iterator`.
        let mut m: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    pub type iterator = root::pointer;
                    pub type pointer = *mut root::Elem;
                    #[repr(C)]
                    pub struct Cursor {
                        pub it: root::iterator,
                    }
                    #[repr(C)]
                    pub struct iterator {
                        _unused: [u8; 0],
                    }
                }
            }
        };
        collapse_colliding_type_names(&mut m, &duplicated_names(&["iterator"]));
        assert_eq!(
            type_names_in(&m, "root"),
            vec!["iterator", "pointer", "Cursor"]
        );
    }

    #[test]
    fn collapses_more_than_two_colliding_names() {
        let mut m: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    pub type iterator = u8;
                    pub struct iterator {
                        _unused: [u8; 0],
                    }
                    pub union iterator {
                        a: u8,
                    }
                    pub enum iterator {
                        A,
                    }
                }
            }
        };
        collapse_colliding_type_names(&mut m, &duplicated_names(&["iterator"]));
        assert_eq!(type_names_in(&m, "root"), vec!["iterator"]);
    }

    #[test]
    fn collapsed_placeholder_derives_default() {
        // A struct with a field of the collapsed type keeps the
        // `#[derive(Default)]` bindgen wrote for it, so the placeholder
        // has to satisfy it or the mod stops compiling - which is the
        // one thing collapsing exists to prevent.
        let mut m: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    pub type iterator = u8;
                    #[repr(C)]
                    pub struct iterator {
                        _unused: [u8; 0],
                    }
                    #[repr(C)]
                    #[derive(Default)]
                    pub struct Cursor {
                        pub it: root::iterator,
                    }
                }
            }
        };
        collapse_colliding_type_names(&mut m, &duplicated_names(&["iterator"]));
        let Item::Mod(root) = &m.content.as_ref().unwrap().1[0] else {
            panic!("expected root mod")
        };
        let placeholder = root
            .content
            .as_ref()
            .unwrap()
            .1
            .iter()
            .find_map(|item| match item {
                Item::Struct(s) if s.ident == "iterator" => Some(s),
                _ => None,
            })
            .expect("collapsed placeholder");
        assert!(placeholder.attrs.iter().any(|attr| {
            attr.path().is_ident("derive")
                && quote::ToTokens::to_token_stream(attr)
                    .to_string()
                    .contains("Default")
        }));
    }

    #[test]
    fn collapsing_drops_impls_of_the_collapsed_type() {
        let mut m: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    pub struct iterator {
                        pub a: u8,
                    }
                    impl iterator {
                        pub fn get(&self) -> u8 {
                            self.a
                        }
                    }
                    pub type iterator = u8;
                    pub struct other {
                        _unused: [u8; 0],
                    }
                    impl other {
                        pub fn ok() {}
                    }
                }
            }
        };
        collapse_colliding_type_names(&mut m, &duplicated_names(&["iterator"]));
        let items = match &m.content.as_ref().unwrap().1[0] {
            Item::Mod(root) => root.content.as_ref().unwrap().1.clone(),
            _ => panic!("expected root mod"),
        };
        assert_eq!(
            items
                .iter()
                .filter_map(impl_self_type_name)
                .collect::<Vec<_>>(),
            vec!["other"]
        );
    }

    /// Assert that collapsing left the mod exactly as bindgen wrote it.
    fn assert_collapse_is_a_no_op(m: &ItemMod, duplicated: &HashSet<QualifiedName>) {
        let mut after = m.clone();
        collapse_colliding_type_names(&mut after, duplicated);
        assert_eq!(
            quote::ToTokens::to_token_stream(&after).to_string(),
            quote::ToTokens::to_token_stream(m).to_string()
        );
    }

    #[test]
    fn collapsing_leaves_distinct_and_differently_scoped_names_alone() {
        // Same name in two different modules is not a collision, and
        // neither is a type sharing a name with a function - however the
        // parse phase came to record those names as duplicated.
        let m: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    pub mod a {
                        pub struct iterator {
                            _unused: [u8; 0],
                        }
                    }
                    pub mod b {
                        pub struct iterator {
                            _unused: [u8; 0],
                        }
                    }
                    pub struct thing {
                        _unused: [u8; 0],
                    }
                    pub fn thing() {}
                }
            }
        };
        assert_collapse_is_a_no_op(
            &m,
            &duplicated_names(&["a::iterator", "b::iterator", "thing"]),
        );
    }

    #[test]
    fn collapsing_leaves_a_collision_the_parse_phase_did_not_record_alone() {
        // Two `iterator`s in one mod, but the parse phase did not record
        // that name as duplicated: it skipped one of the declarations for
        // its own reasons, and the alias survived as a real type which
        // other items may legitimately refer to. Collapsing on the
        // syntactic collision alone would turn that alias into a
        // zero-sized struct and quietly change the FFI signatures using
        // it, so the mod is emitted unaltered. The set is non-empty so
        // that the per-name gate is what the test exercises, not the
        // empty-set shortcut.
        let m: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    pub type iterator = *mut root::Elem;
                    pub struct iterator {
                        _unused: [u8; 0],
                    }
                    #[repr(C)]
                    pub struct Cursor {
                        pub it: root::iterator,
                    }
                }
            }
        };
        assert_collapse_is_a_no_op(&m, &duplicated_names(&["Elem"]));
    }

    #[test]
    fn collapsing_leaves_a_type_colliding_with_a_module_alone() {
        // Collapsing would mean deleting the module and everything in
        // it, so this collision is left to fail loudly instead.
        let m: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    pub struct iterator {
                        _unused: [u8; 0],
                    }
                    pub mod iterator {
                        pub struct Inner {
                            _unused: [u8; 0],
                        }
                    }
                }
            }
        };
        assert_collapse_is_a_no_op(&m, &duplicated_names(&["iterator"]));
    }

    #[test]
    fn collapsing_leaves_a_value_namespace_collision_alone() {
        // An opaque struct is no substitute for a constant, so a
        // collision in the value namespace is left to fail loudly too.
        let m: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    pub const LIMIT: u32 = 1;
                    pub const LIMIT: u32 = 2;
                }
            }
        };
        assert_collapse_is_a_no_op(&m, &duplicated_names(&["LIMIT"]));
    }

    /// The bindgen output a `derive_default` build produces, in miniature:
    /// a struct which could derive `Default`, one which could not and so got
    /// a zero-filling impl of bindgen's own, and the two helper impls bindgen
    /// writes whatever we asked for.
    fn mod_with_default_impls() -> ItemMod {
        parse_quote! {
            mod bindgen {
                pub mod root {
                    #[repr(C)]
                    #[derive(Default)]
                    pub struct Bitfieldy {
                        pub _bitfield_1: root::__BindgenBitfieldUnit<[u8; 1usize]>,
                    }
                    #[repr(u32)]
                    #[derive(Clone, Hash, PartialEq, Eq)]
                    pub enum Fruit {
                        APPLE = 1,
                        PEAR = 2,
                    }
                    #[repr(C)]
                    pub struct Basket {
                        pub fruit: root::Fruit,
                    }
                    impl Default for Basket {
                        fn default() -> Self {
                            let mut s = ::core::mem::MaybeUninit::<Self>::uninit();
                            unsafe {
                                ::core::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
                                s.assume_init()
                            }
                        }
                    }
                    impl<T> ::core::default::Default for __BindgenUnionField<T> {
                        #[inline]
                        fn default() -> Self {
                            Self::new()
                        }
                    }
                    impl<T: Copy + Default, const N: usize> Default for __BindgenOpaqueArray<T, N> {
                        fn default() -> Self {
                            Self([<T as Default>::default(); N])
                        }
                    }
                }
            }
        }
    }

    fn default_impl_self_types(item_mod: &ItemMod) -> Vec<String> {
        fn walk(item_mod: &ItemMod, found: &mut Vec<String>) {
            if let Some((_, items)) = &item_mod.content {
                for item in items {
                    match item {
                        Item::Impl(i) if i.trait_.is_some() => {
                            found.push(i.self_ty.to_token_stream().to_string());
                        }
                        Item::Mod(m) => walk(m, found),
                        _ => {}
                    }
                }
            }
        }

        let mut found = Vec::new();
        walk(item_mod, &mut found);
        found
    }

    #[test]
    fn strips_only_the_zero_filling_default_impl() {
        let mut m = mod_with_default_impls();
        remove_zero_filling_defaults(&mut m);
        let remaining = default_impl_self_types(&m);
        // The zero-filler for a type holding an enum is the unsound one.
        assert!(
            !remaining.iter().any(|ty| ty == "Basket"),
            "zero-filling impl survived: {remaining:?}"
        );
        // bindgen's own helpers construct a value properly; they stay.
        assert!(
            remaining
                .iter()
                .any(|ty| ty.contains("__BindgenUnionField")),
            "__BindgenUnionField impl was removed: {remaining:?}"
        );
        assert!(
            remaining
                .iter()
                .any(|ty| ty.contains("__BindgenOpaqueArray")),
            "__BindgenOpaqueArray impl was removed: {remaining:?}"
        );
    }

    #[test]
    fn leaves_a_structs_derived_default_alone() {
        let mut m = mod_with_default_impls();
        remove_zero_filling_defaults(&mut m);
        // A struct's derive delegates to its fields, and is the whole point
        // of asking bindgen for `derive_default` in the first place.
        let attrs = derives_of(&m, "Bitfieldy");
        assert!(
            attrs.contains(&"Default".to_string()),
            "the struct's derive was disturbed: {attrs:?}"
        );
    }

    /// The derive list of the named enum or struct, as plain strings.
    /// A mod shaped the way bindgen writes namespaced types, for the
    /// `derive!` pass to work over.
    fn mod_with_namespaced_types() -> ItemMod {
        parse_quote! {
            mod bindgen {
                pub mod root {
                    #[repr(C)]
                    #[derive(Default)]
                    pub struct Point {
                        pub x: u32,
                    }
                    #[repr(u32)]
                    #[derive(Clone, Hash, PartialEq, Eq)]
                    pub enum Fruit {
                        APPLE = 1,
                    }
                    pub mod ns {
                        #[repr(C)]
                        pub struct Point {
                            pub y: u32,
                        }
                    }
                }
            }
        }
    }

    fn derive_requests(entries: &[(&str, &[&str])]) -> DeriveRequests {
        entries
            .iter()
            .map(|(name, traits)| {
                (
                    QualifiedName::new_from_cpp_name(name),
                    traits
                        .iter()
                        .map(|t| syn::parse_str::<Path>(t).unwrap())
                        .collect(),
                )
            })
            .collect()
    }

    /// The derives on the type at `path`, which for these tests has to name
    /// the enclosing mods too: the fixture deliberately has two types called
    /// `Point`, and telling them apart is the point. Unlike [`derives_of`],
    /// this looks only in the mod the path names, never inside its children.
    fn derives_at(item_mod: &ItemMod, path: &[&str]) -> Vec<String> {
        let (name, mods) = path.split_last().expect("a path names something");
        let mut here = item_mod;
        for mod_name in mods {
            let (_, items) = here.content.as_ref().expect("an inline mod");
            here = items
                .iter()
                .find_map(|item| match item {
                    Item::Mod(m) if m.ident == mod_name => Some(m),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("no mod {mod_name}"));
        }
        let (_, items) = here.content.as_ref().expect("an inline mod");
        let attrs = items
            .iter()
            .find_map(|item| match item {
                Item::Enum(e) if e.ident == name => Some(&e.attrs),
                Item::Struct(s) if s.ident == name => Some(&s.attrs),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no type {name}"));
        let mut found = Vec::new();
        for attr in attrs {
            if !attr.path().is_ident("derive") {
                continue;
            }
            attr.parse_nested_meta(|meta| {
                found.push(meta.path.to_token_stream().to_string());
                Ok(())
            })
            .unwrap();
        }
        found
    }

    #[test]
    fn adds_requested_derives_to_the_named_type_only() {
        let mut m = mod_with_namespaced_types();
        add_requested_derives(
            &mut m,
            &derive_requests(&[("Point", &["Debug", "PartialEq"])]),
        );
        assert_eq!(
            derives_at(&m, &["root", "Point"]),
            vec!["Default", "Debug", "PartialEq"]
        );
        assert_eq!(
            derives_at(&m, &["root", "ns", "Point"]),
            Vec::<String>::new()
        );
    }

    #[test]
    fn tells_two_namespaces_apart() {
        let mut m = mod_with_namespaced_types();
        add_requested_derives(&mut m, &derive_requests(&[("ns::Point", &["Debug"])]));
        assert_eq!(derives_at(&m, &["root", "ns", "Point"]), vec!["Debug"]);
        assert_eq!(derives_at(&m, &["root", "Point"]), vec!["Default"]);
    }

    /// bindgen writes `Clone, Hash, PartialEq, Eq` onto every enum itself, and
    /// a second `#[derive(Clone)]` is a conflicting implementation.
    #[test]
    fn does_not_repeat_a_derive_bindgen_already_wrote() {
        let mut m = mod_with_namespaced_types();
        add_requested_derives(&mut m, &derive_requests(&[("Fruit", &["Clone", "Debug"])]));
        assert_eq!(
            derives_of(&m, "Fruit"),
            vec!["Clone", "Hash", "PartialEq", "Eq", "Debug"]
        );
    }

    #[test]
    fn leaves_unmentioned_types_alone() {
        let mut m = mod_with_namespaced_types();
        add_requested_derives(&mut m, &derive_requests(&[("Point", &["Debug"])]));
        assert_eq!(
            derives_of(&m, "Fruit"),
            vec!["Clone", "Hash", "PartialEq", "Eq"]
        );
    }

    fn derives_of(item_mod: &ItemMod, name: &str) -> Vec<String> {
        let mut found = Vec::new();
        for attr in attrs_of(item_mod, name) {
            if !attr.path().is_ident("derive") {
                continue;
            }
            attr.parse_nested_meta(|meta| {
                found.push(meta.path.to_token_stream().to_string());
                Ok(())
            })
            .unwrap();
        }
        found
    }

    fn attrs_of(item_mod: &ItemMod, name: &str) -> Vec<Attribute> {
        fn walk(item_mod: &ItemMod, name: &str, found: &mut Vec<Attribute>) {
            if let Some((_, items)) = &item_mod.content {
                for item in items {
                    match item {
                        Item::Enum(e) if e.ident == name => found.extend(e.attrs.iter().cloned()),
                        Item::Struct(s) if s.ident == name => found.extend(s.attrs.iter().cloned()),
                        Item::Mod(m) => walk(m, name, found),
                        _ => {}
                    }
                }
            }
        }

        let mut found = Vec::new();
        walk(item_mod, name, &mut found);
        found
    }

    /// The named method of the first `impl` block in the mod, as tokens with
    /// the whitespace normalized away, so that a test can say what it expects
    /// without minding how `quote` spaces it.
    fn method_tokens(item_mod: &ItemMod, name: &str) -> String {
        fn walk(item_mod: &ItemMod, name: &str, found: &mut Option<String>) {
            if let Some((_, items)) = &item_mod.content {
                for item in items {
                    match item {
                        Item::Impl(imp) => {
                            for impl_item in &imp.items {
                                if let ImplItem::Fn(f) = impl_item {
                                    if f.sig.ident == name {
                                        *found = Some(f.to_token_stream().to_string());
                                    }
                                }
                            }
                        }
                        Item::Mod(m) => walk(m, name, found),
                        _ => {}
                    }
                }
            }
        }

        let mut found = None;
        walk(item_mod, name, &mut found);
        found.unwrap_or_else(|| panic!("no method called {name}"))
    }

    fn tokens_of(item: impl ToTokens) -> String {
        item.to_token_stream().to_string()
    }

    /// The accessors bindgen writes for a struct of bitfields, one field per
    /// interesting field type: an unsigned C type spelled as an alias of the
    /// allocation unit's own integer, a signed one, `bool`, and an `enum`
    /// which no cast can produce.
    fn mod_with_bitfield_accessors() -> ItemMod {
        parse_quote! {
            mod bindgen {
                pub mod root {
                    impl Lots {
                        #[inline]
                        pub fn plain_unsigned(&self) -> ::std::os::raw::c_uint {
                            unsafe {
                                ::std::mem::transmute(self._bitfield_1.get(0usize, 4u8) as u32)
                            }
                        }
                        #[inline]
                        pub fn set_plain_unsigned(&mut self, val: ::std::os::raw::c_uint) {
                            unsafe {
                                let val: u32 = ::std::mem::transmute(val);
                                self._bitfield_1.set(0usize, 4u8, val as u64)
                            }
                        }
                        #[inline]
                        pub fn plain_int(&self) -> ::std::os::raw::c_int {
                            unsafe {
                                ::std::mem::transmute(self._bitfield_1.get(4usize, 4u8) as u32)
                            }
                        }
                        #[inline]
                        pub fn set_plain_int(&mut self, val: ::std::os::raw::c_int) {
                            unsafe {
                                let val: u32 = ::std::mem::transmute(val);
                                self._bitfield_1.set(4usize, 4u8, val as u64)
                            }
                        }
                        #[inline]
                        pub fn flag(&self) -> bool {
                            unsafe {
                                ::std::mem::transmute(self._bitfield_1.get(8usize, 1u8) as u8)
                            }
                        }
                        #[inline]
                        pub fn set_flag(&mut self, val: bool) {
                            unsafe {
                                let val: u8 = ::std::mem::transmute(val);
                                self._bitfield_1.set(8usize, 1u8, val as u64)
                            }
                        }
                        #[inline]
                        pub unsafe fn flag_raw(this: *const Self) -> bool {
                            unsafe {
                                ::std::mem::transmute(<root::__BindgenBitfieldUnit<[u8; 2usize]>>::raw_get(
                                    ::std::ptr::addr_of!((*this)._bitfield_1),
                                    8usize,
                                    1u8,
                                ) as u8)
                            }
                        }
                        #[inline]
                        pub unsafe fn set_flag_raw(this: *mut Self, val: bool) {
                            unsafe {
                                let val: u8 = ::std::mem::transmute(val);
                                <root::__BindgenBitfieldUnit<[u8; 2usize]>>::raw_set(
                                    ::std::ptr::addr_of_mut!((*this)._bitfield_1),
                                    8usize,
                                    1u8,
                                    val as u64,
                                )
                            }
                        }
                        #[inline]
                        pub fn shade(&self) -> root::Shade {
                            unsafe {
                                ::std::mem::transmute(self._bitfield_1.get(9usize, 2u8) as u32)
                            }
                        }
                        #[inline]
                        pub fn set_shade(&mut self, val: root::Shade) {
                            unsafe {
                                let val: u32 = ::std::mem::transmute(val);
                                self._bitfield_1.set(9usize, 2u8, val as u64)
                            }
                        }
                        #[inline]
                        pub fn new_bitfield_1(
                            plain_int: ::std::os::raw::c_int,
                            flag: bool,
                            shade: root::Shade,
                        ) -> root::__BindgenBitfieldUnit<[u8; 2usize]> {
                            let mut __bindgen_bitfield_unit: root::__BindgenBitfieldUnit<[u8; 2usize]> =
                                Default::default();
                            __bindgen_bitfield_unit.set(4usize, 4u8, {
                                let plain_int: u32 = unsafe { ::std::mem::transmute(plain_int) };
                                plain_int as u64
                            });
                            __bindgen_bitfield_unit.set(8usize, 1u8, {
                                let flag: u8 = unsafe { ::std::mem::transmute(flag) };
                                flag as u64
                            });
                            __bindgen_bitfield_unit.set(9usize, 2u8, {
                                let shade: u32 = unsafe { ::std::mem::transmute(shade) };
                                shade as u64
                            });
                            __bindgen_bitfield_unit
                        }
                    }
                }
            }
        }
    }

    /// The accessors bindgen writes for a struct's bitfields where it reads and
    /// writes the allocation unit through its `_const` methods, marking each
    /// accessor `#[allow(unnecessary_transmutes)]`: a signed field narrower than
    /// its type, whose getter sign-extends the read, a `bool`, and an `enum`.
    fn mod_with_const_bitfield_accessors() -> ItemMod {
        parse_quote! {
            mod bindgen {
                pub mod root {
                    impl Lots {
                        #[inline]
                        #[allow(unnecessary_transmutes)]
                        pub fn plain_int(&self) -> ::std::os::raw::c_int {
                            unsafe {
                                ::std::mem::transmute(
                                    (((((self._bitfield_1.get_const::<4usize, 4u8>()) as u32) << 28usize)
                                        as ::std::os::raw::c_int) >> 28usize) as u32
                                )
                            }
                        }
                        #[inline]
                        #[allow(unnecessary_transmutes)]
                        pub fn set_plain_int(&mut self, val: ::std::os::raw::c_int) {
                            unsafe {
                                let val: u32 = ::std::mem::transmute(val);
                                self._bitfield_1.set_const::<4usize, 4u8>(val as u64)
                            }
                        }
                        #[inline]
                        #[allow(unnecessary_transmutes)]
                        pub unsafe fn plain_int_raw(this: *const Self) -> ::std::os::raw::c_int {
                            unsafe {
                                ::std::mem::transmute(
                                    (((((<root::__BindgenBitfieldUnit<[u8; 2usize]>>::raw_get_const::<4usize, 4u8>(
                                        ::std::ptr::addr_of!((*this)._bitfield_1),
                                    )) as u32) << 28usize) as ::std::os::raw::c_int) >> 28usize) as u32
                                )
                            }
                        }
                        #[inline]
                        #[allow(unnecessary_transmutes)]
                        pub fn flag(&self) -> bool {
                            unsafe {
                                ::std::mem::transmute(self._bitfield_1.get_const::<8usize, 1u8>() as u8)
                            }
                        }
                        #[inline]
                        #[allow(unnecessary_transmutes)]
                        pub fn shade(&self) -> root::Shade {
                            unsafe {
                                ::std::mem::transmute(self._bitfield_1.get_const::<9usize, 2u8>() as u32)
                            }
                        }
                        #[inline]
                        #[allow(unnecessary_transmutes)]
                        pub fn set_shade(&mut self, val: root::Shade) {
                            unsafe {
                                let val: u32 = ::std::mem::transmute(val);
                                self._bitfield_1.set_const::<9usize, 2u8>(val as u64)
                            }
                        }
                        #[inline]
                        #[allow(unnecessary_transmutes)]
                        pub fn new_bitfield_1(
                            plain_int: ::std::os::raw::c_int,
                            shade: root::Shade,
                        ) -> root::__BindgenBitfieldUnit<[u8; 2usize]> {
                            let mut __bindgen_bitfield_unit: root::__BindgenBitfieldUnit<[u8; 2usize]> =
                                Default::default();
                            __bindgen_bitfield_unit.set_const::<4usize, 4u8>({
                                let plain_int: u32 = unsafe { ::std::mem::transmute(plain_int) };
                                plain_int as u64
                            });
                            __bindgen_bitfield_unit.set_const::<9usize, 2u8>({
                                let shade: u32 = unsafe { ::std::mem::transmute(shade) };
                                shade as u64
                            });
                            __bindgen_bitfield_unit
                        }
                    }
                }
            }
        }
    }

    /// A sign-extended read converts like any other: the extension stays and
    /// the transmute, its `unsafe` block and the `allow` go.
    #[test]
    fn casts_a_sign_extended_read() {
        let mut m = mod_with_const_bitfield_accessors();
        simplify_bitfield_transmutes(&mut m);
        assert_eq!(
            method_tokens(&m, "plain_int"),
            expected_method(&parse_quote! {
                #[inline]
                pub fn plain_int(&self) -> ::std::os::raw::c_int {
                    (((((self._bitfield_1.get_const::<4usize, 4u8>()) as u32) << 28usize)
                        as ::std::os::raw::c_int) >> 28usize) as u32 as ::std::os::raw::c_int
                }
            })
        );
        assert_eq!(
            method_tokens(&m, "set_plain_int"),
            expected_method(&parse_quote! {
                #[inline]
                pub fn set_plain_int(&mut self, val: ::std::os::raw::c_int) {
                    let val: u32 = val as u32;
                    self._bitfield_1.set_const::<4usize, 4u8>(val as u64)
                }
            })
        );
        let raw = method_tokens(&m, "plain_int_raw");
        assert!(!raw.contains("transmute"), "kept its transmute: {raw}");
        assert!(raw.contains("unsafe {"), "lost its unsafe block: {raw}");
        assert!(!raw.contains("allow"), "kept its allow: {raw}");
        assert_eq!(
            method_tokens(&m, "flag"),
            expected_method(&parse_quote! {
                #[inline]
                pub fn flag(&self) -> bool {
                    self._bitfield_1.get_const::<8usize, 1u8>() as u8 != 0
                }
            })
        );
    }

    /// An `enum` field keeps the transmute no cast can replace, but not the
    /// `allow`, which the transmute left does not need.
    #[test]
    fn drops_the_allow_from_an_enum_accessor() {
        let mut m = mod_with_const_bitfield_accessors();
        simplify_bitfield_transmutes(&mut m);
        assert_eq!(
            method_tokens(&m, "shade"),
            expected_method(&parse_quote! {
                #[inline]
                pub fn shade(&self) -> root::Shade {
                    unsafe {
                        ::std::mem::transmute(self._bitfield_1.get_const::<9usize, 2u8>() as u32)
                    }
                }
            })
        );
        assert_eq!(
            method_tokens(&m, "set_shade"),
            expected_method(&parse_quote! {
                #[inline]
                pub fn set_shade(&mut self, val: root::Shade) {
                    unsafe {
                        let val: u32 = ::std::mem::transmute(val);
                        self._bitfield_1.set_const::<9usize, 2u8>(val as u64)
                    }
                }
            })
        );
    }

    /// A constructor writing through `set_const` converts each integer field
    /// with a cast, keeps the `enum` field's transmute and drops the `allow`.
    #[test]
    fn rewrites_a_constructor_writing_through_set_const() {
        let mut m = mod_with_const_bitfield_accessors();
        simplify_bitfield_transmutes(&mut m);
        assert_eq!(
            method_tokens(&m, "new_bitfield_1"),
            expected_method(&parse_quote! {
                #[inline]
                pub fn new_bitfield_1(
                    plain_int: ::std::os::raw::c_int,
                    shade: root::Shade,
                ) -> root::__BindgenBitfieldUnit<[u8; 2usize]> {
                    let mut __bindgen_bitfield_unit: root::__BindgenBitfieldUnit<[u8; 2usize]> =
                        Default::default();
                    __bindgen_bitfield_unit.set_const::<4usize, 4u8>({
                        let plain_int: u32 = plain_int as u32;
                        plain_int as u64
                    });
                    __bindgen_bitfield_unit.set_const::<9usize, 2u8>({
                        let shade: u32 = unsafe { ::std::mem::transmute(shade) };
                        shade as u64
                    });
                    __bindgen_bitfield_unit
                }
            })
        );
    }

    /// A signed field's accessors cast, in both directions, and lose the
    /// `unsafe` block they no longer need.
    #[test]
    fn casts_between_integers_of_differing_signedness() {
        let mut m = mod_with_bitfield_accessors();
        simplify_bitfield_transmutes(&mut m);
        assert_eq!(
            method_tokens(&m, "plain_int"),
            expected_method(&parse_quote! {
                #[inline]
                pub fn plain_int(&self) -> ::std::os::raw::c_int {
                    self._bitfield_1.get(4usize, 4u8) as u32 as ::std::os::raw::c_int
                }
            })
        );
        assert_eq!(
            method_tokens(&m, "set_plain_int"),
            expected_method(&parse_quote! {
                #[inline]
                pub fn set_plain_int(&mut self, val: ::std::os::raw::c_int) {
                    let val: u32 = val as u32;
                    self._bitfield_1.set(4usize, 4u8, val as u64)
                }
            })
        );
    }

    /// `unsigned` and the `u32` its allocation unit deals in are one type
    /// under two names, so neither direction needs a cast at all - writing one
    /// would be `clippy::unnecessary_cast`.
    #[test]
    fn writes_no_cast_between_two_names_for_one_unsigned_type() {
        let mut m = mod_with_bitfield_accessors();
        simplify_bitfield_transmutes(&mut m);
        assert_eq!(
            method_tokens(&m, "plain_unsigned"),
            expected_method(&parse_quote! {
                #[inline]
                pub fn plain_unsigned(&self) -> ::std::os::raw::c_uint {
                    self._bitfield_1.get(0usize, 4u8) as u32
                }
            })
        );
        assert_eq!(
            method_tokens(&m, "set_plain_unsigned"),
            expected_method(&parse_quote! {
                #[inline]
                pub fn set_plain_unsigned(&mut self, val: ::std::os::raw::c_uint) {
                    let val: u32 = val;
                    self._bitfield_1.set(0usize, 4u8, val as u64)
                }
            })
        );
    }

    /// A `bool` reads back as a comparison and writes as a cast.
    #[test]
    fn compares_against_zero_for_a_bool_field() {
        let mut m = mod_with_bitfield_accessors();
        simplify_bitfield_transmutes(&mut m);
        assert_eq!(
            method_tokens(&m, "flag"),
            expected_method(&parse_quote! {
                #[inline]
                pub fn flag(&self) -> bool {
                    self._bitfield_1.get(8usize, 1u8) as u8 != 0
                }
            })
        );
        assert_eq!(
            method_tokens(&m, "set_flag"),
            expected_method(&parse_quote! {
                #[inline]
                pub fn set_flag(&mut self, val: bool) {
                    let val: u8 = val as u8;
                    self._bitfield_1.set(8usize, 1u8, val as u64)
                }
            })
        );
    }

    /// The `_raw` accessors dereference a raw pointer, so their `unsafe` block
    /// stays even once the transmute inside it is gone.
    #[test]
    fn keeps_the_unsafe_block_of_a_raw_accessor() {
        let mut m = mod_with_bitfield_accessors();
        simplify_bitfield_transmutes(&mut m);
        for name in ["flag_raw", "set_flag_raw"] {
            let rendered = method_tokens(&m, name);
            assert!(
                !rendered.contains("transmute"),
                "{name} kept its transmute: {rendered}"
            );
            assert!(
                rendered.contains("unsafe {"),
                "{name} lost the unsafe block it still needs: {rendered}"
            );
        }
    }

    /// Each field of the allocation unit constructor is converted on its own,
    /// so the `enum` among them keeps its transmute while its neighbours lose
    /// theirs.
    #[test]
    fn converts_the_bitfield_unit_constructor_field_by_field() {
        let mut m = mod_with_bitfield_accessors();
        simplify_bitfield_transmutes(&mut m);
        assert_eq!(
            method_tokens(&m, "new_bitfield_1"),
            expected_method(&parse_quote! {
                #[inline]
                pub fn new_bitfield_1(
                    plain_int: ::std::os::raw::c_int,
                    flag: bool,
                    shade: root::Shade,
                ) -> root::__BindgenBitfieldUnit<[u8; 2usize]> {
                    let mut __bindgen_bitfield_unit: root::__BindgenBitfieldUnit<[u8; 2usize]> =
                        Default::default();
                    __bindgen_bitfield_unit.set(4usize, 4u8, {
                        let plain_int: u32 = plain_int as u32;
                        plain_int as u64
                    });
                    __bindgen_bitfield_unit.set(8usize, 1u8, {
                        let flag: u8 = flag as u8;
                        flag as u64
                    });
                    __bindgen_bitfield_unit.set(9usize, 2u8, {
                        let shade: u32 = unsafe { ::std::mem::transmute(shade) };
                        shade as u64
                    });
                    __bindgen_bitfield_unit
                }
            })
        );
    }

    /// No cast turns an integer into a Rust `enum`, so a bitfield of C++
    /// `enum` type is left exactly as bindgen wrote it - `unsafe` block and
    /// all. rustc agrees: `unnecessary_transmutes` does not fire on it either.
    #[test]
    fn leaves_an_enum_bitfield_alone() {
        let before = mod_with_bitfield_accessors();
        let mut after = before.clone();
        simplify_bitfield_transmutes(&mut after);
        for name in ["shade", "set_shade"] {
            assert_eq!(
                method_tokens(&after, name),
                method_tokens(&before, name),
                "{name} was rewritten"
            );
        }
    }

    /// A bitfield of a `union` reaches its allocation unit through
    /// `__BindgenUnionField::as_ref`, which is an `unsafe fn`: the transmute
    /// goes but the block around it stays, or the accessor stops compiling.
    #[test]
    fn keeps_the_unsafe_block_of_a_union_field_accessor() {
        let mut m: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    impl Unioned {
                        #[inline]
                        pub fn flag(&self) -> bool {
                            unsafe {
                                ::std::mem::transmute(
                                    self._bitfield_1.as_ref().get(0usize, 1u8) as u8
                                )
                            }
                        }
                        #[inline]
                        pub fn set_flag(&mut self, val: bool) {
                            unsafe {
                                let val: u8 = ::std::mem::transmute(val);
                                self._bitfield_1.as_mut().set(0usize, 1u8, val as u64)
                            }
                        }
                    }
                }
            }
        };
        simplify_bitfield_transmutes(&mut m);
        assert_eq!(
            method_tokens(&m, "flag"),
            expected_method(&parse_quote! {
                #[inline]
                pub fn flag(&self) -> bool {
                    unsafe { self._bitfield_1.as_ref().get(0usize, 1u8) as u8 != 0 }
                }
            })
        );
        assert_eq!(
            method_tokens(&m, "set_flag"),
            expected_method(&parse_quote! {
                #[inline]
                pub fn set_flag(&mut self, val: bool) {
                    unsafe {
                        let val: u8 = val as u8;
                        self._bitfield_1.as_mut().set(0usize, 1u8, val as u64)
                    }
                }
            })
        );
    }

    /// A union whose members are all bitfields is a Rust `union`, whose
    /// accessors read the unit as a struct's do. Reading a field of a `union`
    /// is `unsafe`, so the block stays.
    #[test]
    fn keeps_the_unsafe_block_of_a_rust_union_accessor() {
        let mut m: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    #[repr(C)]
                    pub union AllBits {
                        pub _bindgen_align: [u32; 0],
                        pub _bitfield_1: root::__BindgenBitfieldUnit<[u8; 1usize]>,
                    }
                    impl AllBits {
                        #[inline]
                        #[allow(unnecessary_transmutes)]
                        pub fn y(&self) -> ::std::os::raw::c_uint {
                            unsafe {
                                ::std::mem::transmute(self._bitfield_1.get_const::<0usize, 2u8>() as u32)
                            }
                        }
                        #[inline]
                        #[allow(unnecessary_transmutes)]
                        pub fn set_y(&mut self, val: ::std::os::raw::c_uint) {
                            unsafe {
                                let val: u32 = ::std::mem::transmute(val);
                                self._bitfield_1.set_const::<0usize, 2u8>(val as u64)
                            }
                        }
                    }
                }
            }
        };
        simplify_bitfield_transmutes(&mut m);
        assert_eq!(
            method_tokens(&m, "y"),
            expected_method(&parse_quote! {
                #[inline]
                pub fn y(&self) -> ::std::os::raw::c_uint {
                    unsafe { self._bitfield_1.get_const::<0usize, 2u8>() as u32 }
                }
            })
        );
        assert_eq!(
            method_tokens(&m, "set_y"),
            expected_method(&parse_quote! {
                #[inline]
                pub fn set_y(&mut self, val: ::std::os::raw::c_uint) {
                    unsafe {
                        let val: u32 = val;
                        self._bitfield_1.set_const::<0usize, 2u8>(val as u64)
                    }
                }
            })
        );
    }

    /// A `const` or `volatile` field's type is wrapped in a marker alias which
    /// stands for its argument, so the integer inside converts with a cast.
    #[test]
    fn sees_through_the_cv_qualifier_markers() {
        let mut m: ItemMod = parse_quote! {
            mod bindgen {
                pub type __bindgen_marker_Const<T> = T;
                pub mod root {
                    impl Qualified {
                        #[inline]
                        #[allow(unnecessary_transmutes)]
                        pub fn set_a(&mut self, val: __bindgen_marker_Const<::std::os::raw::c_int>) {
                            unsafe {
                                let val: u32 = ::std::mem::transmute(val);
                                self._bitfield_1.set_const::<0usize, 3u8>(val as u64)
                            }
                        }
                    }
                }
            }
        };
        simplify_bitfield_transmutes(&mut m);
        assert_eq!(
            method_tokens(&m, "set_a"),
            expected_method(&parse_quote! {
                #[inline]
                pub fn set_a(&mut self, val: __bindgen_marker_Const<::std::os::raw::c_int>) {
                    let val: u32 = val as u32;
                    self._bitfield_1.set_const::<0usize, 3u8>(val as u64)
                }
            })
        );
    }

    /// A generic alias which does not simply stand for its argument may hide
    /// an integer, so its transmute keeps the `allow`.
    #[test]
    fn keeps_the_allow_where_it_cannot_see_the_type() {
        let mut m: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    pub type Widened<T> = [T; 1];
                    impl Hidden {
                        #[inline]
                        #[allow(unnecessary_transmutes)]
                        pub fn a(&self) -> root::Widened<u32> {
                            unsafe {
                                ::std::mem::transmute(self._bitfield_1.get_const::<0usize, 3u8>() as u32)
                            }
                        }
                    }
                }
            }
        };
        simplify_bitfield_transmutes(&mut m);
        let a = method_tokens(&m, "a");
        assert!(a.contains("allow"), "lost its allow: {a}");
        assert!(a.contains("transmute"), "lost its transmute: {a}");
    }

    /// `usize` is its own type however wide it turns out to be, so it gets a
    /// written-out cast rather than being taken for the `u64` beside it.
    #[test]
    fn casts_rather_than_assuming_usize_is_a_fixed_width_type() {
        let mut m: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    impl Sizes {
                        #[inline]
                        pub fn sz(&self) -> usize {
                            unsafe {
                                ::std::mem::transmute(self._bitfield_1.get(0usize, 8u8) as u64)
                            }
                        }
                    }
                }
            }
        };
        simplify_bitfield_transmutes(&mut m);
        assert_eq!(
            method_tokens(&m, "sz"),
            expected_method(&parse_quote! {
                #[inline]
                pub fn sz(&self) -> usize {
                    self._bitfield_1.get(0usize, 8u8) as u64 as usize
                }
            })
        );
    }

    /// rustc lints the type a `typedef` finally names, not the name the field
    /// was declared with, so the pass has to follow the mod's aliases to reach
    /// the same answer - through as many of them as it takes, and across the
    /// namespace the alias is declared in.
    #[test]
    fn follows_type_aliases_to_the_integer_underneath() {
        let mut m: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    pub mod detail {
                        pub type Handle = ::std::os::raw::c_int;
                    }
                    pub type Alias = root::detail::Handle;
                    pub type Flag = bool;
                    impl Aliased {
                        #[inline]
                        pub fn handle(&self) -> root::Alias {
                            unsafe {
                                ::std::mem::transmute(self._bitfield_1.get(0usize, 4u8) as u32)
                            }
                        }
                        #[inline]
                        pub fn set_flag(&mut self, val: root::Flag) {
                            unsafe {
                                let val: u8 = ::std::mem::transmute(val);
                                self._bitfield_1.set(4usize, 1u8, val as u64)
                            }
                        }
                    }
                }
            }
        };
        simplify_bitfield_transmutes(&mut m);
        assert_eq!(
            method_tokens(&m, "handle"),
            expected_method(&parse_quote! {
                #[inline]
                pub fn handle(&self) -> root::Alias {
                    self._bitfield_1.get(0usize, 4u8) as u32 as root::Alias
                }
            })
        );
        assert_eq!(
            method_tokens(&m, "set_flag"),
            expected_method(&parse_quote! {
                #[inline]
                pub fn set_flag(&mut self, val: root::Flag) {
                    let val: u8 = val as u8;
                    self._bitfield_1.set(4usize, 1u8, val as u64)
                }
            })
        );
    }

    /// A C++ `namespace raw` (or `ffi`) holding a type named like one of the
    /// C aliases is the user's own, and no integer: bindgen writes it as a
    /// relative path under `root`, where the real `c_int` is absolute. Taking
    /// it for an integer would emit `x as root::raw::c_int`, which is E0605 -
    /// a hard error on input that was perfectly valid.
    #[test]
    fn leaves_a_user_type_named_like_a_c_alias_alone() {
        let before: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    pub mod raw {
                        #[repr(u32)]
                        pub enum c_int {
                            ZERO = 0,
                        }
                    }
                    pub mod ffi {
                        #[repr(u32)]
                        pub enum c_uint {
                            ZERO = 0,
                        }
                    }
                    impl Confusing {
                        #[inline]
                        pub fn theirs(&self) -> root::raw::c_int {
                            unsafe {
                                ::std::mem::transmute(self._bitfield_1.get(0usize, 2u8) as u32)
                            }
                        }
                        #[inline]
                        pub fn set_theirs(&mut self, val: root::ffi::c_uint) {
                            unsafe {
                                let val: u32 = ::std::mem::transmute(val);
                                self._bitfield_1.set(0usize, 2u8, val as u64)
                            }
                        }
                    }
                }
            }
        };
        let mut after = before.clone();
        simplify_bitfield_transmutes(&mut after);
        assert_eq!(tokens_of(&after), tokens_of(&before));
    }

    /// A header may define as many aliases as it likes, and following the
    /// chain only part of the way would leave the transmute - and the lint -
    /// exactly where they were. This chain is deliberately longer than any
    /// depth limit would plausibly have been.
    #[test]
    fn follows_an_alias_chain_of_any_length() {
        const LINKS: usize = 40;
        let mut aliases = TokenStream::new();
        aliases.extend(quote_alias("Alias0", "::std::os::raw::c_int"));
        for link in 1..LINKS {
            aliases.extend(quote_alias(
                &format!("Alias{link}"),
                &format!("root::Alias{}", link - 1),
            ));
        }
        let last = format!("root::Alias{}", LINKS - 1);
        let last: Type = syn::parse_str(&last).unwrap();
        let mut m: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    #aliases
                    impl Chained {
                        #[inline]
                        pub fn deep(&self) -> #last {
                            unsafe {
                                ::std::mem::transmute(self._bitfield_1.get(0usize, 4u8) as u32)
                            }
                        }
                    }
                }
            }
        };
        simplify_bitfield_transmutes(&mut m);
        assert_eq!(
            method_tokens(&m, "deep"),
            expected_method(&parse_quote! {
                #[inline]
                pub fn deep(&self) -> #last {
                    self._bitfield_1.get(0usize, 4u8) as u32 as #last
                }
            })
        );
    }

    fn quote_alias(name: &str, target: &str) -> TokenStream {
        let name: Ident = syn::parse_str(name).unwrap();
        let target: Type = syn::parse_str(target).unwrap();
        let alias: Item = parse_quote! { pub type #name = #target; };
        alias.to_token_stream()
    }

    /// A cycle of aliases names no type at all and could never compile, so
    /// resolution stops rather than spinning, and the accessor is left as
    /// bindgen wrote it.
    #[test]
    fn stops_at_a_cycle_of_aliases() {
        let before: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    pub type Ouroboros = root::Tail;
                    pub type Tail = root::Ouroboros;
                    impl Cyclic {
                        #[inline]
                        pub fn round(&self) -> root::Ouroboros {
                            unsafe {
                                ::std::mem::transmute(self._bitfield_1.get(0usize, 4u8) as u32)
                            }
                        }
                    }
                }
            }
        };
        let mut after = before.clone();
        simplify_bitfield_transmutes(&mut after);
        assert_eq!(tokens_of(&after), tokens_of(&before));
    }

    /// An alias to something no cast can produce is still left alone, however
    /// many aliases it took to find that out.
    #[test]
    fn leaves_an_alias_to_a_non_scalar_alone() {
        let before: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    pub type Shade = root::Colour;
                    impl Aliased {
                        #[inline]
                        pub fn shade(&self) -> root::Shade {
                            unsafe {
                                ::std::mem::transmute(self._bitfield_1.get(0usize, 2u8) as u32)
                            }
                        }
                    }
                }
            }
        };
        let mut after = before.clone();
        simplify_bitfield_transmutes(&mut after);
        assert_eq!(tokens_of(&after), tokens_of(&before));
    }

    /// Nothing outside the shapes above is touched, however much it looks like
    /// a transmute we could simplify.
    #[test]
    fn leaves_transmutes_which_are_not_bitfield_accessors_alone() {
        let before: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    impl<T> __BindgenUnionField<T> {
                        #[inline]
                        pub unsafe fn as_ref(&self) -> &T {
                            unsafe { ::std::mem::transmute(self) }
                        }
                    }
                    impl Whatever {
                        // A getter shape, but the value comes from somewhere
                        // we know nothing about.
                        #[inline]
                        pub fn thing(&self) -> u8 {
                            unsafe { ::std::mem::transmute(elsewhere() as u8) }
                        }
                    }
                }
            }
        };
        let mut after = before.clone();
        simplify_bitfield_transmutes(&mut after);
        assert_eq!(tokens_of(&after), tokens_of(&before));
    }

    /// An expected method, rendered the same way `method_tokens` renders the
    /// real one so that the two are comparable.
    fn expected_method(f: &syn::ImplItemFn) -> String {
        f.to_token_stream().to_string()
    }
}
