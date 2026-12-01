// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Whether a bound `std::map` or `std::unordered_map` gets `get` and `iter`.
//!
//! Decided from the specialization's arguments when its concrete type is
//! made ([`lookup_arguments`]), and settled against the mapped class once
//! analysis is done ([`settle_map_lookups`], [`withhold_lookup_over_ignored`]).
//! Either way only `get` and `iter` are withheld: the map itself stays bound.

use indexmap::map::IndexMap as HashMap;
use syn::{parse_quote, GenericArgument, PathArguments, Type, TypePath};

use crate::conversion::{
    api::{Api, HolderSurface, MapContainer, MapLookup, MapLookupRefusal, MutableValue},
    apivec::ApiVec,
    parse::cpp_name_parts,
    ConvertErrorFromCpp,
};
use crate::types::QualifiedName;

use super::fun::FnPhase;

/// `std::string` as a completed specialization's argument spells it.
const STD_STRING: &str = "std::basic_string<char, std::char_traits<char>, std::allocator<char>>";

/// The integer kinds bindgen renders under `std::os::raw`.
const INTEGERS: &[&str] = &[
    "c_schar",
    "c_uchar",
    "c_short",
    "c_ushort",
    "c_int",
    "c_uint",
    "c_long",
    "c_ulong",
    "c_longlong",
    "c_ulonglong",
];

/// A key or mapped type `get` and `iter` are generated over, before
/// conversion.
#[derive(Debug, PartialEq)]
pub(crate) struct LookupArgument {
    /// What to convert for the bridge.
    pub(crate) ty: Type,
    /// The class it names, if it is one.
    pub(crate) class: Option<QualifiedName>,
    /// Its C++ spelling, for messages.
    pub(crate) cpp: String,
}

enum Kind {
    /// `bool` or an integer.
    Integral,
    Float,
    Character,
    Pointer,
    String,
    Container,
    Class(QualifiedName),
    Other,
}

/// What the argument `ty`, the `T` of a `__bindgen_marker_CppName<T,
/// "spelling">`, is.
fn kind(ty: &Type, spelling: &str) -> Kind {
    let typ = match ty {
        Type::Ptr(_) => return Kind::Pointer,
        Type::Path(typ) if typ.qself.is_none() => typ,
        _ => return Kind::Other,
    };
    let idents: Vec<String> = typ
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect();
    let idents: Vec<&str> = idents.iter().map(String::as_str).collect();
    match idents.as_slice() {
        ["bool"] => Kind::Integral,
        ["f32"] | ["f64"] => Kind::Float,
        ["std", "os", "raw", "c_char"] => Kind::Character,
        ["std", "os", "raw", builtin] if INTEGERS.contains(builtin) => Kind::Integral,
        ["root", "std", .., "basic_string"] if spelling == STD_STRING => Kind::String,
        ["root", "std", .., "vector"] => Kind::Container,
        ["root", "std", ..] => Kind::Other,
        ["root", _, ..] if typ.path.segments.iter().all(|s| s.arguments.is_empty()) => {
            Kind::Class(QualifiedName::from_type_path(typ))
        }
        _ => Kind::Other,
    }
}

/// What [`lookup_arguments`] found in a map specialization.
#[derive(Debug)]
pub(crate) struct MapArguments {
    pub(crate) key: LookupArgument,
    pub(crate) value: LookupArgument,
    /// Whether the comparator is `std::less<Key>`, or the hasher and key
    /// equality `std::hash<Key>` and `std::equal_to<Key>`, which only `get`
    /// needs.
    pub(crate) get_ok: Result<(), MapLookupRefusal>,
    /// Whether the key is `std::string`, which `get_str` needs.
    pub(crate) string_key: bool,
    /// How `index_mut` hands out the mapped value.
    pub(crate) value_mut: MutableValue,
}

