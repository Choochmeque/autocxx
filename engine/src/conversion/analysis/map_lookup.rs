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
//! made ([`lookup_arguments`]), and settled against the key's enum and the
//! mapped class once analysis is done ([`settle_map_lookups`],
//! [`withhold_lookup_over_ignored`]).
//! Either way only `get` and `iter` are withheld: the map itself stays bound.
//! `new` is decided apart from them ([`construction`]), and settled with them,
//! as is whether a class mapped value is moved in ([`mapped_class`]).

use crate::conversion::CppName;
use autocxx_parser::IncludeCppConfig;
use indexmap::map::IndexMap as HashMap;
use indexmap::set::IndexSet as HashSet;
use syn::{parse_quote, Type};

use crate::conversion::{
    api::{
        Api, CopiedEnum, DestroyedFunctor, EnumConstruction, EnumDefinition, EnumRepr, EnumShape,
        FunctorRefusal, HolderSurface, ImportedDefinition, MapConstruction, MapConstructionChecks,
        MapContainer, MapLookup, MapLookupRefusal, MapNewRefusal, MappedClass, MutableValue,
        TypeKind, UncopyableNewtype,
    },
    apivec::ApiVec,
    parse::cpp_name_parts,
    std_containers::{is_std_string, is_void, std_arguments, template_arguments, C_INTEGERS},
    std_kinds::StdKind,
    type_helpers::{is_volatile_qualified, unwrap_const},
    ConvertErrorFromCpp,
};
use crate::parse_callbacks::{FunctorSpecialization, ParseCallbackResults};
use crate::types::QualifiedName;
use crate::vendored_bindgen::callbacks::{ComparisonOperator, StandardFunctor};

use super::cv_policy::{self, CvPosition, CvRefusal, CvShape, Decision, Object, Template};
use super::fun::{FnPhase, PodAndDepAnalysis};

/// A key or mapped type `get` and `iter` are generated over, before
/// conversion.
#[derive(Debug, PartialEq, Eq)]
pub struct LookupArgument {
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
    /// A completed map specialization.
    Map(MapContainer),
    Class(QualifiedName),
    Other,
}

/// What the argument `ty`, the `T` of a `__bindgen_marker_CppName<T,
/// "spelling">`, is.
///
/// Kept apart from the container table's `key_kind`, which reads converted
/// types and knows no enums, classes or maps.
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
        ["f32" | "f64"] => Kind::Float,
        ["std", "os", "raw", "c_char"] => Kind::Character,
        ["std", "os", "raw", builtin] if C_INTEGERS.contains(builtin) => Kind::Integral,
        ["root", "std", .., "basic_string"] if is_std_string(ty, spelling) => Kind::String,
        ["root", "std", ..]
            if StdKind::within_std(&QualifiedName::from_type_path(typ))
                == Some(StdKind::Vector) =>
        {
            Kind::Container
        }
        ["root", "std", ..] if !template_arguments(ty).is_empty() => {
            MapContainer::of(&QualifiedName::from_type_path(typ)).map_or(Kind::Other, Kind::Map)
        }
        ["root", "std", ..] => Kind::Other,
        ["root", _, ..] if typ.path.segments.iter().all(|s| s.arguments.is_empty()) => {
            Kind::Class(QualifiedName::from_type_path(typ))
        }
        _ => Kind::Other,
    }
}

/// What [`lookup_arguments`] found in a map specialization.
#[derive(Debug)]
pub struct MapArguments {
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
    /// Whether the mapped type is a map's specialization.
    pub(crate) value_is_map: bool,
    /// The allocator's spelling, where it is not `std::allocator` of the
    /// map's value type.
    pub(crate) user_allocator: Option<String>,
}

/// The key and mapped type `get` and `iter` are generated over for the
/// completed `container` specialization `map`, or why neither is generated.
///
/// Keys are those whose `std::less` is the built-in `<` or
/// `std::string`'s `noexcept` comparison, and whose `std::hash` and
/// `std::equal_to` do not throw either, so `find` cannot throw; and `get`
/// only under those defaults.
pub fn lookup_arguments(
    map: &Type,
    container: MapContainer,
) -> Result<MapArguments, MapLookupRefusal> {
    let SpelledArguments {
        key: (key, key_cpp),
        value: (value, value_cpp),
        functors,
        allocator,
    } = spelled_arguments(map, container)?;
    let user_allocator = (!is_value_type_allocator(&allocator, (key, &key_cpp), &value_cpp))
        .then(|| allocator.1.clone());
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
        Kind::Container | Kind::Map(_) => return Err(MapLookupRefusal::ContainerKey(key_cpp)),
        // Read as an enum: [`key_class`] has `settle_map_lookups` refuse any
        // other class.
        Kind::Class(qn) => LookupArgument {
            ty: key.clone(),
            class: Some(qn),
            cpp: key_cpp,
        },
        Kind::Other => return Err(MapLookupRefusal::OtherKey(key_cpp)),
    };
    // Only the kinds the match below accepts reach `index_mut`: a
    // cv-qualified mapped type is a `__bindgen_marker_Const` or
    // `__bindgen_marker_Volatile`, which the table refuses here as the
    // `Kind::Other` it would be below.
    let mapped = CvShape::new(
        matches!(value, Type::Path(typ) if unwrap_const(typ).is_some()),
        is_volatile_qualified(value),
        Object::Any,
    );
    if cv_policy::decide(CvPosition::TemplateArgument(Template::MapMapped), mapped)
        == Decision::Refuse(CvRefusal::QualifiedMappedType)
    {
        return Err(MapLookupRefusal::OtherValue(value_cpp));
    }
    let value_mut = match kind(value, &value_cpp) {
        Kind::Integral | Kind::Float => MutableValue::Plain,
        _ => MutableValue::Pinned,
    };
    let value_is_map = matches!(kind(value, &value_cpp), Kind::Map(_));
    let value = match kind(value, &value_cpp) {
        Kind::Integral | Kind::Float => LookupArgument {
            ty: value.clone(),
            class: None,
            cpp: value_cpp,
        },
        Kind::String => string_argument(value_cpp),
        Kind::Map(_) => LookupArgument {
            ty: value.clone(),
            class: None,
            cpp: value_cpp,
        },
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
                    check_default_functor(equality, equality_cpp, "equal_to", &key.cpp).map_err(
                        |spelling| {
                            if is_transparent(equality, "equal_to") {
                                MapLookupRefusal::TransparentKeyEquality
                            } else {
                                MapLookupRefusal::UserKeyEquality(spelling)
                            }
                        },
                    )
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
        value_is_map,
        user_allocator,
    })
}

/// Whether `allocator` is `std::allocator<std::pair<const Key, T>>` of the
/// map whose key is `key` and whose mapped type is spelled `value_cpp`: the
/// only allocator whose node allocation, construction and destruction run no
/// code of the header's.
fn is_value_type_allocator(
    (allocator, _): &(&Type, String),
    (key, key_cpp): (&Type, &str),
    value_cpp: &str,
) -> bool {
    let Some(arguments) = std_arguments(allocator, "allocator") else {
        return false;
    };
    let [pair] = arguments.as_slice() else {
        return false;
    };
    let Some((pair, _)) = cpp_name_parts(pair) else {
        return false;
    };
    let Some(members) = std_arguments(pair, "pair") else {
        return false;
    };
    let [first, second] = members.as_slice() else {
        return false;
    };
    // Spelled as the specialization's completion spells a const type.
    let const_key = match key {
        Type::Ptr(_) => format!("{key_cpp} const"),
        _ => format!("const {key_cpp}"),
    };
    cpp_name_parts(first).is_some_and(|(_, spelling)| spelling == const_key)
        && cpp_name_parts(second).is_some_and(|(_, spelling)| spelling == value_cpp)
}

/// A map specialization's key, mapped type, functors and allocator, each with
/// its C++ spelling.
struct SpelledArguments<'a> {
    key: (&'a Type, String),
    value: (&'a Type, String),
    functors: Vec<(&'a Type, String)>,
    allocator: (&'a Type, String),
}

fn spelled_arguments(
    map: &Type,
    container: MapContainer,
) -> Result<SpelledArguments<'_>, MapLookupRefusal> {
    let arguments = template_arguments(map);
    let (key, value, functors, allocator) = match (container, arguments.as_slice()) {
        (MapContainer::Ordered, [key, value, comparator, allocator]) => {
            (*key, *value, vec![*comparator], *allocator)
        }
        (MapContainer::Unordered, [key, value, hasher, equality, allocator]) => {
            (*key, *value, vec![*hasher, *equality], *allocator)
        }
        _ => {
            return Err(MapLookupRefusal::OtherKey(
                quote::ToTokens::to_token_stream(map).to_string(),
            ))
        }
    };
    let key = cpp_name_parts(key).ok_or_else(|| unspelled(key))?;
    let value = cpp_name_parts(value).ok_or_else(|| unspelled(value))?;
    let functors = functors
        .into_iter()
        .map(|functor| cpp_name_parts(functor).ok_or_else(|| unspelled(functor)))
        .collect::<Result<Vec<_>, _>>()?;
    let allocator = cpp_name_parts(allocator).ok_or_else(|| unspelled(allocator))?;
    Ok(SpelledArguments {
        key,
        value,
        functors,
        allocator,
    })
}

/// The class or enum keying the `container` specialization `map`, and its
/// C++ spelling, where [`lookup_arguments`] read it as an enum; whether it is
/// one is left to `settle_map_lookups`.
pub fn key_class(map: &Type, container: MapContainer) -> Option<(QualifiedName, String)> {
    let (key, key_cpp) = spelled_arguments(map, container).ok()?.key;
    match kind(key, &key_cpp) {
        Kind::Class(class) => Some((class, key_cpp)),
        _ => None,
    }
}

/// Whether the completed `container` specialization `map` gets `new`, as far
/// as its arguments tell: every argument but the key and mapped type is the
/// standard library's, so default construction allocates and runs no code of
/// the header's, and C++ can destroy the key and mapped type, which dropping
/// the map does. The classes among them are left to [`settle_construction`].
pub fn construction(map: &Type, container: MapContainer) -> MapConstruction {
    match construction_checks(map, container) {
        Ok(checks) if checks == MapConstructionChecks::default() => MapConstruction::Generated,
        Ok(checks) => MapConstruction::Unsettled(Box::new(checks)),
        Err(refusal) => MapConstruction::Refused(refusal),
    }
}

fn construction_checks(
    map: &Type,
    container: MapContainer,
) -> Result<MapConstructionChecks, MapNewRefusal> {
    let arguments = spelled_map_arguments(map)?;
    let functor = |role: &'static str, (_, spelling): &(&Type, String)| MapNewRefusal::Functor {
        role,
        spelling: spelling.clone(),
    };
    let allocator = match (container, arguments.as_slice()) {
        (MapContainer::Ordered, [key, _, comparator, allocator]) => {
            if !is_std_functor(comparator.0, "less", &key.1) {
                return Err(functor("comparator", comparator));
            }
            allocator
        }
        (MapContainer::Unordered, [key, _, hasher, equality, allocator]) => {
            if check_default_functor(hasher.0, &hasher.1, "hash", &key.1).is_err() {
                return Err(functor("hasher", hasher));
            }
            if !is_std_functor(equality.0, "equal_to", &key.1) {
                return Err(functor("key equality", equality));
            }
            allocator
        }
        _ => return Err(unreadable(map)),
    };
    // Any `std::allocator` passes, unlike the container table's
    // `check_allocator`, which also reads its argument and withholds only
    // the mutators.
    if std_arguments(allocator.0, "allocator").is_none() {
        return Err(functor("allocator", allocator));
    }
    let mut checks = MapConstructionChecks::default();
    if let (MapContainer::Ordered, [key, _, _, _]) = (container, arguments.as_slice()) {
        if let Kind::Class(class) = kind(key.0, &key.1) {
            checks.ordered = Some(Box::new((class, key.1.clone())));
        }
    }
    if let (MapContainer::Unordered, [key, _, hasher, _, _]) = (container, arguments.as_slice()) {
        match hashed_argument(key) {
            Ok(Some(class)) => checks.hashed.push((class, key.1.clone())),
            Ok(None) => {}
            Err(()) => {
                return Err(MapNewRefusal::KeyHash {
                    hasher: hasher.1.clone(),
                    key: key.1.clone(),
                })
            }
        }
    }
    destruction_checks(map, container, &arguments, &mut checks)?;
    Ok(checks)
}

/// What `std::hash<argument>` needs: nothing for a type the standard library
/// hashes, the class or enum to be an enum, or else it is disabled.
fn hashed_argument((ty, spelling): &(&Type, String)) -> Result<Option<QualifiedName>, ()> {
    match kind(ty, spelling) {
        Kind::Integral | Kind::Float | Kind::Character | Kind::Pointer | Kind::String => Ok(None),
        Kind::Class(class) => Ok(Some(class)),
        Kind::Container | Kind::Map(_) | Kind::Other => Err(()),
    }
}

fn unreadable(map: &Type) -> MapNewRefusal {
    MapNewRefusal::Unreadable(quote::ToTokens::to_token_stream(map).to_string())
}

/// Every template argument of the map specialization `map`, with its C++
/// spelling.
fn spelled_map_arguments(map: &Type) -> Result<Vec<(&Type, String)>, MapNewRefusal> {
    template_arguments(map)
        .into_iter()
        .map(|argument| cpp_name_parts(argument).ok_or_else(|| unreadable(map)))
        .collect()
}

/// Adds to `checks` the classes destroying the key and mapped type of the
/// `container` specialization `map`, whose arguments are `arguments`,
/// destroys.
fn destruction_checks(
    map: &Type,
    container: MapContainer,
    arguments: &[(&Type, String)],
    checks: &mut MapConstructionChecks,
) -> Result<(), MapNewRefusal> {
    let ((MapContainer::Ordered, [key, value, _, _])
    | (MapContainer::Unordered, [key, value, _, _, _])) = (container, arguments)
    else {
        return Err(unreadable(map));
    };
    for (ty, spelling) in [key, value] {
        destroyed_classes(ty, spelling, checks)?;
    }
    Ok(())
}

/// Adds to `checks` what destroying the held `container` specialization
/// `map`, spelled `spelling`, waits on beyond its key and mapped type: every
/// functor and allocator is destroyed with it. A class is left to analysis;
/// `std::hash` must be enabled, as a map over a disabled specialization does
/// not compile; any other specialization is refused, as autocxx cannot tell
/// whether C++ can destroy it.
fn held_map_checks(
    map: &Type,
    spelling: &str,
    container: MapContainer,
    arguments: &[(&Type, String)],
    checks: &mut MapConstructionChecks,
) -> Result<(), MapNewRefusal> {
    let functors: Vec<(&'static str, &(&Type, String))> = match (container, arguments) {
        (MapContainer::Ordered, [_, _, comparator, allocator]) => {
            vec![("comparator", comparator), ("allocator", allocator)]
        }
        (MapContainer::Unordered, [_, _, hasher, equality, allocator]) => vec![
            ("hasher", hasher),
            ("key equality", equality),
            ("allocator", allocator),
        ],
        _ => return Err(unreadable(map)),
    };
    for (role, (ty, ty_spelling)) in functors {
        let refused = |why: &str| {
            MapNewRefusal::UndestroyableFunctor(Box::new(FunctorRefusal {
                map: spelling.to_string(),
                role,
                ty: ty_spelling.clone(),
                why: why.to_string(),
            }))
        };
        match kind(ty, ty_spelling) {
            Kind::Class(class) => {
                let functor = DestroyedFunctor {
                    class,
                    map: spelling.to_string(),
                    role,
                    ty: ty_spelling.clone(),
                };
                if !checks.functors.contains(&functor) {
                    checks.functors.push(functor);
                }
            }
            _ if std_arguments(ty, "hash").is_some() => {
                let hashed = match template_arguments(ty).as_slice() {
                    [argument] => cpp_name_parts(argument),
                    _ => None,
                }
                .ok_or_else(|| refused("its argument cannot be read"))?;
                match hashed_argument(&hashed) {
                    Ok(Some(class)) => {
                        if !checks.inner_hashed.contains(&class) {
                            checks.inner_hashed.push(class);
                        }
                    }
                    Ok(None) => {}
                    Err(()) => {
                        return Err(MapNewRefusal::InnerKeyHash {
                            hasher: ty_spelling.clone(),
                            key: hashed.1,
                        })
                    }
                }
            }
            // Any other standard functor or `std::allocator`, which C++ can
            // destroy whatever it is specialized over.
            _ if matches!(
                StdKind::of_type(ty),
                Some(StdKind::Functor(_) | StdKind::Allocator)
            ) => {}
            _ => {
                return Err(refused(
                    "it is neither a class autocxx generates nor std::less, std::hash, std::equal_to or std::allocator",
                ))
            }
        }
    }
    destruction_checks(map, container, arguments, checks)
}

/// Adds to `checks` the classes C++ has to destroy to destroy a `ty`, and
/// for a map what [`destruction_checks`] asks of it, or says why autocxx
/// cannot tell whether it can.
///
/// Kept apart from the container table's `part_destruction`, which walks
/// converted parts through the facts analysis keeps for each container.
fn destroyed_classes(
    ty: &Type,
    spelling: &str,
    checks: &mut MapConstructionChecks,
) -> Result<(), MapNewRefusal> {
    let classes = &mut checks.destroyed;
    let undestroyable = |why: &str| MapNewRefusal::Undestroyable {
        ty: spelling.to_string(),
        why: why.to_string(),
    };
    match kind(ty, spelling) {
        Kind::Integral | Kind::Float | Kind::Character | Kind::Pointer | Kind::String => Ok(()),
        Kind::Class(class) => {
            if !classes.contains(&class) {
                classes.push(class);
            }
            Ok(())
        }
        Kind::Container => match template_arguments(ty).first() {
            Some(element) => {
                let (element, element_spelling) = cpp_name_parts(element)
                    .ok_or_else(|| undestroyable("its element type cannot be read"))?;
                destroyed_classes(element, &element_spelling, checks)
            }
            None => Err(undestroyable("its element type cannot be read")),
        },
        Kind::Map(container) => {
            let mut inner = MapConstructionChecks::default();
            spelled_map_arguments(ty)
                .and_then(|arguments| {
                    held_map_checks(ty, spelling, container, &arguments, &mut inner)
                })
                .map_err(|refusal| match refusal {
                    MapNewRefusal::InnerKeyHash { .. } | MapNewRefusal::UndestroyableFunctor(_) => {
                        refusal
                    }
                    refusal => undestroyable(&refusal.to_string()),
                })?;
            for class in inner.destroyed {
                if !checks.destroyed.contains(&class) {
                    checks.destroyed.push(class);
                }
            }
            for class in inner.inner_hashed {
                if !checks.inner_hashed.contains(&class) {
                    checks.inner_hashed.push(class);
                }
            }
            for functor in inner.functors {
                if !checks.functors.contains(&functor) {
                    checks.functors.push(functor);
                }
            }
            Ok(())
        }
        Kind::Other if std_arguments(ty, "pair").is_some() => {
            match template_arguments(ty).as_slice() {
                [first, second] => {
                    for member in [first, second] {
                        let (member, member_spelling) = cpp_name_parts(member)
                            .ok_or_else(|| undestroyable("its member types cannot be read"))?;
                        destroyed_classes(member, &member_spelling, checks)?;
                    }
                    Ok(())
                }
                _ => Err(undestroyable("its member types cannot be read")),
            }
        }
        Kind::Other => match ty {
            Type::Path(typ) if typ.qself.is_none() => match unwrap_const(typ) {
                Some(unqualified) => {
                    let unqualified_spelling = spelling
                        .strip_prefix("const ")
                        .or_else(|| spelling.strip_suffix(" const"))
                        .unwrap_or(spelling);
                    destroyed_classes(unqualified, unqualified_spelling, checks)
                }
                None => Err(undestroyable(OTHER_DESTROYED)),
            },
            _ => Err(undestroyable(OTHER_DESTROYED)),
        },
    }
}

/// Why a type [`destroyed_classes`] does not take apart is refused.
const OTHER_DESTROYED: &str =
    "it is not a built-in type, std::string, std::vector, std::pair, a const type or a class";

/// Whether `functor` is `std::<template><Key>` or the transparent
/// `std::<template><void>`.
fn is_std_functor(functor: &Type, template: &str, key_cpp: &str) -> bool {
    match std_arguments(functor, template).as_deref() {
        Some([argument]) => match cpp_name_parts(argument) {
            Some((argument, argument_cpp)) => {
                argument_cpp == key_cpp || is_void_argument(argument, &argument_cpp)
            }
            None => false,
        },
        _ => false,
    }
}

/// Whether `functor` is the transparent `std::<template><void>`.
fn is_transparent(functor: &Type, template: &str) -> bool {
    matches!(std_arguments(functor, template).as_deref(),
            Some([argument]) if cpp_name_parts(argument).is_some_and(|(argument, spelling)| is_void_argument(argument, &spelling)))
}

/// Whether a completed argument `ty`, spelled `spelling`, is the builtin
/// `void`, not a class named `c_void`.
fn is_void_argument(ty: &Type, spelling: &str) -> bool {
    spelling == "void" && is_void(ty)
}

/// What autocxx knows of a class a map's `new` waits on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClassFacts {
    /// A class C++ lets anyone destroy.
    Destructible,
    /// An enum, with the specializations of standard functors which may apply
    /// to it, where anything reported it.
    Enum(Option<Vec<FunctorSpecialization>>),
    /// Anything else, and why C++ may not destroy it.
    Other(String),
}

