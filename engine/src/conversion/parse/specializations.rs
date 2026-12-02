// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! bindgen's `__bindgen_marker_Specialization<Written, (A0, A1, ...)>`.
//!
//! bindgen writes a template instantiation as `Written`: its template applied
//! to the arguments for the parameters the definition uses, under the names
//! the header spelled them with. The marker adds every argument of the
//! specialization as clang's canonical type has them, each as
//! `__bindgen_marker_CppName<T, "spelling">`. It is a fake type, so nothing
//! which reaches rustc or the analysis may still hold one: each is either
//! written back as `Written`, which is what bindgen emits without the marker,
//! or *completed* - written as its template applied to all of the canonical
//! arguments, which C++ is then spelled from.
//!
//! Only an instantiation of an identity template
//! ([`crate::known_types::TypeDatabase::is_identity_template`]) is completed,
//! where it is used - a parameter, a return, an alias target, the payload of
//! a `std::unique_ptr` or `std::shared_ptr` - and only if every argument, at
//! every depth, is one [`allowed`] lets through. Every other marker is
//! written back, so nothing else changes: a field, base or variable is
//! layout, which `Written` describes; an identity template's instantiation
//! as another template's argument is named in C++ by that template's
//! arguments, which are as bindgen wrote them; and any other instantiation
//! keeps the identity it always had.
//!
//! A map's specialization may itself be an argument of another map, in the
//! mapped type and the allocator, and of a `std::pair` or `std::vector`
//! there: never in a key, comparator, hasher or key equality. It is allowed
//! where its spelling is the one its own arguments, allowed in turn, give it;
//! it is completed with the map holding it, and C++ names it by that spelling.
//! A map holding one which is not allowed is written back, as any other map
//! over an argument outside the list is.
//!
//! bindgen also marks an instantiation written through an alias template
//! which reorders, fixes or defaults the arguments of what it aliases, as
//! `__bindgen_marker_WrittenArgumentsDiffer<T>`: its `Written` names another
//! specialization. The mark is dropped wherever `Written` is layout, and kept
//! in a use for the type converter to refuse, unless the use is an identity
//! template's instantiation which is completed from its canonical arguments.

use crate::conversion::api::MapContainer;
use crate::conversion::type_helpers::unwrap_written_arguments_differ;
use crate::known_types::{known_types, CxxGenericType};
use crate::types::QualifiedName;
use syn::{
    punctuated::Punctuated,
    visit_mut::{self, VisitMut},
    AngleBracketedGenericArguments, Expr, ExprLit, Fields, GenericArgument, Item, ItemMod, Lit,
    PathArguments, PointerMutability, Type, TypePath, TypePtr,
};

const MARKER: &str = "__bindgen_marker_Specialization";
const CPP_NAME: &str = "__bindgen_marker_CppName";
const CONST: &str = "__bindgen_marker_Const";

/// `Written` and the canonical arguments, if `typ` is a marker.
fn marker_parts(typ: &TypePath) -> Option<(&Type, &Type)> {
    let args = marker_arguments(typ, MARKER)?;
    let mut args = args.iter();
    match (args.next(), args.next(), args.next()) {
        (Some(GenericArgument::Type(written)), Some(GenericArgument::Type(arguments)), None) => {
            Some((written, arguments))
        }
        _ => None,
    }
}

/// The arguments of `typ`, if it is the marker called `name`.
fn marker_arguments<'a>(
    typ: &'a TypePath,
    name: &str,
) -> Option<&'a Punctuated<GenericArgument, syn::token::Comma>> {
    if typ.qself.is_some() || typ.path.segments.len() != 1 {
        return None;
    }
    let segment = typ.path.segments.first()?;
    if segment.ident != name {
        return None;
    }
    match &segment.arguments {
        PathArguments::AngleBracketed(args) => Some(&args.args),
        _ => None,
    }
}

/// Writes every marker back as its `Written`, which is what bindgen emits
/// without the marker. The written-arguments mark is dropped too unless
/// `keep_differ`.
struct Strip {
    keep_differ: bool,
}

/// For layout: the verbatim mod, fields and variables.
fn strip(ty: &mut Type) {
    Strip { keep_differ: false }.visit_type_mut(ty);
}

/// For a use, where an instantiation written with the wrong arguments has to
/// stay recognisable.
fn strip_keeping_differ(ty: &mut Type) {
    Strip { keep_differ: true }.visit_type_mut(ty);
}

impl VisitMut for Strip {
    fn visit_type_mut(&mut self, ty: &mut Type) {
        if let Type::Path(typ) = ty {
            if let Some((written, _)) = marker_parts(typ) {
                *ty = written.clone();
                self.visit_type_mut(ty);
                return;
            }
            if !self.keep_differ {
                if let Some(inner) = unwrap_written_arguments_differ(typ) {
                    *ty = inner.clone();
                    self.visit_type_mut(ty);
                    return;
                }
            }
        }
        visit_mut::visit_type_mut(self, ty);
    }
}

/// The bindgen mod as bindgen writes it without the marker: what is emitted
/// verbatim.
pub(crate) fn strip_specialization_markers(module: &mut ItemMod) {
    Strip { keep_differ: false }.visit_item_mod_mut(module);
}

/// The C++ name bindgen reported for the class or enum it calls by a
/// [`QualifiedName`], qualified by its enclosing classes if it is a member
/// of one: `Outer::Value` for bindgen's `Outer_Value`.
pub(crate) type ReportedCppName<'a> = &'a dyn Fn(&QualifiedName) -> Option<String>;