/// The key and mapped type `get` and `iter` are generated over for the
/// completed `container` specialization `map`, or why neither is generated.
///
/// Keys are those whose `std::less` is the built-in `<` or
/// `std::string`'s `noexcept` comparison, and whose `std::hash` and
/// `std::equal_to` do not throw either, so `find` cannot throw; and `get`
/// only under those defaults.
pub(crate) fn lookup_arguments(
    map: &Type,
    container: MapContainer,
) -> Result<MapArguments, MapLookupRefusal> {
    let arguments = template_arguments(map);
    let (key, value, functors) = match (container, arguments.as_slice()) {
        (MapContainer::Ordered, [key, value, comparator, _allocator]) => {
            (key, value, vec![comparator])
        }
        (MapContainer::Unordered, [key, value, hasher, equality, _allocator]) => {
            (key, value, vec![hasher, equality])
        }
        _ => {
            return Err(MapLookupRefusal::OtherKey(
                quote::ToTokens::to_token_stream(map).to_string(),
            ))
        }
    };
    let (key, key_cpp) = cpp_name_parts(key).ok_or_else(|| unspelled(key))?;
    let (value, value_cpp) = cpp_name_parts(value).ok_or_else(|| unspelled(value))?;
    let functors = functors
        .into_iter()
        .map(|functor| cpp_name_parts(functor).ok_or_else(|| unspelled(functor)))
        .collect::<Result<Vec<_>, _>>()?;
    let string_key = matches!(kind(key, &key_cpp), Kind::String);
    let key = match kind(key, &key_cpp) {
        Kind::Integral => LookupArgument {
            ty: key.clone(),
            class: None,
            cpp: key_cpp,
        },
        Kind::String => string_argument(key_cpp),
        Kind::Float => return Err(MapLookupRefusal::FloatKey(key_cpp, container)),
        Kind::Character => return Err(MapLookupRefusal::CharacterKey(key_cpp)),
        Kind::Pointer => return Err(MapLookupRefusal::PointerKey(key_cpp)),
        Kind::Container => return Err(MapLookupRefusal::ContainerKey(key_cpp)),
        Kind::Class(_) => return Err(MapLookupRefusal::ClassOrEnumKey(key_cpp)),
        Kind::Other => return Err(MapLookupRefusal::OtherKey(key_cpp)),
    };
    // Only the kinds the match below accepts reach `index_mut`: a
    // cv-qualified mapped type is a `__bindgen_marker_Const` or
    // `__bindgen_marker_Volatile`, so `Kind::Other`, and refused there.
    let value_mut = match kind(value, &value_cpp) {
        Kind::Integral | Kind::Float => MutableValue::Plain,
        _ => MutableValue::Pinned,
    };
    let value = match kind(value, &value_cpp) {
        Kind::Integral | Kind::Float => LookupArgument {
            ty: value.clone(),
            class: None,
            cpp: value_cpp,
        },
        Kind::String => string_argument(value_cpp),
        Kind::Class(qn) => LookupArgument {
            ty: value.clone(),
            class: Some(qn),
            cpp: value_cpp,
        },
        Kind::Character => return Err(MapLookupRefusal::CharacterValue(value_cpp)),
        Kind::Pointer => return Err(MapLookupRefusal::PointerValue(value_cpp)),
        Kind::Container => return Err(MapLookupRefusal::ContainerValue(value_cpp)),
        Kind::Other => return Err(MapLookupRefusal::OtherValue(value_cpp)),
    };
    let get_ok = match functors.as_slice() {
        [(comparator, comparator_cpp)] => check_comparator(comparator, comparator_cpp, &key.cpp),
        [(hasher, hasher_cpp), (equality, equality_cpp)] => {
            check_default_functor(hasher, hasher_cpp, "hash", &key.cpp)
                .map_err(MapLookupRefusal::UserHasher)
                .and_then(|()| {
                    check_default_functor(equality, equality_cpp, "equal_to", &key.cpp)
                        .map_err(MapLookupRefusal::UserKeyEquality)
                })
        }
        _ => unreachable!("one functor per ordered map, two per unordered map"),
    };
    Ok(MapArguments {
        key,
        value,
        get_ok,
        string_key,
        value_mut,
    })
}

fn string_argument(cpp: String) -> LookupArgument {
    LookupArgument {
        ty: parse_quote! { root::std::string },
        class: None,
        cpp,
    }
}