/// `checks` decided by `facts`, what is known of each class.
pub fn settle_construction(
    checks: &MapConstructionChecks,
    facts: impl Fn(&QualifiedName) -> ClassFacts,
) -> MapConstruction {
    for (key, spelling) in &checks.hashed {
        if let ClassFacts::Enum(specializations) = facts(key) {
            if let Some(refusal) = specialized_functor(
                specializations.as_deref(),
                spelling,
                &[StandardFunctor::Hash, StandardFunctor::EqualTo],
            ) {
                return MapConstruction::Refused(refusal);
            }
        } else {
            let cpp = key.to_cpp_name();
            return MapConstruction::Refused(MapNewRefusal::KeyHash {
                hasher: format!("std::hash<{cpp}>"),
                key: cpp,
            });
        }
    }
    if let Some((key, spelling)) = checks.ordered.as_deref() {
        if let ClassFacts::Enum(specializations) = facts(key) {
            if let Some(refusal) = specialized_functor(
                specializations.as_deref(),
                spelling,
                &[StandardFunctor::Less],
            ) {
                return MapConstruction::Refused(refusal);
            }
        }
    }
    for class in &checks.destroyed {
        if let ClassFacts::Other(why) = facts(class) {
            return MapConstruction::Refused(MapNewRefusal::Undestroyable {
                ty: class.to_cpp_name(),
                why,
            });
        }
    }
    settle_held_maps(checks, facts).map_or(MapConstruction::Generated, MapConstruction::Refused)
}

/// Why `facts` leave C++ unable to destroy the maps `checks` were made for
/// hold, if they do: a hashed key which is no enum, or a functor or
/// allocator which is no class C++ lets anyone destroy. A specialization of
/// `std::hash`, `std::less` or `std::equal_to` the program declares for an
/// enum key does not count: destroying one is all a held map asks of it, and
/// the standard requires each to be destructible.
fn settle_held_maps(
    checks: &MapConstructionChecks,
    facts: impl Fn(&QualifiedName) -> ClassFacts,
) -> Option<MapNewRefusal> {
    for key in &checks.inner_hashed {
        if !matches!(facts(key), ClassFacts::Enum(_)) {
            let key = key.to_cpp_name();
            return Some(MapNewRefusal::InnerKeyHash {
                hasher: format!("std::hash<{key}>"),
                key,
            });
        }
    }
    for functor in &checks.functors {
        let why = match facts(&functor.class) {
            ClassFacts::Destructible => continue,
            ClassFacts::Enum(_) => "it is an enum".to_string(),
            ClassFacts::Other(why) => why,
        };
        return Some(MapNewRefusal::UndestroyableFunctor(Box::new(
            FunctorRefusal {
                map: functor.map.clone(),
                role: functor.role,
                ty: functor.ty.clone(),
                why,
            },
        )));
    }
    None
}

/// Why `new` is refused for an enum key spelled `key` whose map
/// value-initializes `functors` of it, given the specializations reported for
/// it: one the program declares may not be default-constructible, or nothing
/// says whether there is one.
fn specialized_functor(
    specializations: Option<&[FunctorSpecialization]>,
    key: &str,
    functors: &[StandardFunctor],
) -> Option<MapNewRefusal> {
    let spelled = |functor| {
        let (role, template) = match functor {
            StandardFunctor::Hash => ("hasher", "hash"),
            StandardFunctor::Less => ("comparator", "less"),
            StandardFunctor::EqualTo => ("key equality", "equal_to"),
        };
        (role, format!("{}<{key}>", CppName::std(template).written()))
    };
    let Some(specializations) = specializations else {
        let named: Vec<String> = functors.iter().map(|&f| spelled(f).1).collect();
        return Some(MapNewRefusal::UnknownSpecializations(named.join(" or ")));
    };
    specializations
        .iter()
        .filter(|specialization| functors.contains(&specialization.functor))
        .min_by_key(|specialization| !specialization.of_the_enum)
        .map(|specialization| {
            let (role, functor) = spelled(specialization.functor);
            MapNewRefusal::SpecializedFunctor {
                role,
                functor,
                of_the_enum: specialization.of_the_enum,
            }
        })
}

/// What `apis` and `parse_callback_results` say of `class`, for
/// [`settle_construction`].
fn class_facts(
    apis: &ApiVec<FnPhase>,
    parse_callback_results: &ParseCallbackResults,
    class: &QualifiedName,
) -> ClassFacts {
    match apis.iter().find(|api| api.name() == class) {
        Some(Api::Struct { analysis, .. }) => match destructible(analysis) {
            Ok(()) => ClassFacts::Destructible,
            Err(why) => ClassFacts::Other(why),
        },
        Some(
            Api::Enum { .. }
            | Api::ExternCppType {
                definition: ImportedDefinition::Enum(_),
                ..
            },
        ) => ClassFacts::Enum(parse_callback_results.enum_functor_specializations(class)),
        Some(Api::IgnoredItem { err, .. }) => ClassFacts::Other(err.to_string()),
        Some(Api::ForwardDeclaration { .. }) => {
            ClassFacts::Other("this header only declares it".to_string())
        }
        Some(Api::ExternCppType { .. }) => ClassFacts::Other(IMPORTED.to_string()),
        Some(_) => ClassFacts::Other("it is not a class autocxx generates".to_string()),
        None => ClassFacts::Other("nothing declares it".to_string()),
    }
}

/// Why autocxx knows nothing of destroying or moving a type `extern_cpp_type!`
/// takes from another block: the facts are the other block's.
pub const IMPORTED: &str = "this block imports it with extern_cpp_type!, so autocxx knows nothing here of how C++ moves or destroys one";

/// Whether C++ lets anyone destroy the class `analysis` is of, or why not.
pub fn destructible(analysis: &PodAndDepAnalysis) -> Result<(), String> {
    let constructors = &analysis.constructors;
    if analysis.pod.kind == TypeKind::Abstract {
        Err("it is abstract".to_string())
    } else if !constructors.destructor || constructors.undestroyable_member.is_some() {
        Err("autocxx found no destructor it may call".to_string())
    } else {
        Ok(())
    }
}