/// The items the analysis reads: every marker completed or written back.
pub(crate) fn items_for_analysis(items: &[Item], names: ReportedCppName) -> Vec<Item> {
    let mut items = items.to_vec();
    for item in &mut items {
        Resolve(names).visit_item_mut(item);
    }
    items
}

/// Applies [`resolve`] to every type outside a field or variable.
struct Resolve<'a>(ReportedCppName<'a>);

impl VisitMut for Resolve<'_> {
    fn visit_item_mut(&mut self, item: &mut Item) {
        match item {
            Item::Struct(s) => strip_fields(&mut s.fields),
            Item::Union(u) => {
                for field in u.fields.named.iter_mut() {
                    strip(&mut field.ty);
                }
            }
            // A variable's type is the layout of its storage.
            Item::Static(s) => strip(&mut s.ty),
            Item::Const(c) => strip(&mut c.ty),
            _ => visit_mut::visit_item_mut(self, item),
        }
    }

    fn visit_foreign_item_static_mut(&mut self, item: &mut syn::ForeignItemStatic) {
        strip(&mut item.ty);
    }

    fn visit_type_mut(&mut self, ty: &mut Type) {
        resolve(ty, self.0);
    }
}

fn strip_fields(fields: &mut Fields) {
    for field in fields.iter_mut() {
        strip(&mut field.ty);
    }
}

/// Completes an identity template's instantiation in `ty`, which is a use,
/// and writes back every other marker.
fn resolve(ty: &mut Type, names: ReportedCppName) {
    match ty {
        Type::Path(typ) => {
            if let Some(inner) = unwrap_written_arguments_differ(typ) {
                // Completing from the canonical arguments does not read the
                // written ones.
                let completed = match inner {
                    Type::Path(inner) => marker_parts(inner)
                        .filter(|(written, arguments)| completable(written, arguments, names)),
                    _ => None,
                };
                match completed {
                    Some((written, arguments)) => *ty = complete(written, arguments),
                    None => strip_keeping_differ(ty),
                }
                return;
            }
            if let Some((written, arguments)) = marker_parts(typ) {
                if completable(written, arguments, names) {
                    *ty = complete(written, arguments);
                } else {
                    *ty = written.clone();
                    resolve(ty, names);
                }
                return;
            }
            let holds_a_use = holds_a_use(typ);
            for segment in typ.path.segments.iter_mut() {
                if let PathArguments::AngleBracketed(args) = &mut segment.arguments {
                    for arg in args.args.iter_mut() {
                        if let GenericArgument::Type(arg) = arg {
                            if holds_a_use {
                                resolve(arg, names);
                            } else {
                                strip_keeping_differ(arg);
                            }
                        }
                    }
                }
            }
        }
        Type::Ptr(p) => resolve(&mut p.elem, names),
        Type::Reference(r) => resolve(&mut r.elem, names),
        Type::Paren(p) => resolve(&mut p.elem, names),
        Type::Group(g) => resolve(&mut g.elem, names),
        Type::FnPtr(f) => {
            for input in f.inputs.iter_mut() {
                resolve(&mut input.ty, names);
            }
            if let syn::ReturnType::Type(_, ret) = &mut f.output {
                resolve(ret, names);
            }
        }
        _ => strip_keeping_differ(ty),
    }
}

/// Whether the arguments of `typ` are uses of their own: those of anything
/// outside the bindgen mod - another marker bindgen wraps a type in, or the
/// `Option` round a function pointer - and the payload of a `std::unique_ptr`
/// or `std::shared_ptr`. A class template's arguments, `std::vector`'s
/// included, are named by writing them out as bindgen wrote them.
fn holds_a_use(typ: &TypePath) -> bool {
    let in_the_bindgen_mod = typ
        .path
        .segments
        .first()
        .is_some_and(|segment| segment.ident == "root");
    !in_the_bindgen_mod
        || matches!(
            known_types().cxx_generic_behavior(&QualifiedName::from_type_path(typ)),
            CxxGenericType::CppUniquePtr | CxxGenericType::CppSharedPtr
        )
}

/// Whether the marker `written`, `arguments` instantiates a template
/// autocxx names by all of its arguments, with every argument [`allowed`].
fn completable(written: &Type, arguments: &Type, names: ReportedCppName) -> bool {
    let Type::Path(written) = written else {
        return false;
    };
    if !written
        .path
        .segments
        .first()
        .is_some_and(|segment| segment.ident == "root")
    {
        return false;
    }
    let Some(container) = map_container(written) else {
        return false;
    };
    allowed_map_arguments(arguments, container, Maps::Completed, names)
}

/// The map template `written` names, if it is one, with no arguments.
fn map_container(written: &TypePath) -> Option<MapContainer> {
    let template = QualifiedName::from_type_path(written);
    if written.qself.is_some()
        || written
            .path
            .segments
            .iter()
            .any(|s| !s.arguments.is_empty())
        || !known_types().is_identity_template(&template)
    {
        return None;
    }
    MapContainer::of(&template)
}

/// Which maps' specializations an argument may be.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Maps {
    /// None: a key, a comparator, hasher or key equality, or outside a
    /// map's mapped type and allocator.
    None,
    /// One whose arguments are allowed in turn.
    Completed,
}