fn unspelled(argument: &Type) -> MapLookupRefusal {
    MapLookupRefusal::OtherKey(quote::ToTokens::to_token_stream(argument).to_string())
}

/// Whether `comparator` is `std::less<Key>`. Its argument is compared by
/// spelling, which the specialization's completion checked against the
/// argument's type.
fn check_comparator(
    comparator: &Type,
    comparator_cpp: &str,
    key_cpp: &str,
) -> Result<(), MapLookupRefusal> {
    let refused = || MapLookupRefusal::UserComparator(comparator_cpp.to_string());
    let Type::Path(typ) = comparator else {
        return Err(refused());
    };
    let idents: Vec<String> = typ
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect();
    if typ.qself.is_some() || idents != ["root", "std", "less"] {
        return Err(refused());
    }
    let arguments = template_arguments(comparator);
    let [argument] = arguments.as_slice() else {
        return Err(refused());
    };
    let (argument, argument_cpp) = cpp_name_parts(argument).ok_or_else(refused)?;
    if argument_cpp == key_cpp {
        return Ok(());
    }
    match argument {
        Type::Path(TypePath { path, .. })
            if path.segments.last().is_some_and(|s| s.ident == "c_void") =>
        {
            Err(MapLookupRefusal::TransparentComparator)
        }
        _ => Err(refused()),
    }
}

/// Whether `functor` is `std::<template><Key>`, or else its spelling. Its
/// argument is compared by spelling, as [`check_comparator`]'s is.
fn check_default_functor(
    functor: &Type,
    functor_cpp: &str,
    template: &str,
    key_cpp: &str,
) -> Result<(), String> {
    let refused = || functor_cpp.to_string();
    let Type::Path(typ) = functor else {
        return Err(refused());
    };
    let idents: Vec<String> = typ
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect();
    if typ.qself.is_some() || idents != ["root", "std", template] {
        return Err(refused());
    }
    match template_arguments(functor).as_slice() {
        [argument] => match cpp_name_parts(argument) {
            Some((_, argument_cpp)) if argument_cpp == key_cpp => Ok(()),
            _ => Err(refused()),
        },
        _ => Err(refused()),
    }
}