/// What a class mapped type allows, given whether `movable!` names it and
/// whether C++ lets anyone destroy it: `erase` destroys a value, and an
/// inserted one is moved out of an object destroyed with its `UniquePtr`.
pub fn mapped_class(movable: bool, destructible: Result<(), String>) -> MappedClass {
    match (movable, destructible) {
        (true, Ok(())) => MappedClass::Moved,
        (false, Ok(())) => MappedClass::Unstated,
        (movable, Err(why)) => MappedClass::Undestroyable { movable, why },
    }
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
///
/// Kept apart from the container table's `check_functor`, which compares
/// converted types, as a table instantiation need not be completed.
fn check_comparator(
    comparator: &Type,
    comparator_cpp: &str,
    key_cpp: &str,
) -> Result<(), MapLookupRefusal> {
    let refused = || MapLookupRefusal::UserComparator(comparator_cpp.to_string());
    let Some(arguments) = std_arguments(comparator, "less") else {
        return Err(refused());
    };
    let [argument] = arguments.as_slice() else {
        return Err(refused());
    };
    let (argument, argument_cpp) = cpp_name_parts(argument).ok_or_else(refused)?;
    if argument_cpp == key_cpp {
        return Ok(());
    }
    if is_void_argument(argument, &argument_cpp) {
        return Err(MapLookupRefusal::TransparentComparator);
    }
    Err(refused())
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
    match std_arguments(functor, template).as_deref() {
        Some([argument]) => match cpp_name_parts(argument) {
            Some((_, argument_cpp)) if argument_cpp == key_cpp => Ok(()),
            _ => Err(refused()),
        },
        _ => Err(refused()),
    }
}

/// Withholds `get` and `iter` from every map whose mapped class did not come
/// through analysis as a class autocxx generates, settles every map's `new`,
/// and moves a mapped class `movable!` names into the map. `blocked_enums`
/// are the enums `block!` kept out of `apis`.
///
/// Run before ignored items' dependents are removed, so that a mapped class
/// which cannot be bound costs the map its `get` and `iter` and not the map
/// itself.
pub fn settle_map_lookups(
    apis: ApiVec<FnPhase>,
    parse_callback_results: &ParseCallbackResults,
    config: &IncludeCppConfig,
    blocked_enums: &HashSet<QualifiedName>,
) -> ApiVec<FnPhase> {
    note_movable_mapped_classes(&apis, config, blocked_enums);
    let apis = settle_keys(apis, parse_callback_results);
    let constructions: HashMap<QualifiedName, MapConstruction> = apis
        .iter()
        .filter_map(|api| match api {
            Api::ConcreteType {
                name,
                holder_surface: Some(HolderSurface::Map { construction, .. }),
                incomplete_argument,
                ..
            } => {
                let settled = match (construction, incomplete_argument) {
                    (MapConstruction::Refused(_), _) | (MapConstruction::Generated, None) => {
                        return None
                    }
                    (_, Some(argument)) => MapConstruction::Refused(MapNewRefusal::Undestroyable {
                        ty: argument.to_cpp_name(),
                        why: "this header only declares it".to_string(),
                    }),
                    (MapConstruction::Unsettled(checks), None) => {
                        settle_construction(checks, |class| {
                            class_facts(&apis, parse_callback_results, class)
                        })
                    }
                };
                Some((name.name.clone(), settled))
            }
            _ => None,
        })
        .collect();
    let mut apis = settle_map_values(
        settle_lookups(apis, config, blocked_enums),
        parse_callback_results,
    );
    if !constructions.is_empty() {
        apis = apis
            .into_iter()
            .map(|mut api| {
                if let Api::ConcreteType {
                    name,
                    holder_surface: Some(HolderSurface::Map { construction, .. }),
                    ..
                } = &mut api
                {
                    if let Some(settled) = constructions.get(&name.name) {
                        *construction = settled.clone();
                    }
                }
                api
            })
            .collect();
    }
    apis
}

/// Asks `movable!` about the class mapped by every bound map, the maps whose
/// methods taking a key are withheld included: a directive naming one is
/// matched, and the map's insertion stubs give the reason they are withheld.
/// It is not asked about an enum, blocked or not, which it cannot be meant for.
fn note_movable_mapped_classes(
    apis: &ApiVec<FnPhase>,
    config: &IncludeCppConfig,
    blocked_enums: &HashSet<QualifiedName>,
) {
    for api in apis.iter() {
        let Api::ConcreteType {
            rs_definition: Some(rs_definition),
            holder_surface: Some(HolderSurface::Map { container, .. }),
            ..
        } = api
        else {
            continue;
        };
        let Ok(SpelledArguments {
            value: (value, spelling),
            ..
        }) = spelled_arguments(&rs_definition.0, *container)
        else {
            continue;
        };
        if let Kind::Class(class) = kind(value, &spelling) {
            if !is_enum(apis, blocked_enums, &class) {
                config.is_movable(&spelling);
            }
        }
    }
}

/// Whether `class` is an enum in `apis`, generated or imported, or one of
/// `blocked_enums`.
pub fn is_enum(
    apis: &ApiVec<FnPhase>,
    blocked_enums: &HashSet<QualifiedName>,
    class: &QualifiedName,
) -> bool {
    blocked_enums.contains(class)
        || apis.iter().any(|api| {
            api.name() == class
                && matches!(
                    api,
                    Api::Enum { .. }
                        | Api::ExternCppType {
                            definition: ImportedDefinition::Enum(_),
                            ..
                        }
                )
        })
}

/// Settles, for every map whose mapped type is a map, whether C++ may
/// destroy one, which `erase` does.
fn settle_map_values(
    apis: ApiVec<FnPhase>,
    parse_callback_results: &ParseCallbackResults,
) -> ApiVec<FnPhase> {
    let settled: HashMap<QualifiedName, MappedClass> = apis
        .iter()
        .filter_map(|api| match api {
            Api::ConcreteType {
                name,
                rs_definition: Some(rs_definition),
                holder_surface:
                    Some(HolderSurface::Map {
                        lookup:
                            MapLookup::Typed {
                                value_is_map: true, ..
                            },
                        container,
                        ..
                    }),
                ..
            } => Some((
                name.name.clone(),
                map_value_destruction(&apis, parse_callback_results, &rs_definition.0, *container),
            )),
            _ => None,
        })
        .collect();
    if settled.is_empty() {
        return apis;
    }
    apis.into_iter()
        .map(|mut api| {
            let mapped = settled.get(api.name()).cloned();
            if let (Some(mapped), Some(MapLookup::Typed { mapped_class, .. })) =
                (mapped, map_lookup_mut(&mut api))
            {
                **mapped_class = mapped;
            }
            api
        })
        .collect()
}

/// Whether C++ may destroy the mapped map of the `container` specialization
/// `map`: every class destroying one destroys, as [`destruction_checks`]
/// finds them.
fn map_value_destruction(
    apis: &ApiVec<FnPhase>,
    parse_callback_results: &ParseCallbackResults,
    map: &Type,
    container: MapContainer,
) -> MappedClass {
    let why = match spelled_arguments(map, container) {
        Err(refusal) => Some(refusal.to_string()),
        Ok(SpelledArguments {
            value: (value, spelling),
            ..
        }) => {
            let mut checks = MapConstructionChecks::default();
            match destroyed_classes(value, &spelling, &mut checks) {
                Err(refusal) => Some(refusal.to_string()),
                Ok(()) => checks
                    .destroyed
                    .iter()
                    .find_map(
                        |class| match class_facts(apis, parse_callback_results, class) {
                            ClassFacts::Other(why) => Some(format!(
                                "destroying one destroys its `{}` entries: {why}",
                                class.to_cpp_name()
                            )),
                            ClassFacts::Destructible | ClassFacts::Enum(_) => None,
                        },
                    )
                    .or_else(|| {
                        settle_held_maps(&checks, |class| {
                            class_facts(apis, parse_callback_results, class)
                        })
                        .map(|refusal| refusal.to_string())
                    }),
            }
        }
    };
    match why {
        None => MappedClass::Unstated,
        Some(why) => MappedClass::Undestroyable {
            movable: false,
            why,
        },
    }
}

/// Settles every [`MapLookup::KeyUnsettled`] by what the key turned out to be.
fn settle_keys(
    apis: ApiVec<FnPhase>,
    parse_callback_results: &ParseCallbackResults,
) -> ApiVec<FnPhase> {
    let keys: HashMap<QualifiedName, KeyFacts> = apis
        .iter()
        .filter_map(|api| match api {
            Api::ConcreteType {
                holder_surface:
                    Some(HolderSurface::Map {
                        lookup: MapLookup::KeyUnsettled { key, .. },
                        ..
                    }),
                ..
            } => Some(key.clone()),
            _ => None,
        })
        .map(|key| {
            let facts = match apis
                .iter()
                .find(|api| api.name() == &key)
                .and_then(enum_definition)
            {
                Some((item, imported)) => KeyFacts::Enum {
                    operators: parse_callback_results
                        .enum_comparison_operators(&key)
                        .map(<[_]>::to_vec),
                    specializations: parse_callback_results.enum_functor_specializations(&key),
                    copied: copied_enum(item, imported, key.to_cpp_name(), "key type"),
                },
                _ => KeyFacts::Other,
            };
            (key, facts)
        })
        .collect();
    if keys.is_empty() {
        return apis;
    }
    apis.into_iter()
        .map(|mut api| {
            if let Some(lookup) = map_lookup_mut(&mut api) {
                if let MapLookup::KeyUnsettled { key, .. } = lookup {
                    let facts = &keys[&*key];
                    let unsettled = std::mem::replace(
                        lookup,
                        MapLookup::Withheld(MapLookupRefusal::ClassOrEnumKey(String::new())),
                    );
                    *lookup = settle_key(unsettled, facts);
                }
            }
            api
        })
        .collect()
}

/// The enum bindgen wrote for `api`, an enum this block generates or imports
/// with `extern_cpp_type!`, and whether it is imported. An imported one is
/// written from this block's headers, which the block defining it is taken to
/// share.
fn enum_definition(api: &Api<FnPhase>) -> Option<(&EnumDefinition, bool)> {
    match api {
        Api::Enum { item, .. } => Some((item, false)),
        Api::ExternCppType {
            definition: ImportedDefinition::Enum(item),
            ..
        } => Some((item, true)),
        _ => None,
    }
}

/// What autocxx knows of the class or enum keying a map.
#[derive(Debug, Clone)]
pub enum KeyFacts {
    /// An enum autocxx generates or imports, with the comparison operators declared over
    /// it alone and the specializations of standard functors which may apply
    /// to it, each where anything reported them, and how `iter` copies it
    /// out.
    Enum {
        operators: Option<Vec<ComparisonOperator>>,
        specializations: Option<Vec<FunctorSpecialization>>,
        copied: Result<CopiedEnum, MapLookupRefusal>,
    },
    Other,
}

/// How a map copies out the enum `definition`, spelled `cpp` in C++, standing
/// as its `role`, or why it cannot. `imported` says `extern_cpp_type!` takes
/// it from another block.
pub fn copied_enum(
    definition: &EnumDefinition,
    imported: bool,
    cpp: String,
    role: &'static str,
) -> Result<CopiedEnum, MapLookupRefusal> {
    match &definition.shape {
        EnumShape::Rust(item) => copied_rust_enum(item, cpp, role),
        EnumShape::Newtype {
            enumerators,
            bitfield,
            ..
        } => {
            // The defining block's type is not visible here, so an imported
            // enum is held to its enumerators unless it is a bitfield.
            let construction = if definition.has_validity_domain() || (imported && !bitfield) {
                EnumConstruction::CheckedConstants
            } else {
                EnumConstruction::Unchecked
            };
            let uncopyable = |why| MapLookupRefusal::UncopyableNewtypeEnum {
                role,
                ty: cpp.clone(),
                why,
            };
            let repr = definition
                .underlying
                .repr()
                .ok_or_else(|| uncopyable(UncopyableNewtype::WChar))?;
            if construction.is_checked() && enumerators.is_empty() {
                return Err(uncopyable(UncopyableNewtype::NoEnumerators));
            }
            Ok(CopiedEnum {
                cpp,
                repr,
                variants: enumerators.iter().map(|id| id.0.clone()).collect(),
                construction,
                by_reference: !imported && definition.holds_every_value(),
            })
        }
    }
}

/// [`copied_enum`] for a Rust enum.
///
/// bindgen gives a Rust enum the `repr` of the C++ enum's underlying type's
/// size and signedness, and makes each enumerator whose value an earlier one
/// has a constant rather than a variant. An enum without enumerators gets a
/// placeholder variant, which no C++ value is meant to be.
fn copied_rust_enum(
    item: &syn::ItemEnum,
    cpp: String,
    role: &'static str,
) -> Result<CopiedEnum, MapLookupRefusal> {
    let uncopyable = |why| MapLookupRefusal::UncopyableEnum {
        role,
        ty: cpp.clone(),
        why,
    };
    let variants: Vec<syn::Ident> = item.variants.iter().map(|v| v.ident.clone()).collect();
    if variants.is_empty()
        || variants
            .iter()
            .any(|v| v == "__bindgen_cannot_repr_c_on_empty_enum")
    {
        return Err(uncopyable("it has no enumerators"));
    }
    if item
        .variants
        .iter()
        .any(|v| !matches!(v.fields, syn::Fields::Unit))
    {
        return Err(uncopyable("its Rust binding has variants with fields"));
    }
    let repr = item
        .attrs
        .iter()
        .filter(|attr| attr.path().is_ident("repr"))
        .find_map(|attr| {
            attr.parse_args::<syn::Ident>()
                .ok()
                .and_then(|repr| EnumRepr::from_rust(&repr.to_string()))
        })
        .ok_or_else(|| uncopyable("its Rust binding has no integer representation"))?;
    Ok(CopiedEnum {
        cpp,
        repr,
        variants,
        construction: EnumConstruction::Variants,
        by_reference: false,
    })
}

/// `lookup`, a [`MapLookup::KeyUnsettled`], decided by `facts`.
///
/// `std::less<Key>` calls `operator<`, which for an enum is the built-in one,
/// ordering as the underlying integers do and never throwing, unless a
/// non-template `operator<` over the enum replaces it; from C++20 so does an
/// `operator<=>`, which C++ rewrites `<` to. `std::equal_to<Key>` calls
/// `operator==`, which only a non-template `operator==` replaces, and the
/// standard library's `std::hash<Key>` hashes the underlying integer. A
/// specialization of the functor the program declares replaces all of it.
pub fn settle_key(lookup: MapLookup, facts: &KeyFacts) -> MapLookup {
    let MapLookup::KeyUnsettled {
        key_cpp,
        container,
        lookup,
        ..
    } = lookup
    else {
        return lookup;
    };
    let KeyFacts::Enum {
        operators,
        specializations,
        copied,
    } = facts
    else {
        return MapLookup::Withheld(MapLookupRefusal::ClassOrEnumKey(key_cpp));
    };
    match *lookup {
        MapLookup::Typed {
            key,
            value,
            value_class,
            value_is_map,
            value_cpp,
            deps,
            get_withheld,
            string_key,
            value_mut,
            enum_key: _,
            value_enum,
            mapped_class,
            allocator_refusal,
        } => {
            let ordering = key_comparison(
                &key_cpp,
                container,
                operators.as_deref(),
                specializations.as_deref(),
            );
            MapLookup::Typed {
                key,
                value,
                value_class,
                value_is_map,
                value_cpp,
                deps,
                get_withheld: get_withheld.or(ordering),
                string_key,
                value_mut,
                enum_key: Some(Box::new(spelled_as(copied, &key_cpp))),
                value_enum,
                mapped_class,
                allocator_refusal,
            }
        }
        lookup => lookup,
    }
}

/// Why the methods taking a key of an enum keyed `container` are withheld,
/// given what was reported of the enum, spelled `key_cpp`: where something
/// other than the standard library's own functors over the built-in
/// operators may order, hash or compare keys, or where nothing says.
fn key_comparison(
    key_cpp: &str,
    container: MapContainer,
    operators: Option<&[ComparisonOperator]>,
    specializations: Option<&[FunctorSpecialization]>,
) -> Option<MapLookupRefusal> {
    let key = || key_cpp.to_string();
    let Some(operators) = operators else {
        return Some(MapLookupRefusal::UnknownEnumOrdering(key()));
    };
    let Some(specializations) = specializations else {
        return Some(MapLookupRefusal::UnknownSpecializations(key()));
    };
    let (replacing, functors): (&[ComparisonOperator], &[StandardFunctor]) = match container {
        MapContainer::Ordered => (
            &[ComparisonOperator::Less, ComparisonOperator::ThreeWay],
            &[StandardFunctor::Less],
        ),
        MapContainer::Unordered => (
            &[ComparisonOperator::Equal],
            &[StandardFunctor::Hash, StandardFunctor::EqualTo],
        ),
    };
    if operators
        .iter()
        .any(|operator| replacing.contains(operator))
    {
        return Some(match container {
            MapContainer::Ordered => MapLookupRefusal::UserEnumOrdering(key()),
            MapContainer::Unordered => MapLookupRefusal::UserEnumEquality(key()),
        });
    }
    // One reported for the enum first: its reason says more.
    let mut specializations: Vec<&FunctorSpecialization> = specializations
        .iter()
        .filter(|specialization| functors.contains(&specialization.functor))
        .collect();
    specializations.sort_by_key(|specialization| !specialization.of_the_enum);
    specializations
        .first()
        .map(|&&specialization| MapLookupRefusal::SpecializedFunctor {
            key: key(),
            specialization,
        })
}

/// `copied` with its messages naming the enum as the map spells it, which
/// for a member enum is not the flattened name analysis knows it by.
fn spelled_as(
    copied: &Result<CopiedEnum, MapLookupRefusal>,
    cpp: &str,
) -> Result<CopiedEnum, MapLookupRefusal> {
    match copied.clone() {
        Ok(copied) => Ok(CopiedEnum {
            cpp: cpp.to_string(),
            ..copied
        }),
        Err(MapLookupRefusal::UncopyableEnum { role, why, .. }) => {
            Err(MapLookupRefusal::UncopyableEnum {
                role,
                ty: cpp.to_string(),
                why,
            })
        }
        Err(MapLookupRefusal::UncopyableNewtypeEnum { role, why, .. }) => {
            Err(MapLookupRefusal::UncopyableNewtypeEnum {
                role,
                ty: cpp.to_string(),
                why,
            })
        }
        Err(refusal) => Err(refusal),
    }
}

fn settle_lookups(
    mut apis: ApiVec<FnPhase>,
    config: &IncludeCppConfig,
    blocked_enums: &HashSet<QualifiedName>,
) -> ApiVec<FnPhase> {
    let classes: HashMap<(QualifiedName, String), ValueSettlement> = apis
        .iter()
        .filter_map(|api| match api {
            Api::ConcreteType {
                holder_surface:
                    Some(HolderSurface::Map {
                        lookup:
                            MapLookup::Typed {
                                value_class: Some(class),
                                value_cpp,
                                ..
                            },
                        ..
                    }),
                ..
            } => Some((class.clone(), value_cpp.clone())),
            _ => None,
        })
        .map(|(class, value_cpp)| {
            let settlement = settle_value_class(&apis, &class, &value_cpp, config, blocked_enums);
            ((class, value_cpp), settlement)
        })
        .collect();
    if classes.is_empty() {
        return apis;
    }
    apis = apis
        .into_iter()
        .map(|mut api| {
            if let Some(lookup) = map_lookup_mut(&mut api) {
                if let MapLookup::Typed {
                    value_class: Some(class),
                    value_cpp,
                    ..
                } = lookup
                {
                    match classes.get(&(class.clone(), value_cpp.clone())) {
                        Some(ValueSettlement::Refused(refusal)) => {
                            *lookup = MapLookup::Withheld(refusal.clone());
                        }
                        Some(ValueSettlement::Class(settled)) => {
                            if let MapLookup::Typed { mapped_class, .. } = lookup {
                                **mapped_class = settled.clone();
                            }
                        }
                        Some(ValueSettlement::Enum(copied)) => {
                            if let MapLookup::Typed {
                                value_class,
                                value_enum,
                                value_mut,
                                ..
                            } = lookup
                            {
                                *value_class = None;
                                if copied.by_reference {
                                    *value_mut = MutableValue::Plain;
                                }
                                *value_enum = Some(Box::new(copied.clone()));
                            }
                        }
                        None => {}
                    }
                }
            }
            api
        })
        .collect();
    apis
}

/// What a mapped class turned out to be.
enum ValueSettlement {
    /// An enum, copied out rather than referenced.
    Enum(CopiedEnum),
    Refused(MapLookupRefusal),
    /// A class autocxx generates or `extern_cpp_type!` imports, which `get`
    /// and `iter` name.
    Class(MappedClass),
}

/// What `class`, a mapped class C++ spells `value`, settles to.
///
/// A class `extern_cpp_type!` imports is the other block's Rust type, which
/// references into the map may name; what it allows beyond them is withheld,
/// as this block knows nothing of its destructor or moves. An enum, generated
/// or imported, is copied out as [`enum_definition`] says.
///
/// `movable!` is asked about every class here, not only those it can act on,
/// so that one naming a class the map withholds its lookups over is not
/// reported as naming nothing; the stubs say why instead. It is not asked
/// about an enum, blocked or not, which it cannot be meant for.
fn settle_value_class(
    apis: &ApiVec<FnPhase>,
    class: &QualifiedName,
    value: &str,
    config: &IncludeCppConfig,
    blocked_enums: &HashSet<QualifiedName>,
) -> ValueSettlement {
    let found = apis.iter().find(|api| api.name() == class);
    let movable = !is_enum(apis, blocked_enums, class) && config.is_movable(value);
    let value = value.to_string();
    if let Some((item, imported)) = found.and_then(enum_definition) {
        return match copied_enum(item, imported, value, "mapped type") {
            Ok(copied) => ValueSettlement::Enum(copied),
            Err(refusal) => ValueSettlement::Refused(refusal),
        };
    }
    let why = match found {
        Some(Api::Struct { analysis, .. }) => {
            return ValueSettlement::Class(mapped_class(movable, destructible(analysis)))
        }
        Some(Api::ExternCppType {
            definition: ImportedDefinition::Class | ImportedDefinition::Instantiation,
            ..
        }) => return ValueSettlement::Class(mapped_class(movable, Err(IMPORTED.to_string()))),
        Some(Api::IgnoredItem { err, .. }) => err.to_string(),
        Some(_) => "it is not a class autocxx generates".to_string(),
        None => "nothing declares it".to_string(),
    };
    ValueSettlement::Refused(MapLookupRefusal::ValueNotGenerated { value, why })
}

/// Withholds `get` and `iter` from a map which depends on an item `ignored`
/// lists, which only its mapped class can be, rather than leave the map to be
/// ignored with it.
pub fn withhold_lookup_over_ignored(
    mut api: Api<FnPhase>,
    ignored: &HashMap<QualifiedName, ConvertErrorFromCpp>,
) -> Api<FnPhase> {
    if let Some(lookup) = map_lookup_mut(&mut api) {
        if let MapLookup::Typed {
            deps,
            value_class,
            value_cpp,
            ..
        } = lookup
        {
            if let Some((dep, err)) = deps
                .iter()
                .find_map(|dep| ignored.get(dep).map(|err| (dep, err)))
            {
                let value = match value_class {
                    Some(_) => value_cpp.clone(),
                    None => dep.to_cpp_name(),
                };
                *lookup = MapLookup::Withheld(MapLookupRefusal::ValueNotGenerated {
                    value,
                    why: err.to_string(),
                });
            }
        }
    }
    api
}

const fn map_lookup_mut(api: &mut Api<FnPhase>) -> Option<&mut MapLookup> {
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
    use super::{
        construction, copied_enum, is_std_functor, is_transparent, key_class, lookup_arguments,
        mapped_class, settle_construction, settle_key, ClassFacts, KeyFacts, LookupArgument,
    };
    use crate::conversion::api::{
        CopiedEnum, EnumConstruction, EnumDefinition, EnumRepr, EnumShape, EnumUnderlying,
        InsertedValue, MapConstruction, MapConstructionChecks, MapContainer, MapLookup,
        MapLookupRefusal, MapNewRefusal, MappedClass, MutableValue, WrappedMethods,
    };
    use crate::parse_callbacks::FunctorSpecialization;
    use crate::types::QualifiedName;
    use crate::vendored_bindgen::callbacks::{ComparisonOperator, StandardFunctor};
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

    /// `std::map<K, V, C>`, with `std::allocator` of its value type.
    fn map(key: &Type, value: &Type, comparator: &Type) -> Type {
        map_with(key, value, comparator, &value_allocator(key, value))
    }

    fn map_with(key: &Type, value: &Type, comparator: &Type, allocator: &Type) -> Type {
        parse_quote! { root::std::map<#key, #value, #comparator, #allocator> }
    }

    /// `std::allocator<std::pair<const K, V>>`, for a key which is no pointer.
    fn value_allocator(key: &Type, value: &Type) -> Type {
        let (key_ty, key_spelling) = super::cpp_name_parts(key).unwrap();
        let constant = format!("const {key_spelling}");
        let pair = format!("std::pair<{constant}, {}>", spelling(value));
        let allocator = format!("std::allocator<{pair}>");
        parse_quote! {
            __bindgen_marker_CppName<root::std::allocator<
                __bindgen_marker_CppName<root::std::pair<
                    __bindgen_marker_CppName<__bindgen_marker_Const<#key_ty>, #constant>,
                    #value,
                >, #pair>
            >, #allocator>
        }
    }

    fn lookup(
        key: &Type,
        value: &Type,
    ) -> Result<(LookupArgument, LookupArgument), MapLookupRefusal> {
        let comparator = less(key);
        let arguments = lookup_arguments(&map(key, value, &comparator), MapContainer::Ordered)?;
        assert!(arguments.get_ok.is_ok());
        Ok((arguments.key, arguments.value))
    }

    fn refusal(key: &Type, value: &Type) -> String {
        lookup(key, value).unwrap_err().to_string()
    }

    #[test]
    fn integral_and_string_keys_with_scalar_string_and_class_values() {
        let (key, value) = lookup(&int(), &int()).unwrap();
        assert_eq!(key.ty, parse_quote! { ::std::os::raw::c_int });
        assert_eq!(value.class, None);
        let (key, value) = lookup(
            &string(),
            &parse_quote! { __bindgen_marker_CppName<root::ns::V, "ns::V"> },
        )
        .unwrap();
        assert_eq!(key.ty, parse_quote! { root::std::string });
        assert_eq!(value.class.unwrap().to_cpp_name(), "ns::V");
        let (key, value) = lookup(
            &parse_quote! { __bindgen_marker_CppName<bool, "bool"> },
            &parse_quote! { __bindgen_marker_CppName<f64, "double"> },
        )
        .unwrap();
        assert_eq!(key.ty, parse_quote! { bool });
        assert_eq!(value.ty, parse_quote! { f64 });
        assert!(lookup(&int(), &string()).is_ok());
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

    /// Only `std::allocator<std::pair<const Key, T>>` is the standard
    /// allocator: any other is named.
    #[test]
    fn an_allocator_other_than_the_value_types_is_named() {
        let user_allocator = |allocator: &Type| {
            lookup_arguments(
                &map_with(&int(), &string(), &less(&int()), allocator),
                MapContainer::Ordered,
            )
            .unwrap()
            .user_allocator
        };
        assert_eq!(user_allocator(&value_allocator(&int(), &string())), None);
        let pool: Type = parse_quote! { __bindgen_marker_CppName<root::Pool, "Pool"> };
        assert_eq!(user_allocator(&pool).as_deref(), Some("Pool"));
        // `std::allocator` of another type, which C++ rebinds.
        assert_eq!(
            user_allocator(&allocator()).as_deref(),
            Some("std::allocator<int>")
        );
        // The pair's key not `const`.
        let pair = format!("std::pair<int, {}>", spelling(&string()));
        let allocator_spelling = format!("std::allocator<{pair}>");
        let string = string();
        let mutable_key: Type = parse_quote! {
            __bindgen_marker_CppName<root::std::allocator<
                __bindgen_marker_CppName<root::std::pair<
                    __bindgen_marker_CppName<::std::os::raw::c_int, "int">,
                    #string,
                >, #pair>
            >, #allocator_spelling>
        };
        assert_eq!(
            user_allocator(&mutable_key).as_deref(),
            Some(allocator_spelling.as_str())
        );
        // The pair's mapped type another.
        assert!(user_allocator(&value_allocator(&int(), &int())).is_some());
        let unordered_allocator = lookup_arguments(
            &unordered_with(
                &int(),
                &int(),
                &std_functor("hash", &int()),
                &std_functor("equal_to", &int()),
                &pool,
            ),
            MapContainer::Unordered,
        )
        .unwrap()
        .user_allocator;
        assert_eq!(unordered_allocator.as_deref(), Some("Pool"));
    }

    /// An allocator of the header's own withholds the methods inserting and
    /// erasing, and only those.
    #[test]
    fn a_user_allocator_withholds_insertion_and_erase() {
        let lookup = MapLookup::Typed {
            key: Box::new(parse_quote! { ::std::os::raw::c_int }),
            value: Box::new(parse_quote! { ::std::os::raw::c_int }),
            value_class: None,
            value_is_map: false,
            value_cpp: "int".to_string(),
            deps: indexmap::IndexSet::default(),
            get_withheld: None,
            string_key: false,
            value_mut: MutableValue::Plain,
            enum_key: None,
            value_enum: None,
            mapped_class: Box::new(MappedClass::Unstated),
            allocator_refusal: Some(Box::new(MapLookupRefusal::UserAllocator(
                "Pool".to_string(),
            ))),
        };
        let safe = UnsafePolicy::AllFunctionsSafe;
        let (get, iter) = lookup.operations(&safe);
        assert!(get.is_ok() && iter.is_ok());
        assert!(lookup.index_mut(&safe).is_ok());
        let named = |refusal: MapLookupRefusal| {
            assert!(matches!(&refusal, MapLookupRefusal::UserAllocator(a) if a == "Pool"));
            assert!(refusal
                .to_string()
                .starts_with("the allocator `Pool` is not std::allocator of the map's value type"));
        };
        named(lookup.insertion(&safe).unwrap_err());
        named(lookup.erase(&safe).unwrap_err());
        // The wrapped-references policy's reason comes first.
        assert!(matches!(
            lookup.erase(&UnsafePolicy::ReferencesWrappedAllFunctionsSafe),
            Err(MapLookupRefusal::WrappedReferences(_))
        ));
    }

    #[test]
    fn keys_outside_the_list_are_refused() {
        for (key, why) in [
            (
                &parse_quote! { __bindgen_marker_CppName<f32, "float"> },
                "`float` is floating-point",
            ),
            (
                &parse_quote! { __bindgen_marker_CppName<*mut ::std::os::raw::c_int, "int*"> },
                "`int*` is a pointer",
            ),
            (
                &parse_quote! { __bindgen_marker_CppName<::std::os::raw::c_char, "char"> },
                "`char` is a character type",
            ),
            (
                &parse_quote! { __bindgen_marker_CppName<root::std::vector<::std::os::raw::c_int>, "std::vector<int>"> },
                "`std::vector<int>` is a container",
            ),
        ] {
            let text = refusal(key, &int());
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
                &parse_quote! { __bindgen_marker_CppName<*const root::V, "const V*"> },
                "`const V*` is a pointer",
            ),
            (
                &parse_quote! { __bindgen_marker_CppName<::std::os::raw::c_char, "char"> },
                "`char` is a character type",
            ),
            (
                &parse_quote! { __bindgen_marker_CppName<root::std::vector<::std::os::raw::c_int>, "std::vector<int>"> },
                "`std::vector<int>` is a container",
            ),
            (
                &parse_quote! { __bindgen_marker_CppName<root::std::pair<::std::os::raw::c_int>, "std::pair<int, int>"> },
                "`std::pair<int, int>` is not supported",
            ),
        ] {
            let text = refusal(&int(), value);
            assert!(text.contains(why), "{text}");
        }
    }

    fn value_mut(value: &Type) -> MutableValue {
        let key = int();
        let comparator = less(&key);
        lookup_arguments(&map(&key, value, &comparator), MapContainer::Ordered)
            .unwrap()
            .value_mut
    }

    #[test]
    fn plain_values_are_plain_and_string_and_class_values_pinned() {
        assert_eq!(value_mut(&int()), MutableValue::Plain);
        assert_eq!(
            value_mut(&parse_quote! { __bindgen_marker_CppName<bool, "bool"> }),
            MutableValue::Plain
        );
        assert_eq!(
            value_mut(&parse_quote! { __bindgen_marker_CppName<f64, "double"> }),
            MutableValue::Plain
        );
        assert_eq!(value_mut(&string()), MutableValue::Pinned);
        assert_eq!(
            value_mut(&parse_quote! { __bindgen_marker_CppName<root::ns::V, "ns::V"> }),
            MutableValue::Pinned
        );
    }

    /// `index_mut` never sees a const mapped type: it is refused with `get`.
    #[test]
    fn a_const_value_is_refused() {
        for value in [
            &parse_quote! {
                __bindgen_marker_CppName<__bindgen_marker_Const<::std::os::raw::c_int>, "const int">
            },
            &parse_quote! {
                __bindgen_marker_CppName<__bindgen_marker_Const<root::ns::V>, "const ns::V">
            },
        ] {
            assert!(matches!(
                lookup(&int(), value),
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
            value_is_map: false,
            value_cpp: String::new(),
            deps: indexmap::IndexSet::default(),
            get_withheld,
            string_key: false,
            value_mut: MutableValue::Pinned,
            enum_key: None,
            value_enum: None,
            mapped_class: Box::new(MappedClass::Unstated),
            allocator_refusal: None,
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
            Err(MapLookupRefusal::WrappedReferences(
                WrappedMethods::TakingAKey
            ))
        ));
        assert!(matches!(
            MapLookup::Withheld(MapLookupRefusal::TransparentComparator).index_mut(&safe),
            Err(MapLookupRefusal::TransparentComparator)
        ));
    }

    /// A string-keyed map under the transparent key equality has no
    /// `get_str`, and `index_mut` and insertion give `get`'s reason.
    #[test]
    fn transparent_key_equality_withholds_every_lookup() {
        let lookup = MapLookup::Typed {
            key: Box::new(parse_quote! { root::std::string }),
            value: Box::new(parse_quote! { ::std::os::raw::c_int }),
            value_class: None,
            value_is_map: false,
            value_cpp: String::new(),
            deps: indexmap::IndexSet::default(),
            get_withheld: Some(MapLookupRefusal::TransparentKeyEquality),
            string_key: true,
            value_mut: MutableValue::Plain,
            enum_key: None,
            value_enum: None,
            mapped_class: Box::new(MappedClass::Unstated),
            allocator_refusal: None,
        };
        let safe = UnsafePolicy::AllFunctionsSafe;
        assert!(lookup.get_str(&safe).is_none());
        assert!(matches!(
            lookup.index_mut(&safe),
            Err(MapLookupRefusal::TransparentKeyEquality)
        ));
        assert!(matches!(
            lookup.insertion(&safe),
            Err(MapLookupRefusal::TransparentKeyEquality)
        ));
    }

    /// The lookup `lookup_arguments` and type conversion make of `key` and
    /// `value`, with the mapped class `value_class`.
    fn typed(key: &Type, value: &Type, value_class: Option<&str>) -> MapLookup {
        let comparator = less(key);
        let arguments =
            lookup_arguments(&map(key, value, &comparator), MapContainer::Ordered).unwrap();
        MapLookup::Typed {
            key: Box::new(crate::minisyn::Type(arguments.key.ty)),
            value: Box::new(crate::minisyn::Type(arguments.value.ty)),
            value_class: value_class.map(QualifiedName::new_from_cpp_name),
            value_is_map: false,
            value_cpp: arguments.value.cpp,
            deps: indexmap::IndexSet::default(),
            get_withheld: arguments.get_ok.err(),
            string_key: arguments.string_key,
            value_mut: arguments.value_mut,
            enum_key: None,
            value_enum: None,
            mapped_class: Box::new(MappedClass::Unstated),
            allocator_refusal: None,
        }
    }

    fn insertion(lookup: &MapLookup) -> Result<InsertedValue, MapLookupRefusal> {
        lookup
            .insertion(&UnsafePolicy::AllFunctionsSafe)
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
                insertion(&typed(&key, &value, None)).unwrap(),
                InsertedValue::ByValue
            );
        }
        assert_eq!(
            insertion(&typed(&int(), &string(), None)).unwrap(),
            InsertedValue::ByReference
        );
        assert_eq!(
            insertion(&typed(&string(), &string(), None)).unwrap(),
            InsertedValue::ByReference
        );
    }

    #[test]
    fn a_class_value_is_not_inserted() {
        let lookup = typed(
            &int(),
            &parse_quote! { __bindgen_marker_CppName<root::ns::V, "ns::V"> },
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
            text.contains("try_insert and insert_or_assign are generated only for bool, built-in integer, floating-point, enum and std::string mapped types"),
            "{text}"
        );
        assert!(lookup.erase(&UnsafePolicy::AllFunctionsSafe).is_ok());
        assert!(text.ends_with(
            "unless a movable!(\"ns::V\") directive states that it is nothrow move-constructible and nothrow move-assignable"
        ), "{text}");
    }

    fn class_lookup(insertion: MappedClass) -> MapLookup {
        let mut lookup = typed(
            &int(),
            &parse_quote! { __bindgen_marker_CppName<root::ns::Outer_V, "ns::Outer::V"> },
            Some("ns::Outer_V"),
        );
        if let MapLookup::Typed { mapped_class, .. } = &mut lookup {
            **mapped_class = insertion;
        }
        lookup
    }

    /// A class `movable!` names is moved in from a `UniquePtr`; `get` and
    /// `index_mut` are as for any class.
    #[test]
    fn a_movable_class_value_is_moved_in() {
        let lookup = class_lookup(MappedClass::Moved);
        assert_eq!(insertion(&lookup).unwrap(), InsertedValue::Moved);
        assert!(matches!(
            lookup.index_mut(&UnsafePolicy::AllFunctionsSafe),
            Ok((_, _, MutableValue::Pinned))
        ));
        assert_eq!(lookup.value_cpp(), Some("ns::Outer::V"));
        assert!(matches!(
            lookup.insertion(&UnsafePolicy::ReferencesWrappedAllFunctionsSafe),
            Err(MapLookupRefusal::WrappedReferences(
                WrappedMethods::TakingAKey
            ))
        ));
    }

    /// A class which autocxx knows has no object to move, or none C++ may
    /// destroy, keeps the insertion stubs where `movable!` names it, saying
    /// why, and the `erase` stub whether or not it does.
    #[test]
    fn an_undestroyable_class_value_is_refused() {
        for why in ["it is abstract", "autocxx found no destructor it may call"] {
            for movable in [true, false] {
                let lookup = class_lookup(mapped_class(movable, Err(why.to_string())));
                let text = insertion(&lookup).unwrap_err().to_string();
                if movable {
                    assert_eq!(
                        text,
                        format!("the mapped type `ns::Outer::V` is named by movable!, but autocxx cannot move it into the map, so try_insert and insert_or_assign are not generated: {why}")
                    );
                } else {
                    assert_eq!(
                        text,
                        format!("the mapped type `ns::Outer::V` is a class autocxx cannot move into the map, so try_insert and insert_or_assign are not generated: {why}")
                    );
                }
                let text = lookup
                    .erase(&UnsafePolicy::AllFunctionsSafe)
                    .unwrap_err()
                    .to_string();
                assert_eq!(
                    text,
                    format!("erase destroys the mapped value, and autocxx cannot establish that C++ lets it destroy a `ns::Outer::V`, so erase is not generated: {why}")
                );
            }
        }
        assert_eq!(mapped_class(true, Ok(())), MappedClass::Moved);
        assert_eq!(mapped_class(false, Ok(())), MappedClass::Unstated);
    }

    /// `erase` is generated over any value C++ may destroy, insertable or
    /// not, and follows `get` otherwise.
    #[test]
    fn erase_follows_get_and_the_destructor() {
        let safe = UnsafePolicy::AllFunctionsSafe;
        for lookup in [
            typed(&int(), &int(), None),
            typed(&int(), &string(), None),
            class_lookup(MappedClass::Unstated),
            class_lookup(MappedClass::Moved),
        ] {
            assert!(lookup.erase(&safe).is_ok());
        }
        let mut lookup = class_lookup(MappedClass::Unstated);
        if let MapLookup::Typed { get_withheld, .. } = &mut lookup {
            *get_withheld = Some(MapLookupRefusal::TransparentComparator);
        }
        assert!(matches!(
            lookup.erase(&safe),
            Err(MapLookupRefusal::TransparentComparator)
        ));
        assert!(matches!(
            class_lookup(MappedClass::Unstated)
                .erase(&UnsafePolicy::ReferencesWrappedAllFunctionsSafe),
            Err(MapLookupRefusal::WrappedReferences(
                WrappedMethods::TakingAKey
            ))
        ));
        assert!(matches!(
            MapLookup::Withheld(MapLookupRefusal::OtherValue("const int".to_string())).erase(&safe),
            Err(MapLookupRefusal::OtherValue(_))
        ));
    }

    /// Each key refusal names the keys both containers take.
    #[test]
    fn key_refusals_name_the_keys_of_their_container() {
        let keys = "iter and the methods taking a key are generated only for bool, built-in integer, enum and std::string keys";
        for container in [MapContainer::Ordered, MapContainer::Unordered] {
            for refusal in [
                MapLookupRefusal::FloatKey("float".to_string(), container),
                MapLookupRefusal::CharacterKey("char".to_string()),
                MapLookupRefusal::ContainerKey("std::vector<int>".to_string()),
                MapLookupRefusal::ClassOrEnumKey("K".to_string()),
                MapLookupRefusal::OtherKey("K".to_string()),
            ] {
                let text = refusal.to_string();
                assert!(text.contains(keys), "{text}");
            }
        }
        assert_eq!(
            MapLookupRefusal::ClassOrEnumKey("K".to_string()).to_string(),
            format!("the key type `K` is a class, or an enum autocxx does not generate; {keys}")
        );
        for refusal in [
            MapLookupRefusal::PointerKey("int*".to_string()),
            MapLookupRefusal::PointerValue("int*".to_string()),
            MapLookupRefusal::CharacterValue("char".to_string()),
            MapLookupRefusal::ContainerValue("std::vector<int>".to_string()),
            MapLookupRefusal::OtherValue("V".to_string()),
        ] {
            let text = refusal.to_string();
            assert!(!text.contains("yet"), "{text}");
            assert!(
                text.contains("iter and the methods taking a key are not generated"),
                "{text}"
            );
        }
        for refusal in [
            MapLookupRefusal::UserEnumOrdering("E".to_string()),
            MapLookupRefusal::UnknownEnumOrdering("E".to_string()),
            MapLookupRefusal::UserEnumEquality("E".to_string()),
            MapLookupRefusal::UnknownSpecializations("E".to_string()),
            MapLookupRefusal::SpecializedFunctor {
                key: "E".to_string(),
                specialization: FunctorSpecialization {
                    functor: StandardFunctor::Hash,
                    of_the_enum: true,
                },
            },
            MapLookupRefusal::SpecializedFunctor {
                key: "E".to_string(),
                specialization: FunctorSpecialization {
                    functor: StandardFunctor::EqualTo,
                    of_the_enum: false,
                },
            },
        ] {
            let text = refusal.to_string();
            assert!(text.contains("the methods taking a key are"), "{text}");
            assert!(!text.contains("so get is"), "{text}");
        }
    }

    /// `get`'s refusal comes before what `movable!` says.
    #[test]
    fn a_movable_class_value_follows_get() {
        let mut lookup = class_lookup(MappedClass::Moved);
        if let MapLookup::Typed { get_withheld, .. } = &mut lookup {
            *get_withheld = Some(MapLookupRefusal::TransparentComparator);
        }
        assert!(matches!(
            insertion(&lookup),
            Err(MapLookupRefusal::TransparentComparator)
        ));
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
            value_is_map: false,
            value_cpp: String::new(),
            deps: indexmap::IndexSet::default(),
            get_withheld: arguments.get_ok.err(),
            string_key: false,
            value_mut: arguments.value_mut,
            enum_key: None,
            value_enum: None,
            mapped_class: Box::new(MappedClass::Unstated),
            allocator_refusal: None,
        };
        assert!(matches!(
            insertion(&withheld),
            Err(MapLookupRefusal::UserComparator(_))
        ));
        assert!(matches!(
            typed(&int(), &int(), None).insertion(&UnsafePolicy::ReferencesWrappedAllFunctionsSafe),
            Err(MapLookupRefusal::WrappedReferences(
                WrappedMethods::TakingAKey
            ))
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

    /// `std::unordered_map<K, V, H, E>`, with `std::allocator` of its value
    /// type.
    fn unordered(key: &Type, value: &Type, hasher: &Type, equality: &Type) -> Type {
        unordered_with(key, value, hasher, equality, &value_allocator(key, value))
    }

    fn unordered_with(
        key: &Type,
        value: &Type,
        hasher: &Type,
        equality: &Type,
        allocator: &Type,
    ) -> Type {
        parse_quote! {
            root::std::unordered_map<#key, #value, #hasher, #equality, #allocator>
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

    fn transparent_equality() -> Type {
        parse_quote! {
            __bindgen_marker_CppName<root::std::equal_to<__bindgen_marker_CppName<::std::os::raw::c_void, "void">>, "std::equal_to<void>">
        }
    }

    /// A class named `c_void` is no `void`: its `std::equal_to` is a user key
    /// equality.
    #[test]
    fn a_class_named_c_void_is_not_transparent() {
        for (path, cpp) in [
            ("root::demo::c_void", "demo::c_void"),
            ("root::c_void", "c_void"),
        ] {
            let path: syn::Path = syn::parse_str(path).unwrap();
            let spelling = format!("std::equal_to<{cpp}>");
            let functor: Type =
                parse_quote! { root::std::equal_to<__bindgen_marker_CppName<#path, #cpp>> };
            assert!(!is_transparent(&functor, "equal_to"));
            let equality: Type = parse_quote! { __bindgen_marker_CppName<#functor, #spelling> };
            let arguments =
                unordered_arguments(&int(), &std_functor("hash", &int()), &equality).unwrap();
            assert!(matches!(
                arguments.get_ok,
                Err(MapLookupRefusal::UserKeyEquality(e)) if e == spelling
            ));
        }
        let void: Type = parse_quote! {
            root::std::equal_to<__bindgen_marker_CppName<::std::os::raw::c_void, "void">>
        };
        assert!(is_transparent(&void, "equal_to"));
    }

    /// A class named `c_void` is no `void` to the comparator check or the
    /// construction check either: `std::less` of it is a user comparator,
    /// and neither it nor `std::equal_to` of it is a standard functor.
    #[test]
    fn a_class_named_c_void_is_no_transparent_comparator() {
        for (path, cpp) in [
            ("root::demo::c_void", "demo::c_void"),
            ("root::c_void", "c_void"),
        ] {
            let path: syn::Path = syn::parse_str(path).unwrap();
            let argument: Type = parse_quote! { __bindgen_marker_CppName<#path, #cpp> };
            let comparator = less(&argument);
            assert!(matches!(
                comparator_refusal(&comparator),
                MapLookupRefusal::UserComparator(c) if c == format!("std::less<{cpp}>")
            ));
            for template in ["less", "equal_to"] {
                let template_ident = syn::Ident::new(template, proc_macro2::Span::call_site());
                let functor: Type = parse_quote! { root::std::#template_ident<#argument> };
                assert!(
                    !is_std_functor(&functor, template, "int"),
                    "{template}<{cpp}>"
                );
            }
        }
        let void: Type = parse_quote! {
            root::std::less<__bindgen_marker_CppName<::std::os::raw::c_void, "void">>
        };
        assert!(is_std_functor(&void, "less", "int"));
    }

    /// `std::equal_to<void>` withholds `get` with a reason of its own, after
    /// a hasher's; the key and mapped type are read as for any other map.
    #[test]
    fn unordered_map_with_transparent_equality_withholds_get() {
        for key in [int(), string()] {
            let arguments =
                unordered_arguments(&key, &std_functor("hash", &key), &transparent_equality())
                    .unwrap();
            assert_eq!(arguments.string_key, key == string());
            let refusal = arguments.get_ok.unwrap_err();
            assert!(matches!(refusal, MapLookupRefusal::TransparentKeyEquality));
            assert_eq!(
                refusal.to_string(),
                "the key equality is the transparent std::equal_to<void>; the methods taking a key are generated only for the default std::equal_to<Key>"
            );
        }
        let user: Type = parse_quote! { __bindgen_marker_CppName<root::H, "H"> };
        let arguments = unordered_arguments(&int(), &user, &transparent_equality()).unwrap();
        assert!(matches!(
            arguments.get_ok,
            Err(MapLookupRefusal::UserHasher(h)) if h == "H"
        ));
        let transparent_hash: Type = parse_quote! {
            __bindgen_marker_CppName<root::std::hash<__bindgen_marker_CppName<::std::os::raw::c_void, "void">>, "std::hash<void>">
        };
        let arguments =
            unordered_arguments(&int(), &transparent_hash, &std_functor("equal_to", &int()))
                .unwrap();
        assert!(matches!(
            arguments.get_ok,
            Err(MapLookupRefusal::UserHasher(h)) if h == "std::hash<void>"
        ));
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
        let text = refusal(&float, &int());
        assert!(
            text.ends_with("(NaN does not order under std::less)"),
            "{text}"
        );
    }

    fn class(cpp: &str) -> Type {
        let path: syn::Path = syn::parse_str(&format!("root::{cpp}")).unwrap();
        parse_quote! { __bindgen_marker_CppName<#path, #cpp> }
    }

    fn allocator() -> Type {
        parse_quote! { __bindgen_marker_CppName<root::std::allocator<::std::os::raw::c_int>, "std::allocator<int>"> }
    }

    fn ordered_new(
        key: &Type,
        value: &Type,
        comparator: &Type,
        allocator: &Type,
    ) -> MapConstruction {
        construction(
            &parse_quote! { root::std::map<#key, #value, #comparator, #allocator> },
            MapContainer::Ordered,
        )
    }

    fn unordered_new(key: &Type, value: &Type, hasher: &Type, equality: &Type) -> MapConstruction {
        construction(
            &unordered(key, value, hasher, equality),
            MapContainer::Unordered,
        )
    }

    fn default_unordered_new(key: &Type, value: &Type) -> MapConstruction {
        unordered_new(
            key,
            value,
            &std_functor("hash", key),
            &std_functor("equal_to", key),
        )
    }

    fn refusal_text(construction: MapConstruction) -> String {
        match construction {
            MapConstruction::Refused(refusal) => refusal.to_string(),
            other => panic!("not refused: {other:?}"),
        }
    }

    fn unsettled(construction: MapConstruction) -> MapConstructionChecks {
        match construction {
            MapConstruction::Unsettled(checks) => *checks,
            other => panic!("not unsettled: {other:?}"),
        }
    }

    /// The key and mapped type need not be ones `get` is generated over.
    #[test]
    fn standard_arguments_get_new_whatever_the_key_and_value() {
        let float: Type = parse_quote! { __bindgen_marker_CppName<f32, "float"> };
        let char_value: Type =
            parse_quote! { __bindgen_marker_CppName<::std::os::raw::c_char, "char"> };
        let pointer: Type =
            parse_quote! { __bindgen_marker_CppName<*mut ::std::os::raw::c_int, "int*"> };
        let vector_of_int: Type = parse_quote! {
            __bindgen_marker_CppName<root::std::vector<__bindgen_marker_CppName<::std::os::raw::c_int, "int">>, "std::vector<int>">
        };
        for (key, value) in [
            (int(), int()),
            (string(), string()),
            (float, char_value),
            (pointer, vector_of_int),
        ] {
            assert!(matches!(
                ordered_new(&key, &value, &less(&key), &allocator()),
                MapConstruction::Generated
            ));
            assert!(matches!(
                default_unordered_new(&key, &value),
                MapConstruction::Generated
            ));
        }
        let transparent_less: Type = parse_quote! {
            __bindgen_marker_CppName<root::std::less<__bindgen_marker_CppName<::std::os::raw::c_void, "void">>, "std::less<void>">
        };
        assert!(matches!(
            ordered_new(&int(), &int(), &transparent_less, &allocator()),
            MapConstruction::Generated
        ));
        for (key, value) in [(int(), int()), (string(), string())] {
            assert!(matches!(
                unordered_new(
                    &key,
                    &value,
                    &std_functor("hash", &key),
                    &transparent_equality()
                ),
                MapConstruction::Generated
            ));
        }
        let user = class("ByTens");
        assert!(refusal_text(unordered_new(
            &int(),
            &int(),
            &user,
            &transparent_equality()
        ))
        .starts_with("the hasher `ByTens` is not"));
    }

    #[test]
    fn other_comparators_hashers_equalities_and_allocators_refuse_new() {
        let user = class("ByDesc");
        let long: Type = parse_quote! { __bindgen_marker_CppName<::std::os::raw::c_long, "long"> };
        let key = int();
        for (construction, expected) in [
            (
                ordered_new(&key, &int(), &user, &allocator()),
                "the comparator `ByDesc` is not the standard library's default; autocxx cannot establish that it is default-constructible",
            ),
            (
                ordered_new(&key, &int(), &less(&long), &allocator()),
                "the comparator `std::less<long>` is not",
            ),
            (
                ordered_new(&key, &int(), &less(&key), &class("Pool")),
                "the allocator `Pool` is not",
            ),
            (
                unordered_new(&key, &int(), &user, &std_functor("equal_to", &key)),
                "the hasher `ByDesc` is not",
            ),
            (
                unordered_new(&key, &int(), &std_functor("hash", &long), &std_functor("equal_to", &key)),
                "the hasher `std::hash<long>` is not",
            ),
            (
                unordered_new(&key, &int(), &std_functor("hash", &key), &user),
                "the key equality `ByDesc` is not",
            ),
        ] {
            let text = refusal_text(construction);
            assert!(text.starts_with(expected), "{text}");
        }
    }

    #[test]
    fn classes_in_the_key_and_value_wait_for_analysis() {
        let k = class("ns::K");
        let v = class("V");
        let checks = unsettled(ordered_new(&k, &v, &less(&k), &allocator()));
        assert_eq!(
            checks.destroyed,
            [
                QualifiedName::new_from_cpp_name("ns::K"),
                QualifiedName::new_from_cpp_name("V")
            ]
        );
        assert_eq!(checks.hashed, []);
        let vector_of_v: Type = parse_quote! {
            __bindgen_marker_CppName<root::std::vector<__bindgen_marker_CppName<root::V, "V">>, "std::vector<V>">
        };
        let checks = unsettled(ordered_new(
            &int(),
            &vector_of_v,
            &less(&int()),
            &allocator(),
        ));
        assert_eq!(checks.destroyed, [QualifiedName::new_from_cpp_name("V")]);
        let checks = unsettled(default_unordered_new(&k, &int()));
        assert_eq!(
            checks.hashed,
            vec![(
                QualifiedName::new_from_cpp_name("ns::K"),
                "ns::K".to_string()
            )]
        );
        assert_eq!(
            checks.destroyed,
            [QualifiedName::new_from_cpp_name("ns::K")]
        );
    }

    /// A `std::pair` destroys its two members, and a `const T` destroys as a
    /// `T` does.
    #[test]
    fn pairs_and_const_types_destroy_what_they_hold() {
        let v = QualifiedName::new_from_cpp_name("V");
        let const_int: Type = parse_quote! {
            __bindgen_marker_CppName<__bindgen_marker_Const<::std::os::raw::c_int>, "const int">
        };
        let const_v: Type = parse_quote! {
            __bindgen_marker_CppName<__bindgen_marker_Const<root::V>, "const V">
        };
        let pair_of_ints: Type = parse_quote! {
            __bindgen_marker_CppName<root::std::pair<
                __bindgen_marker_CppName<::std::os::raw::c_int, "int">,
                __bindgen_marker_CppName<::std::os::raw::c_int, "int">,
            >, "std::pair<int, int>">
        };
        let pair_of_v: Type = parse_quote! {
            __bindgen_marker_CppName<root::std::pair<
                __bindgen_marker_CppName<root::std::basic_string<
                    __bindgen_marker_CppName<::std::os::raw::c_char, "char">
                >, "std::basic_string<char, std::char_traits<char>, std::allocator<char>>">,
                __bindgen_marker_CppName<__bindgen_marker_Const<root::V>, "const V">,
            >, "std::pair<std::string, const V>">
        };
        for value in [&const_int, &pair_of_ints] {
            assert!(matches!(
                ordered_new(&int(), value, &less(&int()), &allocator()),
                MapConstruction::Generated
            ));
            assert!(matches!(
                default_unordered_new(&int(), value),
                MapConstruction::Generated
            ));
        }
        for value in [&const_v, &pair_of_v] {
            let checks = unsettled(ordered_new(&int(), value, &less(&int()), &allocator()));
            assert_eq!(checks.destroyed, std::slice::from_ref(&v));
            let checks = unsettled(default_unordered_new(&int(), value));
            assert_eq!(checks.destroyed, std::slice::from_ref(&v));
        }
        assert!(matches!(
            ordered_new(&pair_of_ints, &int(), &less(&pair_of_ints), &allocator()),
            MapConstruction::Generated
        ));
        let text = refusal_text(default_unordered_new(&pair_of_ints, &int()));
        assert!(
            text.starts_with("the hasher `std::hash<std::pair<int, int>>` hashes `std::pair<int, int>`, which the standard library does not hash"),
            "{text}"
        );
        let in_pair = map_element(&int(), &pair_of_v);
        let checks = unsettled(ordered_new(&int(), &in_pair, &less(&int()), &allocator()));
        assert_eq!(checks.destroyed, [v]);
    }

    #[test]
    fn keys_and_values_of_unknown_destruction_refuse_new() {
        let user_template: Type = parse_quote! {
            __bindgen_marker_CppName<root::Box<__bindgen_marker_CppName<::std::os::raw::c_int, "int">>, "Box<int>">
        };
        let text = refusal_text(ordered_new(
            &int(),
            &user_template,
            &less(&int()),
            &allocator(),
        ));
        assert!(
            text.starts_with("dropping the map destroys its `Box<int>` entries, and autocxx cannot establish that C++ can destroy one"),
            "{text}"
        );
        let pair_of_template: Type = parse_quote! {
            __bindgen_marker_CppName<root::std::pair<
                __bindgen_marker_CppName<::std::os::raw::c_int, "int">,
                #user_template,
            >, "std::pair<int, Box<int>>">
        };
        let text = refusal_text(ordered_new(
            &int(),
            &pair_of_template,
            &less(&int()),
            &allocator(),
        ));
        assert!(
            text.starts_with("dropping the map destroys its `Box<int>` entries, and autocxx cannot establish that C++ can destroy one"),
            "{text}"
        );
        let vector_of_int: Type = parse_quote! {
            __bindgen_marker_CppName<root::std::vector<__bindgen_marker_CppName<::std::os::raw::c_int, "int">>, "std::vector<int>">
        };
        let text = refusal_text(default_unordered_new(&vector_of_int, &int()));
        assert!(
            text.starts_with("the hasher `std::hash<std::vector<int>>` hashes `std::vector<int>`, which the standard library does not hash"),
            "{text}"
        );
    }

    /// `std::map<K, V, std::less<K>, std::allocator<int>>` as a tuple element.
    fn map_element(key: &Type, value: &Type) -> Type {
        let spelling = format!("std::map<{}, {}>", spelling(key), spelling(value));
        let map = map(key, value, &less(key));
        parse_quote! { __bindgen_marker_CppName<#map, #spelling> }
    }

    /// A map as the mapped type is handed out pinned, never inserted, and
    /// erased where C++ may destroy one.
    #[test]
    fn a_map_value_is_looked_up_erased_and_not_inserted() {
        let inner = map_element(&string(), &int());
        let comparator = less(&int());
        let arguments =
            lookup_arguments(&map(&int(), &inner, &comparator), MapContainer::Ordered).unwrap();
        assert!(arguments.value_is_map);
        assert_eq!(arguments.value_mut, MutableValue::Pinned);
        assert_eq!(arguments.value.class, None);
        assert_eq!(
            &arguments.value.ty,
            super::cpp_name_parts(&inner).unwrap().0
        );
        let lookup = |mapped_class| MapLookup::Typed {
            key: Box::new(crate::minisyn::Type(arguments.key.ty.clone())),
            value: Box::new(crate::minisyn::Type(arguments.value.ty.clone())),
            value_class: None,
            value_is_map: true,
            value_cpp: arguments.value.cpp.clone(),
            deps: indexmap::IndexSet::default(),
            get_withheld: None,
            string_key: false,
            value_mut: arguments.value_mut,
            enum_key: None,
            value_enum: None,
            mapped_class: Box::new(mapped_class),
            allocator_refusal: None,
        };
        let safe = UnsafePolicy::AllFunctionsSafe;
        let destructible = lookup(MappedClass::Unstated);
        assert!(destructible.index_mut(&safe).is_ok());
        assert!(destructible.erase(&safe).is_ok());
        let text = insertion(&destructible).unwrap_err().to_string();
        assert_eq!(
            text,
            "the mapped type `std::map<std::basic_string<char, std::char_traits<char>, std::allocator<char>>, int>` is a map; try_insert and insert_or_assign are generated only for bool, built-in integer, floating-point, enum and std::string mapped types, as autocxx cannot establish whether a map can be moved into the map"
        );
        let undestroyable = lookup(MappedClass::Undestroyable {
            movable: false,
            why: "it is abstract".to_string(),
        });
        let text = undestroyable.erase(&safe).unwrap_err().to_string();
        assert!(
            text.starts_with("erase destroys the mapped value"),
            "{text}"
        );
        assert!(text.ends_with("it is abstract"), "{text}");
    }

    /// A map as the key is a container, and `get` is not generated over it.
    #[test]
    fn a_map_key_is_a_container() {
        let inner = map_element(&int(), &int());
        assert!(
            refusal(&inner, &int()).starts_with("the key type `std::map<int, int>` is a container")
        );
    }

    /// A mapped map's `new` asks what destroying a mapped map does: the
    /// classes it destroys, the keys `std::hash` hashes, and the functor and
    /// allocator classes it destroys with it. Those are never
    /// default-constructed, so need not be the standard library's; a
    /// specialization autocxx does not model is refused.
    #[test]
    fn a_map_value_passes_on_what_destroying_one_waits_for() {
        let v = class("V");
        let k = class("K");
        let functor = |class: &str, map: &str, role| super::DestroyedFunctor {
            class: QualifiedName::new_from_cpp_name(class),
            map: map.to_string(),
            role,
            ty: class.to_string(),
        };
        let inner = map_element(&int(), &v);
        let checks = unsettled(ordered_new(&int(), &inner, &less(&int()), &allocator()));
        assert_eq!(checks.destroyed, [QualifiedName::new_from_cpp_name("V")]);
        assert_eq!(checks.functors, []);
        let hashed = unordered(
            &k,
            &int(),
            &std_functor("hash", &k),
            &std_functor("equal_to", &k),
        );
        let hashed: Type =
            parse_quote! { __bindgen_marker_CppName<#hashed, "std::unordered_map<K, int>"> };
        let checks = unsettled(ordered_new(&int(), &hashed, &less(&int()), &allocator()));
        assert_eq!(checks.hashed, []);
        assert_eq!(
            checks.inner_hashed,
            vec![QualifiedName::new_from_cpp_name("K")]
        );
        let by_desc = class("ByDesc");
        let custom = map(&int(), &int(), &by_desc);
        let custom: Type =
            parse_quote! { __bindgen_marker_CppName<#custom, "std::map<int, int, ByDesc>"> };
        let checks = unsettled(ordered_new(&int(), &custom, &less(&int()), &allocator()));
        assert_eq!(checks.destroyed, []);
        assert_eq!(
            checks.functors,
            [functor(
                "ByDesc",
                "std::map<int, int, ByDesc>",
                "comparator"
            )]
        );
        let custom_of_v = map(&int(), &v, &by_desc);
        let custom_of_v: Type =
            parse_quote! { __bindgen_marker_CppName<#custom_of_v, "std::map<int, V, ByDesc>"> };
        let deeper = map_element(&int(), &custom_of_v);
        let checks = unsettled(ordered_new(&int(), &deeper, &less(&int()), &allocator()));
        assert_eq!(checks.destroyed, [QualifiedName::new_from_cpp_name("V")]);
        assert_eq!(
            checks.functors,
            [functor("ByDesc", "std::map<int, V, ByDesc>", "comparator")]
        );
        let pool = class("Pool");
        let pooled: Type = parse_quote! { root::std::map<#k, #v, #by_desc, #pool> };
        let pooled: Type =
            parse_quote! { __bindgen_marker_CppName<#pooled, "std::map<K, V, ByDesc, Pool>"> };
        let checks = unsettled(default_unordered_new(&int(), &pooled));
        assert_eq!(
            checks.destroyed,
            [
                QualifiedName::new_from_cpp_name("K"),
                QualifiedName::new_from_cpp_name("V")
            ]
        );
        assert_eq!(
            checks.functors,
            [
                functor("ByDesc", "std::map<K, V, ByDesc, Pool>", "comparator"),
                functor("Pool", "std::map<K, V, ByDesc, Pool>", "allocator"),
            ]
        );
        assert!(checks.hashed.is_empty() && checks.inner_hashed.is_empty());
        let long: Type = parse_quote! { __bindgen_marker_CppName<::std::os::raw::c_long, "long"> };
        for (hasher, equality, hashed, functors) in [
            (
                by_desc.clone(),
                std_functor("equal_to", &k),
                vec![],
                vec!["hasher"],
            ),
            (
                std_functor("hash", &k),
                by_desc,
                vec!["K"],
                vec!["key equality"],
            ),
            (
                std_functor("hash", &long),
                std_functor("equal_to", &long),
                vec![],
                vec![],
            ),
        ] {
            let user = unordered(&k, &int(), &hasher, &equality);
            let user: Type = parse_quote! { __bindgen_marker_CppName<#user, "std::unordered_map<K, int, H, E>"> };
            let checks = unsettled(ordered_new(&int(), &user, &less(&int()), &allocator()));
            assert_eq!(checks.destroyed, [QualifiedName::new_from_cpp_name("K")]);
            let hashed: Vec<_> = hashed
                .into_iter()
                .map(QualifiedName::new_from_cpp_name)
                .collect();
            assert_eq!(checks.inner_hashed, hashed);
            let roles: Vec<_> = checks.functors.iter().map(|f| f.role).collect();
            assert_eq!(roles, functors);
        }
        let less_long =
            less(&parse_quote! { __bindgen_marker_CppName<::std::os::raw::c_long, "long"> });
        let by_long = map(&int(), &int(), &less_long);
        let by_long: Type = parse_quote! {
            __bindgen_marker_CppName<#by_long, "std::map<int, int, std::less<long>>">
        };
        assert!(matches!(
            ordered_new(&int(), &by_long, &less(&int()), &allocator()),
            MapConstruction::Generated
        ));
        // `std::greater`, as any standard ordering function object, C++ can
        // destroy whatever it is specialized over.
        let greater: Type = parse_quote! {
            __bindgen_marker_CppName<root::std::greater<__bindgen_marker_CppName<::std::os::raw::c_int, "int">>, "std::greater<int>">
        };
        let descending = map(&int(), &int(), &greater);
        let descending: Type = parse_quote! {
            __bindgen_marker_CppName<#descending, "std::map<int, int, std::greater<int>>">
        };
        assert!(matches!(
            ordered_new(&int(), &descending, &less(&int()), &allocator()),
            MapConstruction::Generated
        ));
        let my_cmp: Type = parse_quote! {
            __bindgen_marker_CppName<root::MyCmp<__bindgen_marker_CppName<::std::os::raw::c_int, "int">>, "MyCmp<int>">
        };
        let templated = map(&int(), &int(), &my_cmp);
        let templated: Type = parse_quote! {
            __bindgen_marker_CppName<#templated, "std::map<int, int, MyCmp<int>>">
        };
        assert_eq!(
            refusal_text(ordered_new(&int(), &templated, &less(&int()), &allocator())),
            "destroying a `std::map<int, int, MyCmp<int>>` destroys its comparator `MyCmp<int>`, and autocxx cannot establish that C++ can destroy one: it is neither a class autocxx generates nor std::less, std::hash, std::equal_to or std::allocator"
        );
        let vector_of_int: Type = parse_quote! {
            __bindgen_marker_CppName<root::std::vector<__bindgen_marker_CppName<::std::os::raw::c_int, "int">>, "std::vector<int>">
        };
        let unhashable = unordered(
            &vector_of_int,
            &int(),
            &std_functor("hash", &vector_of_int),
            &std_functor("equal_to", &vector_of_int),
        );
        let unhashable: Type = parse_quote! {
            __bindgen_marker_CppName<#unhashable, "std::unordered_map<std::vector<int>, int>">
        };
        assert_eq!(
            refusal_text(ordered_new(&int(), &unhashable, &less(&int()), &allocator())),
            "the hasher `std::hash<std::vector<int>>` hashes `std::vector<int>`, which the standard library does not hash; autocxx cannot establish that it is enabled"
        );
    }

    #[test]
    fn analysis_settles_new() {
        let k = QualifiedName::new_from_cpp_name("K");
        let v = QualifiedName::new_from_cpp_name("V");
        let destroyed = MapConstructionChecks {
            destroyed: vec![k.clone(), v.clone()],
            ..Default::default()
        };
        assert!(matches!(
            settle_construction(&destroyed, |_| ClassFacts::Destructible),
            MapConstruction::Generated
        ));
        assert!(matches!(
            settle_construction(&destroyed, |class| if class == &v {
                ClassFacts::Enum(None)
            } else {
                ClassFacts::Destructible
            }),
            MapConstruction::Generated
        ));
        let text = refusal_text(settle_construction(&destroyed, |class| {
            if class == &v {
                ClassFacts::Other("it is abstract".to_string())
            } else {
                ClassFacts::Destructible
            }
        }));
        assert!(text.contains("destroys its `V` entries"), "{text}");
        assert!(text.ends_with("it is abstract"), "{text}");
        let hashed = MapConstructionChecks {
            destroyed: vec![k.clone()],
            hashed: vec![(k.clone(), "ns::Outer::K".to_string())],
            ..Default::default()
        };
        let less = FunctorSpecialization {
            functor: StandardFunctor::Less,
            of_the_enum: true,
        };
        assert!(matches!(
            settle_construction(&hashed, |_| ClassFacts::Enum(Some(vec![less]))),
            MapConstruction::Generated
        ));
        for (functor, of_the_enum, start) in [
            (StandardFunctor::Hash, true, "the hasher `std::hash<ns::Outer::K>` is a specialization the program declares; autocxx cannot establish that it is default-constructible"),
            (StandardFunctor::EqualTo, true, "the key equality `std::equal_to<ns::Outer::K>` is a specialization the program declares"),
            (StandardFunctor::Hash, false, "the hasher `std::hash<ns::Outer::K>` may be a partial specialization the program declares, which autocxx cannot rule out"),
        ] {
            let specialization = FunctorSpecialization {
                functor,
                of_the_enum,
            };
            let text = refusal_text(settle_construction(&hashed, |_| {
                ClassFacts::Enum(Some(vec![less, specialization]))
            }));
            assert!(text.starts_with(start), "{text}");
        }
        let text = refusal_text(settle_construction(&hashed, |_| ClassFacts::Enum(None)));
        assert!(
            text.starts_with("autocxx cannot establish whether std::hash<ns::Outer::K> or std::equal_to<ns::Outer::K> is a specialization the program declares"),
            "{text}"
        );
        let ordered = MapConstructionChecks {
            destroyed: vec![k.clone()],
            ordered: Some(Box::new((k.clone(), "ns::Outer::K".to_string()))),
            ..Default::default()
        };
        let hash = FunctorSpecialization {
            functor: StandardFunctor::Hash,
            of_the_enum: true,
        };
        for facts in [
            ClassFacts::Destructible,
            ClassFacts::Enum(Some(Vec::new())),
            ClassFacts::Enum(Some(vec![hash])),
        ] {
            assert!(matches!(
                settle_construction(&ordered, |_| facts.clone()),
                MapConstruction::Generated
            ));
        }
        for (of_the_enum, start) in [
            (true, "the comparator `std::less<ns::Outer::K>` is a specialization the program declares; autocxx cannot establish that it is default-constructible"),
            (false, "the comparator `std::less<ns::Outer::K>` may be a partial specialization the program declares"),
        ] {
            let less = FunctorSpecialization {
                functor: StandardFunctor::Less,
                of_the_enum,
            };
            let text = refusal_text(settle_construction(&ordered, |_| {
                ClassFacts::Enum(Some(vec![hash, less]))
            }));
            assert!(text.starts_with(start), "{text}");
        }
        let text = refusal_text(settle_construction(&ordered, |_| ClassFacts::Enum(None)));
        assert!(
            text.starts_with("autocxx cannot establish whether std::less<ns::Outer::K> is a specialization the program declares"),
            "{text}"
        );
        let text = refusal_text(settle_construction(&hashed, |_| ClassFacts::Destructible));
        assert_eq!(
            text,
            "the hasher `std::hash<K>` hashes `K`, which the standard library does not hash; autocxx cannot establish that it is enabled and default-constructible"
        );
        let inner_hashed = MapConstructionChecks {
            inner_hashed: vec![k],
            ..Default::default()
        };
        // Destroying a held map asks nothing of a specialization for its key.
        for facts in [
            ClassFacts::Enum(None),
            ClassFacts::Enum(Some(vec![
                FunctorSpecialization {
                    functor: StandardFunctor::Hash,
                    of_the_enum: true,
                },
                FunctorSpecialization {
                    functor: StandardFunctor::EqualTo,
                    of_the_enum: false,
                },
            ])),
        ] {
            assert!(matches!(
                settle_construction(&inner_hashed, |_| facts.clone()),
                MapConstruction::Generated
            ));
        }
        let text = refusal_text(settle_construction(&inner_hashed, |_| {
            ClassFacts::Destructible
        }));
        assert_eq!(
            text,
            "the hasher `std::hash<K>` hashes `K`, which the standard library does not hash; autocxx cannot establish that it is enabled"
        );
        let functors = MapConstructionChecks {
            functors: vec![super::DestroyedFunctor {
                class: QualifiedName::new_from_cpp_name("ByDesc"),
                map: "std::map<int, int, ByDesc>".to_string(),
                role: "comparator",
                ty: "ByDesc".to_string(),
            }],
            ..Default::default()
        };
        assert!(matches!(
            settle_construction(&functors, |_| ClassFacts::Destructible),
            MapConstruction::Generated
        ));
        for (facts, why) in [
            (
                ClassFacts::Other("nothing declares it".to_string()),
                "nothing declares it",
            ),
            (ClassFacts::Enum(None), "it is an enum"),
        ] {
            let text = refusal_text(settle_construction(&functors, |_| facts.clone()));
            assert_eq!(
                text,
                format!("destroying a `std::map<int, int, ByDesc>` destroys its comparator `ByDesc`, and autocxx cannot establish that C++ can destroy one: {why}")
            );
        }
    }

    #[test]
    fn new_fn_reads_a_settled_construction() {
        assert!(MapConstruction::Generated.new_fn().is_ok());
        let refusal = MapNewRefusal::Unreadable("m".to_string());
        assert_eq!(
            MapConstruction::Refused(refusal.clone()).new_fn(),
            Err(refusal)
        );
    }

    #[test]
    fn argument_count_follows_the_container() {
        let key = int();
        let four = map(&key, &int(), &less(&key));
        assert!(matches!(
            lookup_arguments(&four, MapContainer::Unordered),
            Err(MapLookupRefusal::OtherKey(..))
        ));
        let five = unordered(
            &key,
            &int(),
            &std_functor("hash", &key),
            &std_functor("equal_to", &key),
        );
        assert!(matches!(
            lookup_arguments(&five, MapContainer::Ordered),
            Err(MapLookupRefusal::OtherKey(..))
        ));
    }

    fn colour() -> Type {
        parse_quote! { __bindgen_marker_CppName<root::ns::Colour, "ns::Colour"> }
    }

    /// A class or enum keying either map is read as an enum and left for
    /// analysis to decide.
    #[test]
    fn a_class_key_waits_for_analysis() {
        let key = colour();
        let ordered = map(&key, &int(), &less(&key));
        let arguments = lookup_arguments(&ordered, MapContainer::Ordered).unwrap();
        assert_eq!(arguments.key.class.unwrap().to_cpp_name(), "ns::Colour");
        assert!(arguments.get_ok.is_ok());
        let (class, cpp) = key_class(&ordered, MapContainer::Ordered).unwrap();
        assert_eq!(class.to_cpp_name(), "ns::Colour");
        assert_eq!(cpp, "ns::Colour");
        assert_eq!(
            key_class(&map(&int(), &int(), &less(&int())), MapContainer::Ordered),
            None
        );
        let hashed = unordered(
            &key,
            &int(),
            &std_functor("hash", &key),
            &std_functor("equal_to", &key),
        );
        let (class, cpp) = key_class(&hashed, MapContainer::Unordered).unwrap();
        assert_eq!(class.to_cpp_name(), "ns::Colour");
        assert_eq!(cpp, "ns::Colour");
        let arguments = lookup_arguments(&hashed, MapContainer::Unordered).unwrap();
        assert_eq!(arguments.key.class.unwrap().to_cpp_name(), "ns::Colour");
        assert!(arguments.get_ok.is_ok());
    }

    /// The lookup a `std::map` keyed by `ns::Colour` with `comparator` gets
    /// before analysis.
    fn colour_keyed(comparator: &Type) -> MapLookup {
        unsettled_colour_key(&map(&colour(), &int(), comparator), MapContainer::Ordered)
    }

    /// The lookup a `std::unordered_map` keyed by `ns::Colour` with the
    /// standard hasher and key equality gets before analysis.
    fn colour_hashed() -> MapLookup {
        let key = colour();
        unsettled_colour_key(
            &unordered(
                &key,
                &int(),
                &std_functor("hash", &key),
                &std_functor("equal_to", &key),
            ),
            MapContainer::Unordered,
        )
    }

    fn unsettled_colour_key(map: &Type, container: MapContainer) -> MapLookup {
        let arguments = lookup_arguments(map, container).unwrap();
        MapLookup::KeyUnsettled {
            key: QualifiedName::new_from_cpp_name("ns::Colour"),
            key_cpp: "ns::Colour".to_string(),
            container,
            lookup: Box::new(MapLookup::Typed {
                key: Box::new(crate::minisyn::Type(arguments.key.ty)),
                value: Box::new(crate::minisyn::Type(arguments.value.ty)),
                value_class: None,
                value_is_map: false,
                value_cpp: arguments.value.cpp,
                deps: indexmap::IndexSet::default(),
                get_withheld: arguments.get_ok.err(),
                string_key: arguments.string_key,
                value_mut: arguments.value_mut,
                enum_key: None,
                value_enum: None,
                mapped_class: Box::new(MappedClass::Unstated),
                allocator_refusal: None,
            }),
        }
    }

    fn colour_enum() -> CopiedEnum {
        copied_enum(
            &syn::ItemEnum::into(parse_quote! {
                #[repr(i32)]
                #[derive(Clone, Hash, PartialEq, Eq)]
                pub enum Colour { Red = 0, Green = 1 }
            }),
            false,
            "ns::Colour".to_string(),
            "key type",
        )
        .unwrap()
    }

    fn enum_with(operators: &[ComparisonOperator]) -> KeyFacts {
        enum_specialized(operators, &[])
    }

    fn enum_specialized(
        operators: &[ComparisonOperator],
        specializations: &[(StandardFunctor, bool)],
    ) -> KeyFacts {
        KeyFacts::Enum {
            operators: Some(operators.to_vec()),
            specializations: Some(
                specializations
                    .iter()
                    .map(|&(functor, of_the_enum)| FunctorSpecialization {
                        functor,
                        of_the_enum,
                    })
                    .collect(),
            ),
            copied: Ok(colour_enum()),
        }
    }

    /// A `std::unordered_map` keyed by an enum gets every method a
    /// `std::map` keyed by it does, whatever ordering is declared over it.
    #[test]
    fn an_unordered_enum_key_gets_every_lookup() {
        let safe = UnsafePolicy::AllFunctionsSafe;
        for (operators, specializations) in [
            (&[][..], &[][..]),
            (
                &[ComparisonOperator::Less, ComparisonOperator::ThreeWay][..],
                &[
                    (StandardFunctor::Less, true),
                    (StandardFunctor::Less, false),
                ][..],
            ),
        ] {
            let settled = settle_key(
                colour_hashed(),
                &enum_specialized(operators, specializations),
            );
            assert!(settled.enum_key());
            let (get, iter) = settled.operations(&safe);
            assert!(get.is_ok());
            assert!(settled.index_mut(&safe).is_ok());
            assert_eq!(insertion(&settled).unwrap(), InsertedValue::ByValue);
            assert!(settled.erase(&safe).is_ok());
            assert!(iter.is_ok());
            assert_eq!(settled.copied(), (Some(&colour_enum()), None));
        }
    }

    /// What withholds the methods taking a key of each map keyed by an enum,
    /// and what does not; `iter` stands throughout.
    #[test]
    fn what_replaces_a_standard_functor_withholds_the_methods_taking_a_key() {
        use ComparisonOperator::{Equal, Less, NotEqual, ThreeWay};
        use StandardFunctor::{EqualTo, Hash};
        let safe = UnsafePolicy::AllFunctionsSafe;
        let ordered = || colour_keyed(&less(&colour()));
        let cases: Vec<(MapLookup, KeyFacts, Option<&str>)> = vec![
            (ordered(), enum_specialized(&[Equal], &[(Hash, true), (EqualTo, false)]), None),
            (ordered(), enum_specialized(&[], &[(StandardFunctor::Less, true)]), Some("the key type `ns::Colour` has a specialization of std::less the program declares, which replaces the standard library's std::less<Key>; autocxx cannot establish that it does not throw or how it orders keys, so the methods taking a key are generated only where the standard library's std::less<Key> is used")),
            (ordered(), enum_specialized(&[], &[(StandardFunctor::Less, false)]), Some("the program declares a partial specialization of std::less, or one over a type autocxx cannot read, which autocxx cannot rule out for the key type `ns::Colour` and which would replace the standard library's std::less<Key>, so the methods taking a key are not generated")),
            (ordered(), enum_specialized(&[Less], &[(StandardFunctor::Less, true)]), Some("the key type `ns::Colour` has a user-declared comparison operator")),
            (colour_hashed(), enum_specialized(&[NotEqual, Less, ThreeWay], &[]), None),
            (colour_hashed(), enum_specialized(&[Equal], &[]), Some("the key type `ns::Colour` has a user-declared operator==, which replaces the built-in operator== std::equal_to<Key> would call; autocxx cannot establish that it does not throw or that it agrees with std::hash<Key>, so the methods taking a key are generated only where the built-in comparison is used")),
            (colour_hashed(), enum_specialized(&[], &[(Hash, true)]), Some("the key type `ns::Colour` has a specialization of std::hash the program declares, which replaces the standard library's std::hash<Key>; autocxx cannot establish that it does not throw or how it hashes keys")),
            (colour_hashed(), enum_specialized(&[], &[(EqualTo, true)]), Some("the key type `ns::Colour` has a specialization of std::equal_to the program declares, which replaces the standard library's std::equal_to<Key>; autocxx cannot establish that it does not throw or how it compares keys")),
            (colour_hashed(), enum_specialized(&[], &[(Hash, false), (EqualTo, true)]), Some("the key type `ns::Colour` has a specialization of std::equal_to")),
            (colour_hashed(), enum_specialized(&[], &[(EqualTo, false)]), Some("the program declares a partial specialization of std::equal_to")),
            (colour_hashed(), KeyFacts::Enum { operators: Some(Vec::new()), specializations: None, copied: Ok(colour_enum()) }, Some("autocxx cannot establish whether the program declares a specialization of std::hash, std::less or std::equal_to for the key type `ns::Colour`, so the methods taking a key are not generated")),
            (colour_hashed(), KeyFacts::Enum { operators: None, specializations: Some(Vec::new()), copied: Ok(colour_enum()) }, Some("autocxx cannot establish whether the key type `ns::Colour` has a user-declared comparison operator")),
        ];
        for (unsettled, facts, withheld) in cases {
            let settled = settle_key(unsettled, &facts);
            let (get, iter) = settled.operations(&safe);
            assert!(iter.is_ok());
            match withheld {
                None => assert!(get.is_ok(), "{facts:?}"),
                Some(start) => {
                    let text = get.unwrap_err().to_string();
                    assert!(text.starts_with(start), "{text}");
                    for refusal in [
                        settled.index_mut(&safe).err(),
                        insertion(&settled).err(),
                        settled.erase(&safe).err(),
                    ] {
                        assert_eq!(refusal.unwrap().to_string(), text);
                    }
                }
            }
        }
    }

    /// Under `unsafe_references_wrapped` a `std::unordered_map` of an enum
    /// to an enum iterates, copying both out, as a `std::map` does, and
    /// withholds the methods taking a key.
    #[test]
    fn an_unordered_enum_to_enum_map_iterates_under_wrapped_references() {
        let key = colour();
        let unsettled = unsettled_colour_key(
            &unordered(
                &key,
                &colour(),
                &std_functor("hash", &key),
                &std_functor("equal_to", &key),
            ),
            MapContainer::Unordered,
        );
        let mut settled = settle_key(unsettled, &enum_with(&[]));
        if let MapLookup::Typed {
            value_class,
            value_enum,
            ..
        } = &mut settled
        {
            *value_class = None;
            *value_enum = Some(Box::new(colour_enum()));
        }
        let wrapped = UnsafePolicy::ReferencesWrappedAllFunctionsSafe;
        let (get, iter) = settled.operations(&wrapped);
        assert!(iter.is_ok());
        assert!(matches!(
            get,
            Err(MapLookupRefusal::WrappedReferences(
                WrappedMethods::TakingAKey
            ))
        ));
        assert_eq!(
            settled.copied(),
            (Some(&colour_enum()), Some(&colour_enum()))
        );
        let (get, iter) = settled.operations(&UnsafePolicy::AllFunctionsSafe);
        assert!(iter.is_ok());
        assert!(matches!(get, Err(MapLookupRefusal::EnumValue(..))));
        assert!(settled
            .get_copied(&UnsafePolicy::AllFunctionsSafe)
            .unwrap()
            .is_ok());
    }

    /// A class keying a `std::unordered_map` is refused as one keying a
    /// `std::map` is.
    #[test]
    fn a_class_key_of_an_unordered_map_is_refused_by_analysis() {
        let settled = settle_key(colour_hashed(), &KeyFacts::Other);
        assert!(!settled.enum_key());
        let (get, iter) = settled.operations(&UnsafePolicy::AllFunctionsSafe);
        for refusal in [get.unwrap_err(), iter.unwrap_err()] {
            assert!(refusal
                .to_string()
                .starts_with("the key type `ns::Colour` is a class, or an enum autocxx does not generate; iter and the methods taking a key are generated only for bool, built-in integer, enum and std::string keys"));
        }
    }

    #[test]
    fn an_enum_key_gets_every_lookup() {
        let safe = UnsafePolicy::AllFunctionsSafe;
        for operators in [
            &[][..],
            &[ComparisonOperator::Equal, ComparisonOperator::Greater][..],
        ] {
            let settled = settle_key(colour_keyed(&less(&colour())), &enum_with(operators));
            assert!(settled.enum_key());
            let (get, iter) = settled.operations(&safe);
            assert!(get.is_ok());
            assert!(settled.index_mut(&safe).is_ok());
            assert_eq!(insertion(&settled).unwrap(), InsertedValue::ByValue);
            assert!(settled.get_str(&safe).is_none());
            assert!(settled.get_copied(&safe).is_none());
            assert!(iter.is_ok());
            assert_eq!(settled.copied(), (Some(&colour_enum()), None));
        }
    }

    /// `iter` would have to hand out the key, and an enum without
    /// enumerators cannot be copied out; every other method stands.
    #[test]
    fn an_uncopyable_enum_key_withholds_iter_alone() {
        let safe = UnsafePolicy::AllFunctionsSafe;
        let refusal = MapLookupRefusal::UncopyableEnum {
            role: "key type",
            ty: "ns::Colour".to_string(),
            why: "it has no enumerators",
        };
        let settled = settle_key(
            colour_keyed(&less(&colour())),
            &KeyFacts::Enum {
                operators: Some(Vec::new()),
                specializations: Some(Vec::new()),
                copied: Err(refusal),
            },
        );
        assert!(settled.enum_key());
        let (get, iter) = settled.operations(&safe);
        assert!(get.is_ok());
        assert!(settled.takes_keys(&safe));
        assert_eq!(
            iter.unwrap_err().to_string(),
            "the key type `ns::Colour` is an enum; its Rust binding is a Rust enum, which cannot represent every value C++ may store, so no reference to one is handed out, and it cannot be copied out and checked either: it has no enumerators"
        );
        assert_eq!(settled.copied(), (None, None));
    }

    #[test]
    fn copied_enums_take_bindgens_repr_and_variants() {
        for (repr, expected) in [
            (quote::quote! { u8 }, EnumRepr::U8),
            (quote::quote! { i8 }, EnumRepr::I8),
            (quote::quote! { u16 }, EnumRepr::U16),
            (quote::quote! { i16 }, EnumRepr::I16),
            (quote::quote! { u32 }, EnumRepr::U32),
            (quote::quote! { i32 }, EnumRepr::I32),
            (quote::quote! { u64 }, EnumRepr::U64),
            (quote::quote! { i64 }, EnumRepr::I64),
        ] {
            let copied = copied_enum(
                &syn::ItemEnum::into(parse_quote! {
                    #[repr(#repr)]
                    pub enum E { A = 0, B = 2 }
                }),
                false,
                "E".to_string(),
                "mapped type",
            )
            .unwrap();
            assert_eq!(copied.repr, expected);
            assert_eq!(copied.repr.rust_name(), repr.to_string());
            assert_eq!(copied.variants, ["A", "B"]);
        }
        assert_eq!(EnumRepr::U8.cpp_name(), "::std::uint8_t");
        assert_eq!(EnumRepr::I64.cpp_name(), "::std::int64_t");
    }

    /// A newtype enum over `underlying` with `enumerators`.
    fn newtype_enum(
        enumerators: &[&str],
        underlying: EnumUnderlying,
        bitfield: bool,
    ) -> EnumDefinition {
        EnumDefinition {
            shape: EnumShape::Newtype {
                item: syn::ItemStruct::into(parse_quote! {
                    #[repr(transparent)]
                    pub struct E(pub u32);
                }),
                enumerators: enumerators
                    .iter()
                    .map(|e| syn::Ident::new(e, proc_macro2::Span::call_site()).into())
                    .collect(),
                bitfield,
            },
            underlying,
            layout: None,
            aliases: Vec::new(),
        }
    }

    #[test]
    fn copied_newtype_enums_are_checked_only_where_their_type_has_a_validity_domain() {
        let u32_enum = EnumUnderlying::Integer(EnumRepr::U32);
        for (definition, imported, construction, by_reference) in [
            (
                newtype_enum(&["A", "B"], u32_enum, false),
                false,
                EnumConstruction::Unchecked,
                true,
            ),
            (
                newtype_enum(&[], u32_enum, false),
                false,
                EnumConstruction::Unchecked,
                true,
            ),
            (
                newtype_enum(&["A"], u32_enum, false),
                true,
                EnumConstruction::CheckedConstants,
                false,
            ),
            (
                newtype_enum(&["A"], u32_enum, true),
                true,
                EnumConstruction::Unchecked,
                false,
            ),
            (
                newtype_enum(&["No", "Yes"], EnumUnderlying::Bool, false),
                false,
                EnumConstruction::CheckedConstants,
                false,
            ),
        ] {
            let copied =
                copied_enum(&definition, imported, "E".to_string(), "mapped type").unwrap();
            assert_eq!(copied.construction, construction, "{definition:?}");
            assert_eq!(copied.by_reference, by_reference, "{definition:?}");
            assert_eq!(Some(copied.repr), definition.underlying.repr());
            assert_eq!(copied.variants.len(), definition.enumerators().len());
        }
        let refusal = copied_enum(
            &newtype_enum(&[], EnumUnderlying::Bool, false),
            false,
            "E".to_string(),
            "key type",
        )
        .unwrap_err();
        assert_eq!(
            refusal.to_string(),
            "the key type `E` is an enum which cannot be copied out: its values are checked against its enumerators, and it has none"
        );
    }

    #[test]
    fn enums_which_cannot_be_copied_are_refused() {
        for (item, why) in [
            (
                parse_quote! {
                    #[repr(u32)]
                    pub enum E { __bindgen_cannot_repr_c_on_empty_enum = 0, }
                },
                "it has no enumerators",
            ),
            (
                parse_quote! { #[repr(u32)] pub enum E {} },
                "it has no enumerators",
            ),
            (
                parse_quote! { pub enum E { A = 0 } },
                "its Rust binding has no integer representation",
            ),
            (
                parse_quote! { #[repr(usize)] pub enum E { A = 0 } },
                "its Rust binding has no integer representation",
            ),
            (
                parse_quote! { #[repr(u8)] pub enum E { A(u8) } },
                "its Rust binding has variants with fields",
            ),
        ] {
            let item: syn::ItemEnum = item;
            let refusal =
                copied_enum(&item.into(), false, "E".to_string(), "mapped type").unwrap_err();
            assert!(
                refusal
                    .to_string()
                    .starts_with("the mapped type `E` is an enum;"),
                "{refusal}"
            );
            assert!(refusal.to_string().ends_with(why), "{refusal}");
        }
    }

    /// A map of `int` to the enum `ns::Colour`, as analysis settles it.
    fn colour_valued() -> MapLookup {
        let mut lookup = typed(&int(), &colour(), None);
        if let MapLookup::Typed { value_enum, .. } = &mut lookup {
            *value_enum = Some(Box::new(colour_enum()));
        }
        lookup
    }

    /// Under `unsafe_references_wrapped` the methods taking a key are
    /// withheld, and `iter` wherever it hands out a reference, each saying
    /// why; over enums on both sides `iter` copies both and is generated. The
    /// comparator, hasher and key equality refusals name the methods taking a
    /// key, and never `iter`, which they leave.
    #[test]
    fn withheld_methods_are_named_by_what_withholds_them() {
        let wrapped = UnsafePolicy::ReferencesWrappedAllFunctionsSafe;
        let prefix = "the unsafe_references_wrapped safety policy passes C++ references between Rust and C++ as CppRef, and ";
        let ints = typed(&int(), &int(), None);
        let (get, iter) = ints.operations(&wrapped);
        assert_eq!(
            get.unwrap_err().to_string(),
            format!("{prefix}the methods taking a key take it as a plain Rust reference: `&K`, or for a std::string key an autocxx::StringParam, which only references implement")
        );
        assert_eq!(
            iter.unwrap_err().to_string(),
            format!("{prefix}iter hands out references into the map as plain Rust references")
        );
        let valued = colour_valued();
        let (_, iter) = valued.operations(&wrapped);
        assert!(matches!(
            iter,
            Err(MapLookupRefusal::WrappedReferences(WrappedMethods::Iter))
        ));
        let mut both = colour_valued();
        if let MapLookup::Typed { enum_key, .. } = &mut both {
            *enum_key = Some(Box::new(Ok(colour_enum())));
        }
        let (get, iter) = both.operations(&wrapped);
        assert!(matches!(
            get,
            Err(MapLookupRefusal::WrappedReferences(
                WrappedMethods::TakingAKey
            ))
        ));
        assert!(iter.is_ok());
        assert_eq!(both.copied(), (Some(&colour_enum()), Some(&colour_enum())));
        assert!(matches!(
            both.get_copied(&wrapped),
            Some(Err(MapLookupRefusal::WrappedReferences(
                WrappedMethods::TakingAKey
            )))
        ));
        assert!(both.erase(&wrapped).is_err());
        assert!(both.insertion(&wrapped).is_err());
        let mut uncopyable_key = colour_valued();
        if let MapLookup::Typed { enum_key, .. } = &mut uncopyable_key {
            *enum_key = Some(Box::new(Err(MapLookupRefusal::UncopyableEnum {
                role: "key type",
                ty: "ns::Colour".to_string(),
                why: "it has no enumerators",
            })));
        }
        assert!(matches!(
            uncopyable_key.operations(&wrapped).1,
            Err(MapLookupRefusal::WrappedReferences(WrappedMethods::Iter))
        ));
        for refusal in [
            MapLookupRefusal::TransparentComparator,
            MapLookupRefusal::UserComparator("C".to_string()),
            MapLookupRefusal::UserHasher("H".to_string()),
            MapLookupRefusal::UserKeyEquality("E".to_string()),
            MapLookupRefusal::TransparentKeyEquality,
        ] {
            let text = refusal.to_string();
            assert!(
                text.contains("the methods taking a key are generated only for the default"),
                "{text}"
            );
            assert!(!text.contains("get is") && !text.contains("iter"), "{text}");
        }
        assert_eq!(
            MapLookupRefusal::UninsertableClass {
                value: "V".to_string(),
                why: "it is abstract".to_string(),
            }
            .to_string(),
            "the mapped type `V` is a class autocxx cannot move into the map, so try_insert and insert_or_assign are not generated: it is abstract"
        );
    }

    /// No reference to an enum value: `get` and `index_mut` are stubs,
    /// `get_copied` and `iter` copy it out, and it is inserted by value.
    #[test]
    fn an_enum_value_is_copied_out() {
        let safe = UnsafePolicy::AllFunctionsSafe;
        let lookup = colour_valued();
        let (get, iter) = lookup.operations(&safe);
        let refusal = get.unwrap_err();
        assert!(matches!(&refusal, MapLookupRefusal::EnumValue(v, _) if v == "ns::Colour"));
        assert_eq!(
            refusal.to_string(),
            "the mapped type `ns::Colour` is an enum; its Rust binding is a Rust enum, which cannot represent every value C++ may store, so no reference to it is handed out: get_copied copies the value out and checks it"
        );
        assert!(matches!(
            lookup.index_mut(&safe),
            Err(MapLookupRefusal::EnumValue(..))
        ));
        assert!(iter.is_ok());
        assert_eq!(lookup.copied(), (None, Some(&colour_enum())));
        let (_, _, copied) = lookup.get_copied(&safe).unwrap().unwrap();
        assert_eq!(copied, &colour_enum());
        assert!(lookup.takes_keys(&safe));
        assert_eq!(insertion(&lookup).unwrap(), InsertedValue::ByValue);
        assert!(lookup.get_str(&safe).is_none());
        assert!(matches!(
            lookup.get_copied(&UnsafePolicy::ReferencesWrappedAllFunctionsSafe),
            Some(Err(MapLookupRefusal::WrappedReferences(
                WrappedMethods::TakingAKey
            )))
        ));
        assert!(typed(&int(), &int(), None).get_copied(&safe).is_none());
    }

    /// `get_copied` gives the comparator's reason where `get` would.
    #[test]
    fn get_copied_follows_the_comparator() {
        let user: Type = parse_quote! { __bindgen_marker_CppName<root::ByDesc, "ByDesc"> };
        let arguments =
            lookup_arguments(&map(&int(), &colour(), &user), MapContainer::Ordered).unwrap();
        let lookup = MapLookup::Typed {
            key: Box::new(crate::minisyn::Type(arguments.key.ty)),
            value: Box::new(crate::minisyn::Type(arguments.value.ty)),
            value_class: None,
            value_is_map: false,
            value_cpp: arguments.value.cpp,
            deps: indexmap::IndexSet::default(),
            get_withheld: arguments.get_ok.err(),
            string_key: false,
            value_mut: arguments.value_mut,
            enum_key: None,
            value_enum: Some(Box::new(colour_enum())),
            mapped_class: Box::new(MappedClass::Unstated),
            allocator_refusal: None,
        };
        let safe = UnsafePolicy::AllFunctionsSafe;
        assert!(matches!(
            lookup.get_copied(&safe),
            Some(Err(MapLookupRefusal::UserComparator(_)))
        ));
        assert!(matches!(
            lookup.operations(&safe).0,
            Err(MapLookupRefusal::UserComparator(_))
        ));
        assert!(lookup.operations(&safe).1.is_ok());
        assert!(!lookup.takes_keys(&safe));
    }

    /// An enum key settled over an enum value copies both out of `iter`.
    #[test]
    fn an_enum_key_and_value_are_both_copied() {
        let arguments = lookup_arguments(
            &map(&colour(), &colour(), &less(&colour())),
            MapContainer::Ordered,
        )
        .unwrap();
        let unsettled = MapLookup::KeyUnsettled {
            key: QualifiedName::new_from_cpp_name("ns::Colour"),
            key_cpp: "ns::Colour".to_string(),
            container: MapContainer::Ordered,
            lookup: Box::new(MapLookup::Typed {
                key: Box::new(crate::minisyn::Type(arguments.key.ty)),
                value: Box::new(crate::minisyn::Type(arguments.value.ty)),
                value_class: None,
                value_is_map: false,
                value_cpp: arguments.value.cpp,
                deps: indexmap::IndexSet::default(),
                get_withheld: None,
                string_key: false,
                value_mut: arguments.value_mut,
                enum_key: None,
                value_enum: Some(Box::new(colour_enum())),
                mapped_class: Box::new(MappedClass::Unstated),
                allocator_refusal: None,
            }),
        };
        let settled = settle_key(unsettled, &enum_with(&[]));
        assert_eq!(
            settled.copied(),
            (Some(&colour_enum()), Some(&colour_enum()))
        );
        assert!(settled
            .get_copied(&UnsafePolicy::AllFunctionsSafe)
            .unwrap()
            .is_ok());
    }

    #[test]
    fn a_user_ordering_of_an_enum_key_withholds_get() {
        for operator in [ComparisonOperator::Less, ComparisonOperator::ThreeWay] {
            let settled = settle_key(
                colour_keyed(&less(&colour())),
                &enum_with(&[ComparisonOperator::Equal, operator]),
            );
            let refusal = settled
                .operations(&UnsafePolicy::AllFunctionsSafe)
                .0
                .unwrap_err();
            assert!(matches!(&refusal, MapLookupRefusal::UserEnumOrdering(k) if k == "ns::Colour"));
            assert!(refusal
                .to_string()
                .starts_with("the key type `ns::Colour` has a user-declared comparison operator"));
            assert!(matches!(
                insertion(&settled),
                Err(MapLookupRefusal::UserEnumOrdering(_))
            ));
            assert!(settled
                .operations(&UnsafePolicy::AllFunctionsSafe)
                .1
                .is_ok());
        }
    }

    /// Nothing reported the enum, so nothing says what compares it.
    #[test]
    fn an_unreported_enum_key_withholds_get() {
        let settled = settle_key(
            colour_keyed(&less(&colour())),
            &KeyFacts::Enum {
                operators: None,
                specializations: None,
                copied: Ok(colour_enum()),
            },
        );
        assert!(matches!(
            settled.operations(&UnsafePolicy::AllFunctionsSafe).0,
            Err(MapLookupRefusal::UnknownEnumOrdering(k)) if k == "ns::Colour"
        ));
    }

    /// A member enum key's messages name it as C++ does, not as analysis
    /// flattened it.
    #[test]
    fn a_copied_key_takes_the_maps_spelling() {
        let mut unsettled = colour_keyed(&less(&colour()));
        if let MapLookup::KeyUnsettled { key_cpp, .. } = &mut unsettled {
            *key_cpp = "ns::Outer::Colour".to_string();
        }
        let settled = settle_key(unsettled, &enum_with(&[]));
        assert_eq!(settled.copied().0.unwrap().cpp, "ns::Outer::Colour");
        let refusal = MapLookupRefusal::UncopyableEnum {
            role: "key type",
            ty: "ns::Outer_Colour".to_string(),
            why: "it has no enumerators",
        };
        assert!(matches!(
            super::spelled_as(&Err(refusal), "ns::Outer::Colour"),
            Err(MapLookupRefusal::UncopyableEnum { ty, .. }) if ty == "ns::Outer::Colour"
        ));
    }

    /// The comparator's reason comes first.
    #[test]
    fn a_user_comparator_outranks_a_user_ordering() {
        let user: Type = parse_quote! { __bindgen_marker_CppName<root::ByDesc, "ByDesc"> };
        let settled = settle_key(colour_keyed(&user), &enum_with(&[ComparisonOperator::Less]));
        assert!(matches!(
            settled.operations(&UnsafePolicy::AllFunctionsSafe).0,
            Err(MapLookupRefusal::UserComparator(c)) if c == "ByDesc"
        ));
    }

    #[test]
    fn a_class_key_is_refused_by_analysis() {
        let settled = settle_key(colour_keyed(&less(&colour())), &KeyFacts::Other);
        assert!(!settled.enum_key());
        let (get, iter) = settled.operations(&UnsafePolicy::AllFunctionsSafe);
        for refusal in [get.unwrap_err(), iter.unwrap_err()] {
            assert!(refusal
                .to_string()
                .starts_with("the key type `ns::Colour` is a class, or an enum autocxx does not generate; iter and the methods taking a key are generated only for bool, built-in integer, enum and std::string keys"));
        }
    }

    /// A refusal found before the key was settled stands for an enum key.
    #[test]
    fn a_withheld_lookup_over_an_enum_key_stays_withheld() {
        let unsettled = MapLookup::KeyUnsettled {
            key: QualifiedName::new_from_cpp_name("ns::Colour"),
            key_cpp: "ns::Colour".to_string(),
            container: MapContainer::Ordered,
            lookup: Box::new(MapLookup::Withheld(MapLookupRefusal::CharacterValue(
                "char".to_string(),
            ))),
        };
        assert!(matches!(
            settle_key(unsettled, &enum_with(&[])),
            MapLookup::Withheld(MapLookupRefusal::CharacterValue(_))
        ));
    }
}