/// Whether every element of a `container` specialization's tuple
/// `arguments` is [`allowed`], a map's specialization `maps` allows only in
/// the mapped type and the allocator.
fn allowed_map_arguments(
    arguments: &Type,
    container: MapContainer,
    maps: Maps,
    names: ReportedCppName,
) -> bool {
    let Type::Tuple(tuple) = arguments else {
        return false;
    };
    let count = tuple.elems.len();
    let expected = match container {
        MapContainer::Ordered => 4,
        MapContainer::Unordered => 5,
    };
    let unordered = container == MapContainer::Unordered;
    count == expected
        && tuple.elems.iter().enumerate().all(|(index, argument)| {
            let maps = if index == 1 || index == count - 1 {
                maps
            } else {
                Maps::None
            };
            allowed(argument, None, unordered, maps, names)
        })
}

/// The standard library class templates an argument may instantiate, each
/// with the number of arguments its specialization has.
const STD_TEMPLATES: &[(&str, usize)] = &[
    ("basic_string", 3),
    ("char_traits", 1),
    ("allocator", 1),
    ("less", 1),
    ("pair", 2),
    ("vector", 2),
];

/// [`STD_TEMPLATES`] allowed only within a `std::unordered_map`'s
/// arguments: its default hasher and key equality.
const UNORDERED_STD_TEMPLATES: &[(&str, usize)] = &[("hash", 1), ("equal_to", 1)];

/// The builtins an argument may be, by bindgen's rendering and C++ spelling.
const BUILTINS: &[(&str, &str)] = &[
    ("bool", "bool"),
    ("c_char", "char"),
    ("c_schar", "signed char"),
    ("c_uchar", "unsigned char"),
    ("c_short", "short"),
    ("c_ushort", "unsigned short"),
    ("c_int", "int"),
    ("c_uint", "unsigned int"),
    ("c_long", "long"),
    ("c_ulong", "unsigned long"),
    ("c_longlong", "long long"),
    ("c_ulonglong", "unsigned long long"),
    ("f32", "float"),
    ("f64", "double"),
];

/// Names autocxx gives meaning of its own, which a class sharing one would
/// be confused with.
const RESERVED_NAMES: &[&str] = &[
    "Pin",
    "String",
    "Box",
    "Vec",
    "Option",
    "Result",
    "UniquePtr",
    "SharedPtr",
    "WeakPtr",
    "CxxString",
    "CxxVector",
];

/// Whether every element of the marker's tuple `arguments` is [`allowed`],
/// as arguments of the standard library template `within`, if any, within
/// a `std::unordered_map`'s arguments if `unordered`.
fn allowed_arguments(
    arguments: &Type,
    within: Option<&str>,
    unordered: bool,
    maps: Maps,
    names: ReportedCppName,
) -> bool {
    let Type::Tuple(arguments) = arguments else {
        return false;
    };
    !arguments.elems.is_empty()
        && arguments
            .elems
            .iter()
            .all(|argument| allowed(argument, within, unordered, maps, names))
}

/// Whether the tuple element `argument`, `__bindgen_marker_CppName<T,
/// "spelling">`, names a type autocxx binds a map over, and `spelling`
/// is what the C++ name of that type is.
///
/// `T` is bindgen's flattened path, and the spelling built from clang's
/// declarations. They have to agree: a builtin listed in [`BUILTINS`]; a
/// class or enum whose path is its C++ name, or for a member class the
/// path's namespaces and the name bindgen reported for it - so `Outer_Inner`
/// declared as such and `Outer::Inner` are each matched only by their own
/// spelling - which is not a template's specialization and does not share a
/// name in [`RESERVED_NAMES`] or with a type autocxx knows; one of
/// [`STD_TEMPLATES`]' specializations with arguments allowed in turn, or of
/// [`UNORDERED_STD_TEMPLATES`]' if `unordered`; `void`
/// as `std::less`'s argument, or as `std::equal_to`'s if `unordered`; or a
/// pointer to any but `void` and pointers, with `const` at either level; a
/// map's specialization where `maps` allows one. bindgen marks only classes and enums it
/// found complete, declared in a named or global namespace, directly or as
/// public members of classes which are not templates, and not hidden.
fn allowed(
    argument: &Type,
    within: Option<&str>,
    unordered: bool,
    maps: Maps,
    names: ReportedCppName,
) -> bool {
    let Type::Path(argument) = argument else {
        return false;
    };
    let Some(args) = marker_arguments(argument, CPP_NAME) else {
        return false;
    };
    let mut args = args.iter();
    let (Some(GenericArgument::Type(ty)), Some(GenericArgument::Const(spelling)), None) =
        (args.next(), args.next(), args.next())
    else {
        return false;
    };
    let Expr::Lit(ExprLit {
        lit: Lit::Str(spelling),
        ..
    }) = spelling
    else {
        return false;
    };
    expected_spelling(ty, within, unordered, maps, names)
        .is_some_and(|expected| expected == spelling.value())
}

/// The container and arguments, if `ty` is a map's specialization marker.
fn nested_map(ty: &Type) -> Option<(MapContainer, &Type)> {
    let Type::Path(typ) = ty else {
        return None;
    };
    let (Type::Path(written), arguments) = marker_parts(typ)? else {
        return None;
    };
    Some((map_container(written)?, arguments))
}