/// The type arguments of the last segment of `ty`.
fn template_arguments(ty: &Type) -> Vec<&Type> {
    let Type::Path(typ) = ty else {
        return Vec::new();
    };
    match typ.path.segments.last().map(|s| &s.arguments) {
        Some(PathArguments::AngleBracketed(args)) => args
            .args
            .iter()
            .filter_map(|arg| match arg {
                GenericArgument::Type(ty) => Some(ty),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Withholds `get` and `iter` from every map whose mapped class did not come
/// through analysis as a class autocxx generates.
///
/// Run before ignored items' dependents are removed, so that a mapped class
/// which cannot be bound costs the map its `get` and `iter` and not the map
/// itself.
pub(crate) fn settle_map_lookups(mut apis: ApiVec<FnPhase>) -> ApiVec<FnPhase> {
    let classes: HashMap<QualifiedName, Option<MapLookupRefusal>> = apis
        .iter()
        .filter_map(|api| match api {
            Api::ConcreteType {
                holder_surface:
                    Some(HolderSurface::Map {
                        lookup:
                            MapLookup::Typed {
                                value_class: Some(class),
                                ..
                            },
                        ..
                    }),
                ..
            } => Some(class.clone()),
            _ => None,
        })
        .map(|class| {
            let refusal = refusal_for_class(&apis, &class);
            (class, refusal)
        })
        .collect();
    if classes.values().all(Option::is_none) {
        return apis;
    }
    apis = apis
        .into_iter()
        .map(|mut api| {
            if let Some(lookup) = map_lookup_mut(&mut api) {
                if let MapLookup::Typed {
                    value_class: Some(class),
                    ..
                } = lookup
                {
                    if let Some(Some(refusal)) = classes.get(class) {
                        *lookup = MapLookup::Withheld(refusal.clone());
                    }
                }
            }
            api
        })
        .collect();
    apis
}

/// Why `class`, a mapped class, cannot be named by `get` and `iter`, if it
/// cannot.
fn refusal_for_class(apis: &ApiVec<FnPhase>, class: &QualifiedName) -> Option<MapLookupRefusal> {
    let value = class.to_cpp_name();
    let why = match apis.iter().find(|api| api.name() == class) {
        Some(Api::Struct { .. }) => return None,
        Some(Api::Enum { .. }) => return Some(MapLookupRefusal::EnumValue(value)),
        Some(Api::IgnoredItem { err, .. }) => err.to_string(),
        Some(_) => "it is not a class autocxx generates".to_string(),
        None => "nothing declares it".to_string(),
    };
    Some(MapLookupRefusal::ValueNotGenerated { value, why })
}

/// Withholds `get` and `iter` from a map which depends on an item `ignored`
/// lists, which only its mapped class can be, rather than leave the map to be
/// ignored with it.
pub(crate) fn withhold_lookup_over_ignored(
    mut api: Api<FnPhase>,
    ignored: &HashMap<QualifiedName, ConvertErrorFromCpp>,
) -> Api<FnPhase> {
    if let Some(lookup) = map_lookup_mut(&mut api) {
        if let MapLookup::Typed {
            deps, value_class, ..
        } = lookup
        {
            if let Some((dep, err)) = deps
                .iter()
                .find_map(|dep| ignored.get(dep).map(|err| (dep, err)))
            {
                let value = value_class.as_ref().unwrap_or(dep).to_cpp_name();
                *lookup = MapLookup::Withheld(MapLookupRefusal::ValueNotGenerated {
                    value,
                    why: err.to_string(),
                });
            }
        }
    }
    api
}

fn map_lookup_mut(api: &mut Api<FnPhase>) -> Option<&mut MapLookup> {
    match api {
        Api::ConcreteType {
            holder_surface: Some(HolderSurface::Map { lookup, .. }),
            ..
        } => Some(lookup),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{lookup_arguments, LookupArgument};
    use crate::conversion::api::{
        InsertedValue, MapContainer, MapLookup, MapLookupRefusal, MutableValue,
    };
    use crate::types::QualifiedName;
    use autocxx_parser::UnsafePolicy;
    use syn::{parse_quote, Type};

    fn int() -> Type {
        parse_quote! { __bindgen_marker_CppName<::std::os::raw::c_int, "int"> }
    }

    fn string() -> Type {
        parse_quote! {
            __bindgen_marker_CppName<root::std::basic_string<
                __bindgen_marker_CppName<::std::os::raw::c_char, "char">,
                __bindgen_marker_CppName<root::std::char_traits<__bindgen_marker_CppName<::std::os::raw::c_char, "char">>, "std::char_traits<char>">,
                __bindgen_marker_CppName<root::std::allocator<__bindgen_marker_CppName<::std::os::raw::c_char, "char">>, "std::allocator<char>">,
            >, "std::basic_string<char, std::char_traits<char>, std::allocator<char>>">
        }
    }

    fn less(of: &Type) -> Type {
        let spelling = format!("std::less<{}>", spelling(of));
        parse_quote! { __bindgen_marker_CppName<root::std::less<#of>, #spelling> }
    }

    fn spelling(ty: &Type) -> String {
        super::cpp_name_parts(ty).unwrap().1
    }

    /// `std::map<K, V, C>`, with an allocator nothing reads.
    fn map(key: &Type, value: &Type, comparator: &Type) -> Type {
        parse_quote! {
            root::std::map<#key, #value, #comparator,
                __bindgen_marker_CppName<root::std::allocator<::std::os::raw::c_int>, "std::allocator<int>">>
        }
    }

    fn lookup(
        key: Type,
        value: Type,
    ) -> Result<(LookupArgument, LookupArgument), MapLookupRefusal> {
        let comparator = less(&key);
        let arguments = lookup_arguments(&map(&key, &value, &comparator), MapContainer::Ordered)?;
        assert!(arguments.get_ok.is_ok());
        Ok((arguments.key, arguments.value))
    }

    fn refusal(key: Type, value: Type) -> String {
        lookup(key, value).unwrap_err().to_string()
    }

    #[test]
    fn integral_and_string_keys_with_scalar_string_and_class_values() {
        let (key, value) = lookup(int(), int()).unwrap();
        assert_eq!(key.ty, parse_quote! { ::std::os::raw::c_int });
        assert_eq!(value.class, None);
        let (key, value) = lookup(
            string(),
            parse_quote! { __bindgen_marker_CppName<root::ns::V, "ns::V"> },
        )
        .unwrap();
        assert_eq!(key.ty, parse_quote! { root::std::string });
        assert_eq!(value.class.unwrap().to_cpp_name(), "ns::V");
        let (key, value) = lookup(
            parse_quote! { __bindgen_marker_CppName<bool, "bool"> },
            parse_quote! { __bindgen_marker_CppName<f64, "double"> },
        )
        .unwrap();
        assert_eq!(key.ty, parse_quote! { bool });
        assert_eq!(value.ty, parse_quote! { f64 });
        assert!(lookup(int(), string()).is_ok());
    }

    /// `get_str` is for a `std::string` key alone.
    #[test]
    fn only_a_string_key_is_a_string_key() {
        let string_key = |key: Type| {
            let comparator = less(&key);
            lookup_arguments(&map(&key, &int(), &comparator), MapContainer::Ordered)
                .unwrap()
                .string_key
        };
        assert!(string_key(string()));
        assert!(!string_key(int()));
        assert!(!string_key(
            parse_quote! { __bindgen_marker_CppName<bool, "bool"> }
        ));
    }

    #[test]
    fn keys_outside_the_list_are_refused() {
        for (key, why) in [
            (
                parse_quote! { __bindgen_marker_CppName<f32, "float"> },
                "`float` is floating-point",
            ),
            (
                parse_quote! { __bindgen_marker_CppName<*mut ::std::os::raw::c_int, "int*"> },
                "`int*` is a pointer",
            ),
            (
                parse_quote! { __bindgen_marker_CppName<::std::os::raw::c_char, "char"> },
                "`char` is a character type",
            ),
            (
                parse_quote! { __bindgen_marker_CppName<root::Colour, "Colour"> },
                "`Colour` is a class or enumeration",
            ),
            (
                parse_quote! { __bindgen_marker_CppName<root::std::vector<::std::os::raw::c_int>, "std::vector<int>"> },
                "`std::vector<int>` is a container",
            ),
        ] {
            let text = refusal(key, int());
            assert!(text.contains(why), "{text}");
        }
    }

    /// The comparator refuses `get` alone: the arguments still come back.
    fn comparator_refusal(comparator: &Type) -> MapLookupRefusal {
        let arguments =
            lookup_arguments(&map(&int(), &int(), comparator), MapContainer::Ordered).unwrap();
        assert_eq!(arguments.key.ty, parse_quote! { ::std::os::raw::c_int });
        arguments.get_ok.unwrap_err()
    }

    #[test]
    fn comparators_other_than_less_of_the_key_are_refused() {
        let transparent: Type = parse_quote! {
            __bindgen_marker_CppName<root::std::less<__bindgen_marker_CppName<::std::os::raw::c_void, "void">>, "std::less<void>">
        };
        assert!(matches!(
            comparator_refusal(&transparent),
            MapLookupRefusal::TransparentComparator
        ));
        let user: Type = parse_quote! { __bindgen_marker_CppName<root::ByDesc, "ByDesc"> };
        assert!(matches!(
            comparator_refusal(&user),
            MapLookupRefusal::UserComparator(c) if c == "ByDesc"
        ));
        let other_less =
            less(&parse_quote! { __bindgen_marker_CppName<::std::os::raw::c_long, "long"> });
        assert!(matches!(
            comparator_refusal(&other_less),
            MapLookupRefusal::UserComparator(_)
        ));
    }

    #[test]
    fn a_refused_value_is_reported_before_the_comparator() {
        let user: Type = parse_quote! { __bindgen_marker_CppName<root::ByDesc, "ByDesc"> };
        let char_value: Type =
            parse_quote! { __bindgen_marker_CppName<::std::os::raw::c_char, "char"> };
        assert!(matches!(
            lookup_arguments(&map(&int(), &char_value, &user), MapContainer::Ordered),
            Err(MapLookupRefusal::CharacterValue(_))
        ));
    }

    #[test]
    fn values_outside_the_list_are_refused() {
        for (value, why) in [
            (
                parse_quote! { __bindgen_marker_CppName<*const root::V, "const V*"> },
                "`const V*` is a pointer",
            ),
            (
                parse_quote! { __bindgen_marker_CppName<::std::os::raw::c_char, "char"> },
                "`char` is a character type",
            ),
            (
                parse_quote! { __bindgen_marker_CppName<root::std::vector<::std::os::raw::c_int>, "std::vector<int>"> },
                "`std::vector<int>` is a container",
            ),
            (
                parse_quote! { __bindgen_marker_CppName<root::std::pair<::std::os::raw::c_int>, "std::pair<int, int>"> },
                "`std::pair<int, int>` is not supported",
            ),
        ] {
            let text = refusal(int(), value);
            assert!(text.contains(why), "{text}");
        }
    }

    fn value_mut(value: Type) -> MutableValue {
        let key = int();
        let comparator = less(&key);
        lookup_arguments(&map(&key, &value, &comparator), MapContainer::Ordered)
            .unwrap()
            .value_mut
    }

    #[test]
    fn plain_values_are_plain_and_string_and_class_values_pinned() {
        assert_eq!(value_mut(int()), MutableValue::Plain);
        assert_eq!(
            value_mut(parse_quote! { __bindgen_marker_CppName<bool, "bool"> }),
            MutableValue::Plain
        );
        assert_eq!(
            value_mut(parse_quote! { __bindgen_marker_CppName<f64, "double"> }),
            MutableValue::Plain
        );
        assert_eq!(value_mut(string()), MutableValue::Pinned);
        assert_eq!(
            value_mut(parse_quote! { __bindgen_marker_CppName<root::ns::V, "ns::V"> }),
            MutableValue::Pinned
        );
    }

    /// `index_mut` never sees a const mapped type: it is refused with `get`.
    #[test]
    fn a_const_value_is_refused() {
        for value in [
            parse_quote! {
                __bindgen_marker_CppName<__bindgen_marker_Const<::std::os::raw::c_int>, "const int">
            },
            parse_quote! {
                __bindgen_marker_CppName<__bindgen_marker_Const<root::ns::V>, "const ns::V">
            },
        ] {
            assert!(matches!(
                lookup(int(), value),
                Err(MapLookupRefusal::OtherValue(_))
            ));
        }
    }

    #[test]
    fn index_mut_follows_get() {
        let typed = |get_withheld| MapLookup::Typed {
            key: Box::new(parse_quote! { ::std::os::raw::c_int }),
            value: Box::new(parse_quote! { root::std::string }),
            value_class: None,
            deps: Default::default(),
            get_withheld,
            string_key: false,
            value_mut: MutableValue::Pinned,
        };
        let safe = UnsafePolicy::AllFunctionsSafe;
        assert!(matches!(
            typed(None).index_mut(&safe),
            Ok((_, _, MutableValue::Pinned))
        ));
        assert!(matches!(
            typed(Some(MapLookupRefusal::TransparentComparator)).index_mut(&safe),
            Err(MapLookupRefusal::TransparentComparator)
        ));
        assert!(matches!(
            typed(None).index_mut(&UnsafePolicy::ReferencesWrappedAllFunctionsSafe),
            Err(MapLookupRefusal::WrappedReferences)
        ));
        assert!(matches!(
            MapLookup::Withheld(MapLookupRefusal::TransparentComparator).index_mut(&safe),
            Err(MapLookupRefusal::TransparentComparator)
        ));
    }

    /// The lookup `lookup_arguments` and type conversion make of `key` and
    /// `value`, with the mapped class `value_class`.
    fn typed(key: Type, value: Type, value_class: Option<&str>) -> MapLookup {
        let comparator = less(&key);
        let arguments =
            lookup_arguments(&map(&key, &value, &comparator), MapContainer::Ordered).unwrap();
        MapLookup::Typed {
            key: Box::new(crate::minisyn::Type(arguments.key.ty)),
            value: Box::new(crate::minisyn::Type(arguments.value.ty)),
            value_class: value_class.map(QualifiedName::new_from_cpp_name),
            deps: Default::default(),
            get_withheld: arguments.get_ok.err(),
            string_key: arguments.string_key,
            value_mut: arguments.value_mut,
        }
    }

    fn insertion(lookup: &MapLookup) -> Result<InsertedValue, MapLookupRefusal> {
        lookup
            .insertion(&UnsafePolicy::AllFunctionsSafe, MapContainer::Ordered)
            .map(|(_, _, form)| form)
    }

    #[test]
    fn scalar_values_are_inserted_by_value_and_strings_by_reference() {
        for (key, value) in [
            (int(), int()),
            (
                parse_quote! { __bindgen_marker_CppName<bool, "bool"> },
                parse_quote! { __bindgen_marker_CppName<f64, "double"> },
            ),
            (
                string(),
                parse_quote! { __bindgen_marker_CppName<f32, "float"> },
            ),
        ] {
            assert_eq!(
                insertion(&typed(key, value, None)).unwrap(),
                InsertedValue::ByValue
            );
        }
        assert_eq!(
            insertion(&typed(int(), string(), None)).unwrap(),
            InsertedValue::ByReference
        );
        assert_eq!(
            insertion(&typed(string(), string(), None)).unwrap(),
            InsertedValue::ByReference
        );
    }

    #[test]
    fn a_class_value_is_not_inserted() {
        let lookup = typed(
            int(),
            parse_quote! { __bindgen_marker_CppName<root::ns::V, "ns::V"> },
            Some("ns::V"),
        );
        assert!(lookup.index_mut(&UnsafePolicy::AllFunctionsSafe).is_ok());
        let refusal = insertion(&lookup).unwrap_err();
        assert!(matches!(&refusal, MapLookupRefusal::ClassValueInsertion(v) if v == "ns::V"));
        let text = refusal.to_string();
        assert!(
            text.contains("the mapped type `ns::V` is a class"),
            "{text}"
        );
        assert!(
            text.contains("try_insert, insert_or_assign and erase"),
            "{text}"
        );
    }

    #[test]
    fn insertion_follows_get() {
        let comparator: Type = parse_quote! { __bindgen_marker_CppName<root::ByDesc, "ByDesc"> };
        let arguments =
            lookup_arguments(&map(&int(), &int(), &comparator), MapContainer::Ordered).unwrap();
        let withheld = MapLookup::Typed {
            key: Box::new(crate::minisyn::Type(arguments.key.ty)),
            value: Box::new(crate::minisyn::Type(arguments.value.ty)),
            value_class: None,
            deps: Default::default(),
            get_withheld: arguments.get_ok.err(),
            string_key: false,
            value_mut: arguments.value_mut,
        };
        assert!(matches!(
            insertion(&withheld),
            Err(MapLookupRefusal::UserComparator(_))
        ));
        assert!(matches!(
            typed(int(), int(), None).insertion(
                &UnsafePolicy::ReferencesWrappedAllFunctionsSafe,
                MapContainer::Ordered
            ),
            Err(MapLookupRefusal::WrappedReferences)
        ));
        assert!(matches!(
            insertion(&MapLookup::Withheld(MapLookupRefusal::FloatKey(
                "float".to_string(),
                MapContainer::Ordered
            ))),
            Err(MapLookupRefusal::FloatKey(..))
        ));
    }

    fn std_functor(template: &str, of: &Type) -> Type {
        let spelling = format!("std::{template}<{}>", spelling(of));
        let template = quote::format_ident!("{}", template);
        parse_quote! { __bindgen_marker_CppName<root::std::#template<#of>, #spelling> }
    }

    /// `std::unordered_map<K, V, H, E>`, with an allocator nothing reads.
    fn unordered(key: &Type, value: &Type, hasher: &Type, equality: &Type) -> Type {
        parse_quote! {
            root::std::unordered_map<#key, #value, #hasher, #equality,
                __bindgen_marker_CppName<root::std::allocator<::std::os::raw::c_int>, "std::allocator<int>">>
        }
    }

    fn unordered_arguments(
        key: &Type,
        hasher: &Type,
        equality: &Type,
    ) -> Result<super::MapArguments, MapLookupRefusal> {
        lookup_arguments(
            &unordered(key, &int(), hasher, equality),
            MapContainer::Unordered,
        )
    }

    #[test]
    fn unordered_map_with_default_hash_and_equality_gets_get() {
        for key in [int(), string()] {
            let arguments = unordered_arguments(
                &key,
                &std_functor("hash", &key),
                &std_functor("equal_to", &key),
            )
            .unwrap();
            assert!(arguments.get_ok.is_ok());
        }
        let arguments = unordered_arguments(
            &string(),
            &std_functor("hash", &string()),
            &std_functor("equal_to", &string()),
        )
        .unwrap();
        assert!(arguments.string_key);
        assert_eq!(arguments.key.ty, parse_quote! { root::std::string });
    }

    #[test]
    fn unordered_map_with_other_hash_or_equality_withholds_get_alone() {
        let user: Type = parse_quote! { __bindgen_marker_CppName<root::H, "H"> };
        let long: Type = parse_quote! { __bindgen_marker_CppName<::std::os::raw::c_long, "long"> };
        let key = int();
        let default_equality = std_functor("equal_to", &key);
        let default_hash = std_functor("hash", &key);
        for (hasher, equality, expected) in [
            (
                &user,
                &default_equality,
                "the hasher `H` is not std::hash<Key>",
            ),
            (
                &std_functor("hash", &long),
                &default_equality,
                "the hasher `std::hash<long>` is not std::hash<Key>",
            ),
            (
                &default_hash,
                &user,
                "the key equality `H` is not std::equal_to<Key>",
            ),
            (
                &default_hash,
                &std_functor("equal_to", &long),
                "the key equality `std::equal_to<long>` is not std::equal_to<Key>",
            ),
            (
                &default_equality,
                &default_hash,
                "the hasher `std::equal_to<int>`",
            ),
        ] {
            let arguments = unordered_arguments(&key, hasher, equality).unwrap();
            assert_eq!(arguments.key.ty, parse_quote! { ::std::os::raw::c_int });
            let text = arguments.get_ok.unwrap_err().to_string();
            assert!(text.starts_with(expected), "{text}");
        }
        let both = unordered_arguments(&key, &user, &user).unwrap();
        assert!(matches!(both.get_ok, Err(MapLookupRefusal::UserHasher(_))));
    }

    #[test]
    fn unordered_map_float_key_says_why_for_hashing() {
        let float: Type = parse_quote! { __bindgen_marker_CppName<f32, "float"> };
        let text = unordered_arguments(
            &float,
            &std_functor("hash", &float),
            &std_functor("equal_to", &float),
        )
        .unwrap_err()
        .to_string();
        assert!(text.ends_with("(NaN is not equal to itself)"), "{text}");
        let text = refusal(float, int());
        assert!(
            text.ends_with("(NaN does not order under std::less)"),
            "{text}"
        );
    }

    #[test]
    fn argument_count_follows_the_container() {
        let key = int();
        let four = map(&key, &int(), &less(&key));
        assert!(matches!(
            lookup_arguments(&four, MapContainer::Unordered),
            Err(MapLookupRefusal::OtherKey(_))
        ));
        let five = unordered(
            &key,
            &int(),
            &std_functor("hash", &key),
            &std_functor("equal_to", &key),
        );
        assert!(matches!(
            lookup_arguments(&five, MapContainer::Ordered),
            Err(MapLookupRefusal::OtherKey(_))
        ));
    }

    #[test]
    fn unordered_map_insertion_is_withheld() {
        let lookup = typed(int(), int(), None);
        assert!(matches!(
            lookup.insertion(&UnsafePolicy::AllFunctionsSafe, MapContainer::Unordered),
            Err(MapLookupRefusal::UnorderedInsertion)
        ));
        assert!(lookup.index_mut(&UnsafePolicy::AllFunctionsSafe).is_ok());
    }
}