/// The C++ spelling of `ty`, a tuple element's type, if it is one
/// [`allowed`] lets through.
fn expected_spelling(
    ty: &Type,
    within: Option<&str>,
    unordered: bool,
    maps: Maps,
    names: ReportedCppName,
) -> Option<String> {
    match ty {
        Type::Ptr(TypePtr {
            mutability, elem, ..
        }) => {
            let pointee = match &**elem {
                Type::Ptr(_) => return None,
                pointee => expected_spelling(pointee, None, unordered, Maps::None, names)?,
            };
            if pointee == "void" {
                return None;
            }
            Some(match mutability {
                PointerMutability::Mut(_) => format!("{pointee}*"),
                PointerMutability::Const(_) => format!("const {pointee}*"),
            })
        }
        Type::Path(typ) => {
            if let Some(args) = marker_arguments(typ, CONST) {
                let mut args = args.iter();
                let (Some(GenericArgument::Type(inner)), None) = (args.next(), args.next()) else {
                    return None;
                };
                let inner_spelling =
                    expected_spelling(inner, within, unordered, Maps::None, names)?;
                return Some(match inner {
                    Type::Ptr(_) => format!("{inner_spelling} const"),
                    _ => format!("const {inner_spelling}"),
                });
            }
            if let Some((container, arguments)) = nested_map(ty) {
                if maps == Maps::None
                    || !allowed_map_arguments(arguments, container, Maps::Completed, names)
                {
                    return None;
                }
                return Some(format!(
                    "{}<{}>",
                    container.cpp_name(),
                    argument_spellings(arguments)?.join(", ")
                ));
            }
            if let Some((written, arguments)) = marker_parts(typ) {
                return std_specialization_spelling(written, arguments, unordered, maps, names);
            }
            if typ.qself.is_some() {
                return None;
            }
            let segments: Vec<_> = typ.path.segments.iter().collect();
            if segments.iter().any(|s| !s.arguments.is_empty()) {
                return None;
            }
            let idents: Vec<String> = segments.iter().map(|s| s.ident.to_string()).collect();
            match idents.as_slice() {
                [std, os, raw, builtin] if std == "std" && os == "os" && raw == "raw" => {
                    if builtin == "c_void" {
                        let transparent = match within {
                            Some("less") => true,
                            Some("equal_to") => unordered,
                            _ => false,
                        };
                        return transparent.then(|| "void".to_string());
                    }
                    builtin_spelling(builtin)
                }
                [builtin] => builtin_spelling(builtin),
                [root, path @ ..] if root == "root" && !path.is_empty() => {
                    let qn = QualifiedName::from_type_path(typ);
                    let name = path.last().expect("not empty");
                    if path.first().is_some_and(|first| first == "std")
                        || RESERVED_NAMES.contains(&name.as_str())
                        || known_types().is_known_type(&qn)
                    {
                        return None;
                    }
                    // A member class keeps its enclosing classes' names,
                    // which bindgen's path runs together into one.
                    Some(match names(&qn).filter(|cpp| cpp.contains("::")) {
                        Some(member) => path[..path.len() - 1]
                            .iter()
                            .map(String::as_str)
                            .chain(std::iter::once(member.as_str()))
                            .collect::<Vec<_>>()
                            .join("::"),
                        None => path.join("::"),
                    })
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// `T` and `spelling`, if `argument` is a completed specialization's
/// argument `__bindgen_marker_CppName<T, "spelling">`.
pub(crate) fn cpp_name_parts(argument: &Type) -> Option<(&Type, String)> {
    let Type::Path(argument) = argument else {
        return None;
    };
    let mut args = marker_arguments(argument, CPP_NAME)?.iter();
    match (args.next(), args.next(), args.next()) {
        (
            Some(GenericArgument::Type(ty)),
            Some(GenericArgument::Const(Expr::Lit(ExprLit {
                lit: Lit::Str(spelling),
                ..
            }))),
            None,
        ) => Some((ty, spelling.value())),
        _ => None,
    }
}

fn builtin_spelling(rendered: &str) -> Option<String> {
    BUILTINS
        .iter()
        .find(|(rs, _)| *rs == rendered)
        .map(|(_, cpp)| cpp.to_string())
}

/// The spelling of the nested marker `written`, `arguments`, if it is one of
/// [`STD_TEMPLATES`]' specializations with allowed arguments, or of
/// [`UNORDERED_STD_TEMPLATES`]' if `unordered`. A map's specialization is
/// allowed as `maps` says in a `std::pair`, `std::vector` or `std::allocator`.
fn std_specialization_spelling(
    written: &Type,
    arguments: &Type,
    unordered: bool,
    maps: Maps,
    names: ReportedCppName,
) -> Option<String> {
    let Type::Path(written) = written else {
        return None;
    };
    let idents: Vec<String> = written
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect();
    if written.qself.is_some()
        || idents.len() < 3
        || idents[0] != "root"
        || idents[1] != "std"
        || written
            .path
            .segments
            .iter()
            .any(|s| !s.arguments.is_empty())
    {
        return None;
    }
    let name = idents.last().expect("checked above");
    let unordered_templates: &[(&str, usize)] = if unordered {
        UNORDERED_STD_TEMPLATES
    } else {
        &[]
    };
    let &(_, count) = STD_TEMPLATES
        .iter()
        .chain(unordered_templates)
        .find(|(n, _)| n == name)?;
    let Type::Tuple(tuple) = arguments else {
        return None;
    };
    let maps = match name.as_str() {
        "pair" | "vector" | "allocator" => maps,
        _ => Maps::None,
    };
    if tuple.elems.len() != count
        || !allowed_arguments(arguments, Some(name), unordered, maps, names)
    {
        return None;
    }
    Some(format!(
        "std::{name}<{}>",
        argument_spellings(arguments)?.join(", ")
    ))
}

/// The spelling of each element of the marker's tuple `arguments`.
fn argument_spellings(arguments: &Type) -> Option<Vec<String>> {
    let Type::Tuple(tuple) = arguments else {
        return None;
    };
    tuple
        .elems
        .iter()
        .map(|element| cpp_name_parts(element).map(|(_, spelling)| spelling))
        .collect()
}

/// `written`'s template applied to every one of `arguments`, each a
/// `__bindgen_marker_CppName` its C++ is spelled from, and every marker
/// within them completed in turn.
fn complete(written: &Type, arguments: &Type) -> Type {
    let (Type::Path(written), Type::Tuple(arguments)) = (written, arguments) else {
        return written.clone();
    };
    let mut completed = written.clone();
    let args: Punctuated<GenericArgument, syn::token::Comma> = arguments
        .elems
        .iter()
        .map(|arg| {
            let mut arg = arg.clone();
            CompleteAll.visit_type_mut(&mut arg);
            GenericArgument::Type(arg)
        })
        .collect();
    if let Some(last) = completed.path.segments.last_mut() {
        last.arguments = PathArguments::AngleBracketed(AngleBracketedGenericArguments {
            colon2_token: None,
            lt_token: Default::default(),
            args,
            gt_token: Default::default(),
        });
    }
    Type::Path(completed)
}

/// Completes every marker.
struct CompleteAll;

impl VisitMut for CompleteAll {
    fn visit_type_mut(&mut self, ty: &mut Type) {
        if let Type::Path(typ) = ty {
            if let Some((written, arguments)) = marker_parts(typ) {
                *ty = complete(written, arguments);
                return;
            }
        }
        visit_mut::visit_type_mut(self, ty);
    }
}

#[cfg(test)]
mod tests {
    use super::{items_for_analysis, strip_specialization_markers};
    use crate::types::QualifiedName;
    use quote::ToTokens;
    use syn::{parse_quote, Item, ItemMod};

    fn analysed(item: Item) -> String {
        analysed_with(item, &|_| None)
    }

    /// With `names` as what bindgen reported each class's C++ name to be.
    fn analysed_with(item: Item, names: &dyn Fn(&QualifiedName) -> Option<String>) -> String {
        items_for_analysis(&[item], names)[0]
            .to_token_stream()
            .to_string()
    }

    /// A `std::map<int, V>` with `value` as the tuple's second element.
    fn map(value: &syn::Type) -> syn::Type {
        let spelling = spelling_of(value);
        let pair = format!("std::pair<const int, {spelling}>");
        let allocator = format!("std::allocator<{pair}>");
        parse_quote! {
            __bindgen_marker_Specialization<root::std::map, (
                __bindgen_marker_CppName<::std::os::raw::c_int, "int">,
                #value,
                __bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::less,
                    (__bindgen_marker_CppName<::std::os::raw::c_int, "int">,)>, "std::less<int>">,
                __bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::allocator,
                    (__bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::pair, (
                        __bindgen_marker_CppName<__bindgen_marker_Const<::std::os::raw::c_int>, "const int">,
                        #value,
                    )>, #pair>,)>, #allocator>,
            )>
        }
    }

    /// The spelling in the tuple element `element`.
    fn spelling_of(element: &syn::Type) -> String {
        let text = element.to_token_stream().to_string();
        let start = text.rfind(", \"").expect("a spelling") + 3;
        text[start..text.len() - 3].to_string()
    }

    /// `f` taking `ty`.
    fn taker(ty: syn::Type) -> Item {
        parse_quote! {
            extern "C" {
                pub fn f(m: #ty);
            }
        }
    }

    fn map_taker(value: syn::Type) -> Item {
        let map = map(&value);
        taker(parse_quote! { *const #map })
    }

    const INT: &str = "__bindgen_marker_CppName<::std::os::raw::c_int, \"int\">";

    fn completed(value: &str) -> bool {
        let text = analysed(map_taker(syn::parse_str(value).unwrap()));
        assert!(!text.contains("__bindgen_marker_Specialization"), "{text}");
        text.contains("root :: std :: map <")
    }

    #[test]
    fn verbatim_mod_has_no_marker() {
        let mut module: ItemMod = parse_quote! {
            mod bindgen {
                pub struct S { pub m: __bindgen_marker_Specialization<root::M, (__bindgen_marker_CppName<c_int, "int">,)> }
                extern "C" {
                    pub fn f(w: *const __bindgen_marker_Specialization<
                        root::W<c_int, __bindgen_marker_Specialization<root::E, (__bindgen_marker_CppName<c_int, "int">,)>>,
                        (__bindgen_marker_CppName<c_int, "int">,)>);
                }
            }
        };
        strip_specialization_markers(&mut module);
        let text = module.to_token_stream().to_string();
        assert!(!text.contains("__bindgen_marker"), "{text}");
        assert!(text.contains("root :: W < c_int , root :: E >"), "{text}");
    }

    #[test]
    fn map_of_allowed_arguments_is_completed() {
        assert!(completed(INT));
        assert!(completed(
            "__bindgen_marker_CppName<root::ns::Value, \"ns::Value\">"
        ));
        assert!(completed(
            "__bindgen_marker_CppName<*const root::Value, \"const Value*\">"
        ));
        assert!(completed(
            "__bindgen_marker_CppName<__bindgen_marker_Const<*mut root::Value>, \"Value* const\">"
        ));
    }

    #[test]
    fn map_of_arguments_outside_the_list_is_written_back() {
        // A nested class bindgen did not report as one.
        assert!(!completed(
            "__bindgen_marker_CppName<root::Outer_Inner, \"Outer::Inner\">"
        ));
        // A user template's specialization.
        assert!(!completed(
            "__bindgen_marker_CppName<root::W<::std::os::raw::c_int>, \"W<int>\">"
        ));
        assert!(!completed(
            "__bindgen_marker_CppName<__bindgen_marker_Specialization<root::W, (__bindgen_marker_CppName<::std::os::raw::c_int, \"int\">,)>, \"W<int>\">"
        ));
        // A name autocxx gives a meaning of its own.
        assert!(!completed("__bindgen_marker_CppName<root::Pin, \"Pin\">"));
        // A pointer to a pointer, and to void.
        assert!(!completed(
            "__bindgen_marker_CppName<*mut *mut ::std::os::raw::c_int, \"int**\">"
        ));
        assert!(!completed(
            "__bindgen_marker_CppName<*mut ::std::os::raw::c_void, \"void*\">"
        ));
        // A builtin which is not listed.
        assert!(!completed("__bindgen_marker_CppName<u128, \"__int128\">"));
    }

    /// bindgen's report of `Outer_Inner` and `ns::Outer_Inner_Deep`: member
    /// classes `Outer::Inner` and `ns::Outer::Inner::Deep`.
    fn member_names(name: &QualifiedName) -> Option<String> {
        match name.to_cpp_name().as_str() {
            "Outer_Inner" => Some("Outer::Inner".to_string()),
            "ns::Outer_Inner_Deep" => Some("Outer::Inner::Deep".to_string()),
            _ => None,
        }
    }

    fn completed_with_member_names(value: &str) -> bool {
        let text = analysed_with(map_taker(syn::parse_str(value).unwrap()), &member_names);
        assert!(!text.contains("__bindgen_marker_Specialization"), "{text}");
        text.contains("root :: std :: map <")
    }

    #[test]
    fn map_of_member_classes_is_completed_by_their_reported_names() {
        assert!(completed_with_member_names(
            "__bindgen_marker_CppName<root::Outer_Inner, \"Outer::Inner\">"
        ));
        assert!(completed_with_member_names(
            "__bindgen_marker_CppName<root::ns::Outer_Inner_Deep, \"ns::Outer::Inner::Deep\">"
        ));
        assert!(completed_with_member_names(
            "__bindgen_marker_CppName<*const root::Outer_Inner, \"const Outer::Inner*\">"
        ));
    }

    /// A spelling which is not the reported name of the class at that path
    /// names another class: one declared under the flattened name, or a
    /// member of other enclosing classes.
    #[test]
    fn map_of_classes_spelled_otherwise_than_reported_is_written_back() {
        for value in [
            "__bindgen_marker_CppName<root::Outer_Inner, \"Outer_Inner\">",
            "__bindgen_marker_CppName<root::ns::Outer_Inner_Deep, \"ns::Outer_Inner_Deep\">",
            "__bindgen_marker_CppName<root::ns::Outer_Inner_Deep, \"ns::Outer_Inner::Deep\">",
            "__bindgen_marker_CppName<root::ns::Outer_Inner_Deep, \"Outer::Inner::Deep\">",
            "__bindgen_marker_CppName<root::Outer_Other, \"Outer::Other\">",
        ] {
            assert!(!completed_with_member_names(value), "{value}");
        }
    }

    #[test]
    fn map_as_another_templates_argument_is_written_back() {
        let map = map(&syn::parse_str(INT).unwrap());
        let text = analysed(taker(parse_quote! { *const root::W<#map> }));
        assert!(text.contains("root :: W < root :: std :: map >"), "{text}");
        let text = analysed(taker(parse_quote! { root::std::unique_ptr<#map> }));
        assert!(
            text.contains("root :: std :: unique_ptr < root :: std :: map <"),
            "{text}"
        );
        assert!(!text.contains("__bindgen_marker_Specialization"), "{text}");
    }

    /// `map(value)` as a tuple element, spelled as its arguments are, or as
    /// `spelling` says.
    fn map_element(value: &syn::Type, spelling: Option<&str>) -> syn::Type {
        let value_spelling = spelling_of(value);
        let own = format!(
            "std::map<int, {value_spelling}, std::less<int>, std::allocator<std::pair<const int, {value_spelling}>>>"
        );
        let spelling = spelling.map_or(own, str::to_string);
        let map = map(value);
        parse_quote! { __bindgen_marker_CppName<#map, #spelling> }
    }

    /// `f` taking a `std::map<int, value>`, as analysed.
    fn map_of(value: &syn::Type) -> String {
        let text = analysed(map_taker(value.clone()));
        assert!(!text.contains("__bindgen_marker_Specialization"), "{text}");
        text
    }

    const COMPLETED_INNER: &str =
        "__bindgen_marker_CppName < root :: std :: map < __bindgen_marker_CppName < :: std :: os :: raw :: c_int , \"int\" >";

    #[test]
    fn map_of_maps_is_completed_at_any_depth() {
        let int: syn::Type = syn::parse_str(INT).unwrap();
        let inner = map_element(&int, None);
        let text = map_of(&inner);
        assert!(text.contains("m : * const root :: std :: map < "), "{text}");
        assert!(text.contains(COMPLETED_INNER), "{text}");
        let deep = map_element(&inner, None);
        let text = map_of(&deep);
        assert!(!text.contains("root :: std :: map ,"), "{text}");
    }

    /// An inner map spelled otherwise than its arguments, or over an argument
    /// outside the list, leaves the map holding it written back, as does one
    /// holding such a map in turn.
    #[test]
    fn map_over_a_refused_inner_map_is_written_back() {
        let int: syn::Type = syn::parse_str(INT).unwrap();
        let misspelled = map_element(&int, Some("std::map<int, int>"));
        let off_list = map_element(
            &syn::parse_str("__bindgen_marker_CppName<root::Pin, \"Pin\">").unwrap(),
            None,
        );
        for inner in [&misspelled, &off_list, &map_element(&off_list, None)] {
            let text = analysed(map_taker(inner.clone()));
            assert!(text.contains("m : * const root :: std :: map)"), "{text}");
            assert!(!text.contains("__bindgen_marker"), "{text}");
        }
    }

    /// A map as a key, or a comparator's argument, leaves the map holding it
    /// written back.
    #[test]
    fn map_as_a_key_or_comparator_argument_is_written_back() {
        let int: syn::Type = syn::parse_str(INT).unwrap();
        let inner = map_element(&int, None);
        let keyed: syn::Type = parse_quote! {
            __bindgen_marker_Specialization<root::std::map, (
                #inner,
                __bindgen_marker_CppName<::std::os::raw::c_int, "int">,
                __bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::less, (#inner,)>, "std::less<int>">,
                __bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::allocator,
                    (__bindgen_marker_CppName<::std::os::raw::c_int, "int">,)>, "std::allocator<int>">,
            )>
        };
        let compared: syn::Type = parse_quote! {
            __bindgen_marker_Specialization<root::std::map, (
                __bindgen_marker_CppName<::std::os::raw::c_int, "int">,
                __bindgen_marker_CppName<::std::os::raw::c_int, "int">,
                __bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::less, (#inner,)>, "std::less<int>">,
                __bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::allocator,
                    (__bindgen_marker_CppName<::std::os::raw::c_int, "int">,)>, "std::allocator<int>">,
            )>
        };
        for map in [keyed, compared] {
            let text = analysed(taker(parse_quote! { *const #map }));
            assert!(text.contains("m : * const root :: std :: map)"), "{text}");
        }
    }

    /// A `std::vector` of maps as the mapped type is completed with the maps
    /// it holds.
    #[test]
    fn vector_of_maps_value_is_completed() {
        let int: syn::Type = syn::parse_str(INT).unwrap();
        let inner = map_element(&int, None);
        let inner_spelling = spelling_of(&inner);
        let vector = format!("std::vector<{inner_spelling}, std::allocator<{inner_spelling}>>");
        let allocator = format!("std::allocator<{inner_spelling}>");
        let value: syn::Type = parse_quote! {
            __bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::vector, (
                #inner,
                __bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::allocator, (#inner,)>, #allocator>,
            )>, #vector>
        };
        let text = map_of(&value);
        assert!(text.contains("root :: std :: vector < "), "{text}");
        assert!(text.contains(COMPLETED_INNER), "{text}");
    }

    #[test]
    fn other_templates_are_written_back() {
        let text = analysed(parse_quote! {
            extern "C" {
                pub fn f(w: *const __bindgen_marker_Specialization<
                    root::W<::std::os::raw::c_int>,
                    (__bindgen_marker_CppName<::std::os::raw::c_int, "int">,
                     __bindgen_marker_CppName<root::X, "X">,)>);
            }
        });
        assert!(
            text.contains("w : * const root :: W < :: std :: os :: raw :: c_int >"),
            "{text}"
        );
        assert!(!text.contains("__bindgen_marker"), "{text}");
    }

    /// `E<Y, X>` written `root::E<root::X, root::Y>`, marked as such.
    const FLIPPED: &str = "__bindgen_marker_WrittenArgumentsDiffer<__bindgen_marker_Specialization<
        root::E<root::X, root::Y>,
        (__bindgen_marker_CppName<root::Y, \"Y\">, __bindgen_marker_CppName<root::X, \"X\">,)>>";

    const KEPT: &str =
        "__bindgen_marker_WrittenArgumentsDiffer < root :: E < root :: X , root :: Y > >";

    fn flipped() -> syn::Type {
        syn::parse_str(FLIPPED).unwrap()
    }

    #[test]
    fn written_arguments_differ_is_dropped_from_layout() {
        let flipped = flipped();
        let mut module: ItemMod = parse_quote! {
            mod bindgen {
                pub struct S { pub m: #flipped }
                pub type T = #flipped;
                extern "C" {
                    pub fn f(w: *const #flipped);
                    pub static mut v: #flipped;
                }
            }
        };
        strip_specialization_markers(&mut module);
        let text = module.to_token_stream().to_string();
        assert!(!text.contains("__bindgen_marker"), "{text}");
        let text = analysed(parse_quote! {
            pub struct S { pub m: #flipped }
        });
        assert!(
            text.contains("pub m : root :: E < root :: X , root :: Y > }"),
            "{text}"
        );
        let text = analysed(parse_quote! {
            extern "C" { pub static mut v: #flipped; }
        });
        assert!(!text.contains("__bindgen_marker"), "{text}");
    }

    #[test]
    fn written_arguments_differ_is_kept_in_uses() {
        let flipped = flipped();
        let uses: [syn::Type; 5] = [
            parse_quote! { *const #flipped },
            parse_quote! { *const __bindgen_marker_Specialization<
            root::W<#flipped>,
            (__bindgen_marker_CppName<root::E<root::Y, root::X>, "E<Y, X>">,)> },
            parse_quote! { root::std::unique_ptr<#flipped> },
            parse_quote! { ::std::option::Option<unsafe extern "C" fn(a: *const #flipped)> },
            parse_quote! { [#flipped; 2] },
        ];
        for ty in uses {
            let text = analysed(taker(ty));
            assert!(text.contains(KEPT), "{text}");
            assert!(!text.contains("__bindgen_marker_Specialization"), "{text}");
        }
        let text = analysed(parse_quote! { pub type T = #flipped; });
        assert!(text.contains(KEPT), "{text}");
    }

    #[test]
    fn written_arguments_differ_on_a_map_is_completed() {
        let allowed = map(&syn::parse_str(INT).unwrap());
        let text = analysed(taker(parse_quote! {
            *const __bindgen_marker_WrittenArgumentsDiffer<#allowed>
        }));
        assert!(text.contains("root :: std :: map <"), "{text}");
        assert!(!text.contains("__bindgen_marker_Specialization"), "{text}");
        assert!(!text.contains("WrittenArgumentsDiffer"), "{text}");
        let outside = map(&syn::parse_str(
            "__bindgen_marker_CppName<root::Outer_Inner, \"Outer::Inner\">",
        )
        .unwrap());
        let text = analysed(taker(parse_quote! {
            *const __bindgen_marker_WrittenArgumentsDiffer<#outside>
        }));
        assert!(
            text.contains("__bindgen_marker_WrittenArgumentsDiffer < root :: std :: map >"),
            "{text}"
        );
    }

    #[test]
    fn fields_are_written_back() {
        let text = analysed(parse_quote! {
            pub struct S { pub m: __bindgen_marker_Specialization<root::std::map, (
                __bindgen_marker_CppName<::std::os::raw::c_int, "int">,)> }
        });
        assert!(text.contains("pub m : root :: std :: map }"), "{text}");
    }

    /// A one-argument `std::<template><int>` tuple element.
    fn std_int_functor(template: &str, argument: &str) -> String {
        let (ty, spelling) = match argument {
            "int" => ("::std::os::raw::c_int", "int"),
            _ => ("::std::os::raw::c_void", "void"),
        };
        format!(
            "__bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::{template}, \
             (__bindgen_marker_CppName<{ty}, \"{spelling}\">,)>, \"std::{template}<{spelling}>\">"
        )
    }

    /// `template<int, int, ...>` with `functors` between the value and the
    /// allocator.
    fn int_map(template: &str, functors: &[String]) -> syn::Type {
        let allocator = "__bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::allocator, \
            (__bindgen_marker_CppName<__bindgen_marker_Specialization<root::std::pair, ( \
                __bindgen_marker_CppName<__bindgen_marker_Const<::std::os::raw::c_int>, \"const int\">, \
                __bindgen_marker_CppName<::std::os::raw::c_int, \"int\">,)>, \"std::pair<const int, int>\">,)>, \
            \"std::allocator<std::pair<const int, int>>\">";
        syn::parse_str(&format!(
            "__bindgen_marker_Specialization<root::std::{template}, ({INT}, {INT}, {}, {allocator},)>",
            functors.join(", ")
        ))
        .unwrap()
    }

    fn completed_map(template: &str, functors: &[String]) -> bool {
        let map = int_map(template, functors);
        let text = analysed(taker(parse_quote! { *const #map }));
        assert!(!text.contains("__bindgen_marker_Specialization"), "{text}");
        text.contains(&format!("root :: std :: {template} <"))
    }

    #[test]
    fn unordered_map_with_hash_and_equal_to_is_completed() {
        assert!(completed_map(
            "unordered_map",
            &[
                std_int_functor("hash", "int"),
                std_int_functor("equal_to", "int")
            ]
        ));
    }

    #[test]
    fn transparent_equal_to_is_completed() {
        assert!(completed_map(
            "unordered_map",
            &[
                std_int_functor("hash", "int"),
                std_int_functor("equal_to", "void")
            ]
        ));
    }

    /// `void` is allowed as `std::equal_to`'s argument in a
    /// `std::unordered_map`'s arguments alone, and never as `std::hash`'s.
    #[test]
    fn transparent_hash_and_equal_to_elsewhere_are_written_back() {
        for functors in [
            [
                std_int_functor("hash", "void"),
                std_int_functor("equal_to", "int"),
            ],
            [
                std_int_functor("hash", "void"),
                std_int_functor("equal_to", "void"),
            ],
        ] {
            assert!(!completed_map("unordered_map", &functors));
        }
        assert!(!completed_map(
            "map",
            &[std_int_functor("equal_to", "void")]
        ));
        assert!(completed_map("map", &[std_int_functor("less", "void")]));
    }

    /// `std::hash` and `std::equal_to` are allowed in a `std::unordered_map`'s
    /// arguments alone.
    #[test]
    fn hash_and_equal_to_outside_an_unordered_map_are_written_back() {
        assert!(!completed_map("map", &[std_int_functor("equal_to", "int")]));
        assert!(!completed_map("map", &[std_int_functor("hash", "int")]));
        assert!(completed_map("map", &[std_int_functor("less", "int")]));
    }
}
