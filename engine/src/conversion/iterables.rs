// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! What iteration one block generates: each range `iterable!` asked for,
//! accepted or refused against what analysis made of it, and each standard
//! container in [`super::std_containers`]'s table, which iterates with no
//! directive where nothing withholds it; and the accessors of each
//! `std::pair`.

use crate::conversion::refusal::Note;
use autocxx_parser::{IncludeCppConfig, UnsafePolicy};
use indexmap::map::IndexMap;
use indexmap::set::IndexSet as HashSet;
use syn::Type;

use super::{
    analysis::{
        bridge_type_names::BridgeTypeNames,
        fun::{FnKind, FnPhase},
        map_lookup::{destructible, is_enum, mapped_class, IMPORTED},
        tdef::inert_instantiable_concrete_types,
    },
    api::{Api, HolderSurface, ImportedDefinition, InsertedValue, MappedClass, TypeKind},
    apivec::ApiVec,
    convert_error::ErrorContextType,
    generated_names,
    iterable_probe::{Discovery, FoundRange},
    std_containers::{
        ClassValue, ContainerElement, LookupKey, Mutator, StdContainer, StdContainerFacts,
        Withheld, C_INTEGERS,
    },
    ConvertErrorFromCpp,
};
use crate::known_types::known_types;
use crate::types::QualifiedName;

/// The Rust primitives an element may be.
const PRIMITIVES: &[&str] = &[
    "bool", "i8", "u8", "i16", "u16", "i32", "u32", "i64", "u64", "isize", "usize", "f32", "f64",
];

/// Why a range is iterated.
#[derive(Debug)]
pub enum IterableOrigin {
    /// The first `iterable!` request which resolved to this range, as
    /// written.
    Requested(String),
    /// A standard container in the table.
    Automatic(StdContainer),
}

/// One range iteration is generated for.
#[derive(Debug)]
pub struct IterableEntry {
    pub(crate) origin: IterableOrigin,
    /// The range.
    pub(crate) range: QualifiedName,
    /// The element type, converted.
    pub(crate) item: Type,
    /// The C++ struct the shims walk the range with, the function starting a
    /// walk and the one taking a step: C++ names, and the bridge's.
    pub(crate) cursor: String,
    pub(crate) iter: String,
    pub(crate) next: String,
    /// The Rust iterator type, beside the range in its namespace's mod.
    pub(crate) iterator: String,
    /// Whether the range has `len`, which makes the iterator exact.
    pub(crate) sized: bool,
}

/// An operation autocxx adds to a standard container with no directive,
/// withheld, and why.
#[derive(Debug)]
pub struct WithheldOperation {
    /// The Rust method.
    pub(crate) method: &'static str,
    pub(crate) why: Withheld,
}

/// The ranges one block generates iteration for, each once, and the
/// operations withheld from standard containers in the table.
#[derive(Debug, Default)]
pub struct Iterables {
    entries: Vec<IterableEntry>,
    withheld: IndexMap<QualifiedName, Vec<WithheldOperation>>,
    sizes: IndexMap<QualifiedName, ContainerSize>,
    accessors: IndexMap<QualifiedName, PairAccessors>,
    lookups: IndexMap<QualifiedName, ContainerLookup>,
    mutations: IndexMap<QualifiedName, ContainerMutation>,
    constructions: IndexMap<QualifiedName, ContainerNew>,
}

/// `new` of a standard container.
#[derive(Debug)]
pub struct ContainerNew {
    pub(crate) container: StdContainer,
    /// The C++ function behind it: its C++ name, and the bridge's.
    pub(crate) shim: String,
}

/// The methods changing a standard container generated for it, each with
/// its shims.
#[derive(Debug)]
pub struct ContainerMutation {
    pub(crate) container: StdContainer,
    /// The key or the element the methods taking one take, converted, and
    /// how: a `std::string` by reference, so that each such method has a
    /// shim taking a Rust string beside it, or a class moved in.
    pub(crate) operand: Option<(Type, InsertedValue)>,
    /// A multimap's mapped value as `insert` takes it, as for `operand`.
    pub(crate) mapped: Option<(Type, InsertedValue)>,
    /// The C++ spelling of the class `movable!` names which the element or
    /// mapped value is, where it is moved in.
    pub(crate) moved: Option<String>,
    pub(crate) mutators: Vec<(Mutator, MutatorShims)>,
}

/// The C++ functions behind one method changing a container: C++ names, and
/// the bridge's.
#[derive(Debug)]
pub struct MutatorShims {
    /// Taking each `std::string` as one.
    pub(crate) shim: String,
    /// Taking the key or the element as a Rust string.
    pub(crate) str_shim: Option<String>,
    /// Taking a multimap's mapped value as a Rust string, and the key as
    /// `shim` does.
    pub(crate) str_value_shim: Option<String>,
    /// Taking the key and the mapped value as Rust strings.
    pub(crate) str_str_value_shim: Option<String>,
}

/// What a method changing a container takes, converted.
#[derive(Debug, Clone, Default)]
pub struct MutatorOperands {
    /// The key or the element, for a method taking one.
    pub(crate) operand: Option<LookupKey>,
    /// A multimap's mapped value, for `insert`.
    pub(crate) mapped: Option<LookupKey>,
}

/// The methods taking a key generated for a keyed container, each where it
/// is.
#[derive(Debug)]
pub struct ContainerLookup {
    pub(crate) container: StdContainer,
    /// The key, converted.
    pub(crate) key: Type,
    /// Whether the key is `std::string`, so that each method has a shim
    /// taking a Rust string beside it.
    pub(crate) string: bool,
    pub(crate) contains: Option<KeyedShim>,
    pub(crate) count: Option<KeyedShim>,
    pub(crate) get_all: Option<GetAll>,
}

/// `get_all` of a keyed container which may hold a key more than once.
#[derive(Debug)]
pub struct GetAll {
    /// Starting a walk over the elements with the key, with the cursor and
    /// `next` of the container's iteration.
    pub(crate) shim: KeyedShim,
    /// The Rust iterator type, beside the container in its namespace's mod.
    pub(crate) iterator: String,
    /// The container's iteration's cursor and `next`, and the element.
    pub(crate) cursor: String,
    pub(crate) next: String,
    pub(crate) item: Type,
}

/// The C++ functions behind one method taking a key: C++ names, and the
/// bridge's.
#[derive(Debug)]
pub struct KeyedShim {
    /// Taking the key as `key_type`.
    pub(crate) shim: String,
    /// Taking a Rust string, for a `std::string` key.
    pub(crate) str_shim: Option<String>,
}

/// The accessors generated for a pair, each where it is.
#[derive(Debug)]
pub struct PairAccessors {
    pub(crate) first: Option<PairAccessor>,
    pub(crate) second: Option<PairAccessor>,
}

impl PairAccessors {
    /// Each accessor generated, with the member it hands out.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&'static str, &PairAccessor)> {
        [("first", &self.first), ("second", &self.second)]
            .into_iter()
            .filter_map(|(member, accessor)| Some((member, accessor.as_ref()?)))
    }
}

/// One accessor of a pair.
#[derive(Debug)]
pub struct PairAccessor {
    /// The C++ function behind it: its C++ name, and the bridge's.
    pub(crate) shim: String,
    /// The member's type, converted.
    pub(crate) member: Type,
}

impl Iterables {
    pub(crate) const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &IterableEntry> {
        self.entries.iter()
    }

    /// The entry for `range`, if iteration is generated for it.
    pub(crate) fn for_range(&self, range: &QualifiedName) -> Option<&IterableEntry> {
        self.entries.iter().find(|entry| &entry.range == range)
    }

    /// Each standard container given `len` or `is_empty`, with their shims.
    pub(crate) fn sizes(&self) -> impl Iterator<Item = (&QualifiedName, &ContainerSize)> {
        self.sizes.iter()
    }

    /// The shims behind `range`'s `len` and `is_empty`, where it has either.
    pub(crate) fn size_of(&self, range: &QualifiedName) -> Option<&ContainerSize> {
        self.sizes.get(range)
    }

    /// Each pair given `first` or `second`, with their shims.
    pub(crate) fn accessors(&self) -> impl Iterator<Item = (&QualifiedName, &PairAccessors)> {
        self.accessors.iter()
    }

    /// The accessors of the pair `pair`, where it has either.
    pub(crate) fn accessors_of(&self, pair: &QualifiedName) -> Option<&PairAccessors> {
        self.accessors.get(pair)
    }

    /// Each keyed container given a method taking a key, with their shims.
    pub(crate) fn lookups(&self) -> impl Iterator<Item = (&QualifiedName, &ContainerLookup)> {
        self.lookups.iter()
    }

    /// The methods taking a key generated for `range`, where it has any.
    pub(crate) fn lookup_of(&self, range: &QualifiedName) -> Option<&ContainerLookup> {
        self.lookups.get(range)
    }

    /// Each standard container given a method changing it, with their
    /// shims.
    pub(crate) fn mutations(&self) -> impl Iterator<Item = (&QualifiedName, &ContainerMutation)> {
        self.mutations.iter()
    }

    /// The methods changing `range` generated for it, where it has any.
    pub(crate) fn mutation_of(&self, range: &QualifiedName) -> Option<&ContainerMutation> {
        self.mutations.get(range)
    }

    /// Each standard container given `new`, with its shim: its C++ name, and
    /// the bridge's.
    pub(crate) fn constructions(&self) -> impl Iterator<Item = (&QualifiedName, &ContainerNew)> {
        self.constructions.iter()
    }

    /// `range`'s `new`, where it has one.
    pub(crate) fn construction_of(&self, range: &QualifiedName) -> Option<&ContainerNew> {
        self.constructions.get(range)
    }

    /// What is withheld from the standard container or pair `range`.
    pub(crate) fn withheld(&self, range: &QualifiedName) -> &[WithheldOperation] {
        self.withheld.get(range).map_or(&[], Vec::as_slice)
    }
}

/// The operations a standard container in the table gets with no
/// directive, each with its reason where withheld.
#[derive(Debug)]
pub struct AutomaticOperations {
    pub(crate) container: StdContainer,
    /// `iter`, with the element it hands out.
    pub(crate) iteration: Result<Type, Withheld>,
    /// `len`, over `size()`.
    pub(crate) len: Result<(), Withheld>,
    /// `is_empty`, over `empty()`.
    pub(crate) is_empty: Result<(), Withheld>,
    /// `contains`, over `find`, with the key it takes; `None` for a container
    /// which finds nothing by key.
    pub(crate) contains: Option<Result<LookupKey, Withheld>>,
    /// `count`, over `count`, with the key it takes; `None` but for a keyed
    /// container which may hold a key more than once.
    pub(crate) count: Option<Result<LookupKey, Withheld>>,
    /// `get_all`, over `equal_range`, with the key it takes; `None` as for
    /// `count`.
    pub(crate) get_all: Option<Result<LookupKey, Withheld>>,
    /// Each method changing the container, with what it takes.
    pub(crate) mutators: Vec<(Mutator, Result<MutatorOperands, Withheld>)>,
    /// `new`, which value-initializes an empty container on the C++ heap.
    pub(crate) new: Result<(), Withheld>,
}

/// The C++ functions behind a standard container's `len` and `is_empty`,
/// each where it is generated: C++ names, and the bridge's.
#[derive(Debug)]
pub struct ContainerSize {
    pub(crate) len: Option<String>,
    pub(crate) is_empty: Option<String>,
}

/// Whether the concrete type `api` gets the operations autocxx adds to a
/// standard container with no directive, and which. `None` for any type
/// outside [`super::std_containers`]'s table. Every reason one is withheld
/// is decided here.
pub fn automatic_operations(
    api: &Api<FnPhase>,
    apis: &ApiVec<FnPhase>,
    policy: &UnsafePolicy,
) -> Option<AutomaticOperations> {
    let Api::ConcreteType {
        std_container: Some(facts),
        incomplete_argument,
        ..
    } = api
    else {
        return None;
    };
    if facts.container == StdContainer::Pair {
        return None;
    }
    let range = api.name();
    let iteration = (|| {
        let element = facts.element.as_ref().map_err(Clone::clone)?;
        if let Some(argument) = incomplete_argument {
            return Err(Withheld::IncompleteArgument(argument.to_cpp_name()));
        }
        let item: Type = (*element.ty).clone().into();
        if let Some(why) = element_name(&item).and_then(|name| unstorable(&name, apis)) {
            return Err(Withheld::UnstorableElement(element.cpp.clone(), why));
        }
        if matches!(policy, UnsafePolicy::ReferencesWrappedAllFunctionsSafe) {
            return Err(Withheld::WrappedReferences);
        }
        if let Some(problem) = element_problem(&item, apis) {
            return Err(problem.withheld(&element.cpp));
        }
        if has_method(range, "iter", apis) {
            return Err(Withheld::MethodClash("iter"));
        }
        let iterator = iterator_name(range);
        if apis.iter().any(|api| api.name() == &iterator) {
            return Err(Withheld::IteratorNameClash(
                iterator.get_final_item().to_string(),
            ));
        }
        Ok(item)
    })();
    // Neither touches an element, but both need a container which can hold
    // one, as iteration does.
    let unstorable_element = match &iteration {
        Err(why @ Withheld::UnstorableElement(..)) => Some(why.clone()),
        _ => None,
    };
    let size = |method: &'static str| {
        if let Some(argument) = incomplete_argument {
            return Err(Withheld::IncompleteArgument(argument.to_cpp_name()));
        }
        if let Some(why) = &unstorable_element {
            return Err(why.clone());
        }
        if has_method(range, method, apis) {
            return Err(Withheld::MethodClash(method));
        }
        Ok(())
    };
    let keyed = |method: &'static str| {
        let key = facts.key.as_ref()?;
        Some((|| {
            if let Some(argument) = incomplete_argument {
                return Err(Withheld::IncompleteArgument(argument.to_cpp_name()));
            }
            let key = key.as_ref().map_err(Clone::clone)?;
            if let Some(why) = &unstorable_element {
                return Err(why.clone());
            }
            if has_method(range, method, apis) {
                return Err(Withheld::MethodClash(method));
            }
            Ok(key.clone())
        })())
    };
    // Neither depends on the element. Each takes its key as `&K`, so the
    // wrapped-references policy withholds both, as a map's methods taking a
    // key (`MapLookup::keyed`).
    let wrapped = matches!(policy, UnsafePolicy::ReferencesWrappedAllFunctionsSafe);
    let lookup = |method: &'static str| {
        keyed(method).map(|outcome| match outcome {
            Ok(_) if wrapped => Err(Withheld::WrappedKey),
            outcome => outcome,
        })
    };
    // Hands out what iteration does, through its cursor: withheld with it,
    // saying so.
    let get_all = if facts.container.is_multi() {
        keyed("get_all").map(|outcome| {
            let key = outcome?;
            if let Err(why) = &iteration {
                return Err(Withheld::NeedsIter(Box::new(why.clone())));
            }
            let iterator = get_all_iterator_name(range);
            if apis.iter().any(|api| api.name() == &iterator) {
                return Err(Withheld::IteratorNameClash(
                    iterator.get_final_item().to_string(),
                ));
            }
            Ok(key)
        })
    } else {
        None
    };
    let destruction = destruction(facts, apis);
    // The map path's mutators need an exclusive `Pin<&mut Self>` and are
    // withheld under the wrapped-references policy (`MapLookup::keyed`), and
    // these are alike.
    let mutators = facts
        .container
        .mutators()
        .iter()
        .map(|&mutator| {
            let outcome = (|| {
                if let Some(argument) = incomplete_argument {
                    return Err(Withheld::IncompleteArgument(argument.to_cpp_name()));
                }
                if let Some(why) = &unstorable_element {
                    return Err(why.clone());
                }
                if wrapped {
                    return Err(Withheld::WrappedMutation);
                }
                facts.allocator.clone()?;
                let operand = match mutator.operand() {
                    Some(_) => Some(
                        facts
                            .operand()
                            .cloned()
                            .expect("only a keyed container or a sequence takes one")?,
                    ),
                    None => None,
                };
                let mapped = match mutator {
                    Mutator::Insert if facts.container.has_mapped() => Some(
                        facts
                            .value
                            .clone()
                            .expect("a multimap's mapped type is converted")?,
                    ),
                    _ => None,
                };
                for class in [&operand, &mapped]
                    .into_iter()
                    .flatten()
                    .filter_map(|part| part.class.as_deref())
                {
                    class_insertion(class, apis)?;
                }
                if mutator.destroys() {
                    destruction.clone()?;
                }
                if has_method(range, mutator.method(), apis) {
                    return Err(Withheld::MethodClash(mutator.method()));
                }
                Ok(MutatorOperands { operand, mapped })
            })();
            (mutator, outcome)
        })
        .collect();
    // As a map's `new`: the comparator, hasher, key equality and allocator
    // are the standard library's, which value-initializing runs no code of
    // the header's for, and dropping the container destroys every part.
    // Nothing is asked of the element's constructors.
    let new = (|| {
        if let Some(argument) = incomplete_argument {
            return Err(Withheld::IncompleteArgument(argument.to_cpp_name()));
        }
        if let Some(why) = &unstorable_element {
            return Err(why.clone());
        }
        facts.allocator.clone()?;
        if let Some(key) = &facts.key {
            key.as_ref().map_err(Clone::clone)?;
        }
        destruction.clone()?;
        if has_method(range, "new", apis) {
            return Err(Withheld::MethodClash("new"));
        }
        Ok(())
    })();
    Some(AutomaticOperations {
        container: facts.container,
        mutators,
        new,
        iteration,
        len: if facts.container.has_size() {
            size("len")
        } else {
            Err(Withheld::NoSize(facts.container.cpp_name()))
        },
        is_empty: size("is_empty"),
        contains: lookup("contains"),
        count: if facts.container.is_multi() {
            lookup("count")
        } else {
            None
        },
        get_all,
    })
}

/// Whether C++ may destroy every part of the container or pair `facts`, as
/// settled before garbage collection, or as `apis` say where that has not
/// happened yet.
fn destruction(facts: &StdContainerFacts, apis: &ApiVec<FnPhase>) -> Result<(), Withheld> {
    if let Some(settled) = &facts.destruction {
        settled.clone()
    } else {
        let outcomes: Vec<_> = facts
            .parts
            .iter()
            .map(|part| part_destruction(part, apis))
            .collect();
        // A part known to have no destructor is the answer whatever the
        // others are.
        outcomes
            .iter()
            .find(|outcome| matches!(outcome, Err(Withheld::NoDestructor(..))))
            .cloned()
            .unwrap_or_else(|| outcomes.into_iter().collect())
    }
}

/// Whether C++ may destroy `part`, as far as this block knows, or why
/// autocxx does not know that it may: a type with no destructor to call, a
/// string, an enum, a class the block analyses whose destructor anyone may
/// call, as for a map's mapped class, or a pair or a container in the table
/// whose own parts, allocator and functors are such.
fn part_destruction(
    part: &Result<ContainerElement, Withheld>,
    apis: &ApiVec<FnPhase>,
) -> Result<(), Withheld> {
    let part = part.as_ref().map_err(Clone::clone)?;
    let undestroyable = |why: &str| Withheld::Undestroyable(part.cpp.clone(), why.to_string());
    let ty: Type = (*part.ty).clone().into();
    let Some(name) = element_name(&ty) else {
        return match ty {
            Type::Ptr(_) => Ok(()),
            _ => Err(undestroyable(UNKNOWN_DESTRUCTION)),
        };
    };
    if let Some(api) = apis.iter().find(|api| api.name() == &name) {
        return match api {
            // Only a deleted destructor is one nobody may call: a private
            // one may be the container's to call, as a friend.
            Api::Struct { analysis, .. } => destructible(analysis).map_err(|why| {
                if analysis.constructors.destructor_deleted {
                    Withheld::NoDestructor(part.cpp.clone(), "its destructor is deleted".to_string())
                } else {
                    undestroyable(&why)
                }
            }),
            Api::Enum { .. } => Ok(()),
            Api::ConcreteType {
                std_container: Some(facts),
                incomplete_argument: None,
                ..
            } => {
                if facts.container != StdContainer::Pair
                    && (facts.allocator.is_err()
                        || matches!(facts.key, Some(Err(_))))
                {
                    return Err(undestroyable(
                        "autocxx cannot tell that its allocator, comparator, hasher and key equality are the standard library's",
                    ));
                }
                destruction(facts, apis)
            }
            Api::ExternCppType { .. } => Err(undestroyable(
                "it comes from another include_cpp! block, so this one does not know its destructor",
            )),
            Api::ForwardDeclaration { .. }
            | Api::OpaqueTypedef {
                forward_declaration: true,
                ..
            } => Err(undestroyable(
                "it is only declared by the headers this block includes",
            )),
            Api::IgnoredItem { err, .. } => Err(undestroyable(&format!(
                "autocxx could not generate bindings for it: {err}"
            ))),
            _ => Err(undestroyable(UNKNOWN_DESTRUCTION)),
        };
    }
    let segments: Vec<&str> = name.segment_iter().collect();
    match segments.as_slice() {
        [primitive] if PRIMITIVES.contains(primitive) => Ok(()),
        ["autocxx", newtype] if C_INTEGERS.contains(newtype) => Ok(()),
        ["cxx", "CxxString"] => Ok(()),
        [.., "c_char" | "c_char16_t" | "c_char32_t" | "c_char8_t" | "c_wchar_t"] => Ok(()),
        _ if !known_types().is_known_type(&name) => Err(undestroyable(
            "nothing the headers this block includes declares it",
        )),
        _ => Err(undestroyable(UNKNOWN_DESTRUCTION)),
    }
}

/// Why [`part_destruction`] refuses a type it does not take apart.
const UNKNOWN_DESTRUCTION: &str = "autocxx does not know what destroying one destroys";

/// Whether the methods adding `class`, an element or mapped value, move one
/// in, as settled before garbage collection: where `movable!` names it, C++
/// may destroy one and the class is still bound.
fn class_insertion(class: &ClassValue, apis: &ApiVec<FnPhase>) -> Result<(), Withheld> {
    let (role, cpp) = (class.role, class.cpp.clone());
    match &class.insertion {
        MappedClass::Moved => {
            let bound = apis
                .iter()
                .any(|api| api.name() == &class.name && matches!(api, Api::Struct { .. }));
            if bound {
                Ok(())
            } else {
                Err(Withheld::UnboundClassValue { role, class: cpp })
            }
        }
        MappedClass::Unstated => Err(Withheld::UnnamedClassValue { role, class: cpp }),
        MappedClass::Undestroyable { movable: true, why } => Err(Withheld::UnmovableClassValue {
            role,
            class: cpp,
            why: why.clone(),
        }),
        MappedClass::Undestroyable {
            movable: false,
            why,
        } => Err(Withheld::UninsertableClassValue {
            role,
            class: cpp,
            why: why.clone(),
        }),
        MappedClass::Unsettled => unreachable!("settle_class_values settles every class value"),
    }
}

/// Settles, before garbage collection, what each class a sequence holds or a
/// multimap maps allows the methods adding one, while every class the
/// headers declare is still there to ask: whether C++ may destroy one, and
/// whether `movable!` names it. A value which names no class, an enum
/// included, is withheld as one of an unsupported type.
///
/// `movable!` is asked about every such class, as about a map's mapped
/// class, so that one naming a class whose insertion is then withheld is not
/// reported as naming nothing. It is not asked about an enum, blocked or
/// not. Nothing here keeps a class from garbage collection: a container
/// never binds its element.
pub fn settle_class_values(
    apis: ApiVec<FnPhase>,
    config: &IncludeCppConfig,
    blocked_enums: &HashSet<QualifiedName>,
) -> ApiVec<FnPhase> {
    let settled: IndexMap<QualifiedName, Result<(MappedClass, String), Withheld>> = apis
        .iter()
        .filter_map(|api| match api {
            Api::ConcreteType {
                std_container: Some(facts),
                ..
            } => {
                let class = facts.value.as_ref()?.as_ref().ok()?.class.as_deref()?;
                Some((
                    api.name().clone(),
                    settle_class_value(class, &apis, config, blocked_enums),
                ))
            }
            _ => None,
        })
        .collect();
    if settled.is_empty() {
        return apis;
    }
    apis.into_iter()
        .map(|mut api| {
            let outcome = settled.get(api.name()).cloned();
            if let (
                Api::ConcreteType {
                    std_container: Some(facts),
                    ..
                },
                Some(outcome),
            ) = (&mut api, outcome)
            {
                if let Some(value) = facts.value.as_mut() {
                    match (outcome, value.as_mut()) {
                        (
                            Ok((insertion, cpp)),
                            Ok(LookupKey {
                                class: Some(class), ..
                            }),
                        ) => {
                            class.insertion = insertion;
                            class.cpp = cpp;
                        }
                        (Err(why), _) => *value = Err(why),
                        (Ok(_), _) => {}
                    }
                }
            }
            api
        })
        .collect()
}

/// What `class` allows, as [`settle_class_values`] settles it, and the class's
/// C++ spelling.
fn settle_class_value(
    class: &ClassValue,
    apis: &ApiVec<FnPhase>,
    config: &IncludeCppConfig,
    blocked_enums: &HashSet<QualifiedName>,
) -> Result<(MappedClass, String), Withheld> {
    let unsupported = || match class.role {
        "mapped type" => Withheld::UnsupportedMapped(class.cpp.clone()),
        _ => Withheld::UnsupportedValue(class.cpp.clone()),
    };
    if is_enum(apis, blocked_enums, &class.name) {
        return Err(unsupported());
    }
    let found = apis.iter().find(|api| api.name() == &class.name);
    let destructible = match found {
        Some(Api::Struct { analysis, .. }) => destructible(analysis),
        Some(Api::ExternCppType {
            definition: ImportedDefinition::Class | ImportedDefinition::Instantiation,
            ..
        }) => Err(IMPORTED.to_string()),
        Some(Api::IgnoredItem { err, .. }) => {
            Err(format!("autocxx could not generate bindings for it: {err}"))
        }
        Some(
            Api::ForwardDeclaration { .. }
            | Api::OpaqueTypedef {
                forward_declaration: true,
                ..
            },
        ) => Err("it is only declared by the headers this block includes".to_string()),
        None => Err("nothing the headers this block includes declares it".to_string()),
        Some(_) => return Err(unsupported()),
    };
    // The class itself, not an alias a written instantiation names it by, as
    // C++ spells it with any enclosing class: the spelling a completed
    // instantiation, and a map's mapped class, has.
    let spelling = found
        .and_then(|api| api.name_info().nested_cpp_spelling())
        .unwrap_or_else(|| class.name.to_cpp_name());
    Ok((
        mapped_class(config.is_movable(&spelling), destructible),
        spelling,
    ))
}

/// Whether the pair `api` gets `first` and `second`, each with the member it
/// hands out or the reason it is withheld. `None` for anything but a pair.
///
/// Decided for the whole pair first: neither is generated where the pair's
/// definition cannot be instantiated - a member which is only declared, is
/// abstract or cannot be destroyed - or a member is a reference, or under
/// the `unsafe_references_wrapped` policy. Then each on its own, as
/// iteration is for an element.
pub fn pair_accessors(
    api: &Api<FnPhase>,
    apis: &ApiVec<FnPhase>,
    policy: &UnsafePolicy,
) -> Option<[(&'static str, Result<Type, Withheld>); 2]> {
    let Api::ConcreteType {
        std_container: Some(facts),
        incomplete_argument,
        ..
    } = api
    else {
        return None;
    };
    if facts.container != StdContainer::Pair {
        return None;
    }
    let pair = api.name();
    let whole_pair = (|| {
        if let Some(argument) = incomplete_argument {
            return Err(Withheld::IncompleteArgument(argument.to_cpp_name()));
        }
        for (member, outcome) in facts.members() {
            let why = match outcome {
                // Settled before garbage collection, about whichever member.
                Err(why @ Withheld::PairMember(_, inner)) if pair_wide(inner) => {
                    return Err(why.clone())
                }
                Err(why @ Withheld::ReferenceMember) => Some(why.clone()),
                Err(_) => None,
                Ok(element) => whole_pair_problem(element, apis),
            };
            if let Some(why) = why {
                return Err(Withheld::of_pair_member(member, why));
            }
        }
        if matches!(policy, UnsafePolicy::ReferencesWrappedAllFunctionsSafe) {
            return Err(Withheld::WrappedReferences);
        }
        Ok(())
    })();
    let accessor = |(member, outcome): (&'static str, &Result<ContainerElement, Withheld>)| {
        let accessor = (|| {
            whole_pair.clone()?;
            let element = outcome.as_ref().map_err(Clone::clone)?;
            let item: Type = (*element.ty).clone().into();
            if let Some(problem) = element_problem(&item, apis) {
                return Err(problem.withheld(&element.cpp));
            }
            if has_method(pair, member, apis) {
                return Err(Withheld::MethodClash(member));
            }
            Ok(item)
        })();
        (
            member,
            accessor.map_err(|why| Withheld::of_pair_member(member, why)),
        )
    };
    let mut members = facts.members().map(accessor);
    Some([members.next()?, members.next()?])
}

/// Whether `why`, said of one member of a pair, withholds both accessors.
const fn pair_wide(why: &Withheld) -> bool {
    matches!(
        why,
        Withheld::ReferenceMember
            | Withheld::IncompleteElement(_)
            | Withheld::UnstorableElement(..)
    )
}

/// What about the member `element` keeps the pair's definition from being
/// instantiated, if anything does.
fn whole_pair_problem(element: &ContainerElement, apis: &ApiVec<FnPhase>) -> Option<Withheld> {
    let item: Type = (*element.ty).clone().into();
    if let Some(why) = element_name(&item).and_then(|name| unstorable(&name, apis)) {
        return Some(Withheld::UnstorableElement(element.cpp.clone(), why));
    }
    match element_problem(&item, apis) {
        Some(ElementProblem::ForwardDeclared(element)) => {
            Some(Withheld::IncompleteElement(element))
        }
        _ => None,
    }
}

/// Settles, before garbage collection, which standard containers in the
/// table do not iterate and which accessors of pairs are not generated, so
/// that the collector keeps no element or member only something which is not
/// generated would have named; and whether C++ may destroy what each holds,
/// while every class the headers declare is still there to ask.
pub fn withhold_automatic_iteration(
    apis: ApiVec<FnPhase>,
    policy: &UnsafePolicy,
) -> ApiVec<FnPhase> {
    let destructions: IndexMap<QualifiedName, Result<(), Withheld>> = apis
        .iter()
        .filter_map(|api| match api {
            Api::ConcreteType {
                std_container: Some(facts),
                ..
            } => Some((api.name().clone(), destruction(facts, &apis))),
            _ => None,
        })
        .collect();
    let apis: ApiVec<FnPhase> = apis
        .into_iter()
        .map(|mut api| {
            let settled = destructions.get(api.name()).cloned();
            if let (
                Api::ConcreteType {
                    std_container: Some(facts),
                    ..
                },
                Some(settled),
            ) = (&mut api, settled)
            {
                facts.destruction = Some(settled);
            }
            api
        })
        .collect();
    let withheld: IndexMap<QualifiedName, Vec<Option<Withheld>>> = apis
        .iter()
        .filter_map(|api| {
            let withheld = match pair_accessors(api, &apis, policy) {
                Some(accessors) => accessors
                    .into_iter()
                    .map(|(_, outcome)| outcome.err())
                    .collect(),
                None => vec![automatic_operations(api, &apis, policy)?.iteration.err()],
            };
            withheld
                .iter()
                .any(Option::is_some)
                .then(|| (api.name().clone(), withheld))
        })
        .collect();
    if withheld.is_empty() {
        return apis;
    }
    apis.into_iter()
        .map(|mut api| {
            let why = withheld.get(api.name()).cloned();
            if let (
                Api::ConcreteType {
                    std_container: Some(facts),
                    ..
                },
                Some(why),
            ) = (&mut api, why)
            {
                for (member, why) in facts.members_mut().zip(why) {
                    if let Some(why) = why {
                        *member = Err(why);
                    }
                }
            }
            api
        })
        .collect()
}

/// The Rust iterator type generated beside `range`.
fn iterator_name(range: &QualifiedName) -> QualifiedName {
    QualifiedName::new(
        range.get_namespace(),
        crate::types::make_ident(generated_names::companion(
            range.get_final_item(),
            "iterator",
        )),
    )
}

/// The Rust iterator type `get_all` returns, generated beside `range`.
fn get_all_iterator_name(range: &QualifiedName) -> QualifiedName {
    QualifiedName::new(
        range.get_namespace(),
        crate::types::make_ident(generated_names::companion(
            range.get_final_item(),
            "get_all_iterator",
        )),
    )
}

/// A request whose iteration autocxx generates, between garbage collection
/// and [`settle`].
#[derive(Debug)]
struct Generated {
    range: QualifiedName,
    item: Type,
}

/// What became of each request once maps are settled.
#[derive(Debug)]
pub struct PendingIterables(Vec<(String, Result<Option<Generated>, ConvertErrorFromCpp>)>);

impl PendingIterables {
    /// What garbage collection keeps for these requests: each range autocxx
    /// generates iteration for, and its element.
    /// The range of each request whose iteration is generated.
    pub(crate) fn ranges(&self) -> Vec<QualifiedName> {
        self.0
            .iter()
            .filter_map(|(_, outcome)| outcome.as_ref().ok().and_then(Option::as_ref))
            .map(|generated| generated.range.clone())
            .collect()
    }

    pub(crate) fn roots(&self) -> Vec<QualifiedName> {
        self.0
            .iter()
            .filter_map(|(_, outcome)| outcome.as_ref().ok().and_then(Option::as_ref))
            .flat_map(|generated| {
                std::iter::once(generated.range.clone()).chain(element_name(&generated.item))
            })
            .collect()
    }
}

fn element_name(item: &Type) -> Option<QualifiedName> {
    match item {
        Type::Path(typ) if typ.qself.is_none() => Some(QualifiedName::from_type_path(typ)),
        _ => None,
    }
}

/// Decides, before garbage collection, which requests name a type whose own
/// binding already iterates: a `cxx::CxxVector`, an array or a bound map
/// whose `iter` is generated. Those generate nothing and their element is not
/// checked. A map whose `iter` is withheld is refused, saying why.
pub fn settle_native(
    discoveries: Vec<Discovery>,
    apis: &ApiVec<FnPhase>,
    policy: &UnsafePolicy,
) -> PendingIterables {
    PendingIterables(
        discoveries
            .into_iter()
            .map(|discovery| {
                let request = discovery.request;
                let outcome = match discovery.range {
                    Err(err) => Err(err),
                    Ok(FoundRange::Native) => Ok(None),
                    Ok(FoundRange::Named(range)) => {
                        let map = apis.iter().find_map(|api| match api {
                            Api::ConcreteType {
                                holder_surface: Some(HolderSurface::Map { lookup, .. }),
                                ..
                            } if api.name() == &range => Some(lookup),
                            _ => None,
                        });
                        match map {
                            Some(lookup) => match lookup.operations(policy).1 {
                                Ok(_) => Ok(None),
                                Err(refusal) => {
                                    Err(ConvertErrorFromCpp::IterableNativeIteratorRefused(
                                        request.clone(),
                                        refusal.to_string(),
                                    ))
                                }
                            },
                            None => discovery.item.map(|item| Some(Generated { range, item })),
                        }
                    }
                };
                (request, outcome)
            })
            .collect(),
    )
}

/// Each request, resolved against what survived analysis and garbage
/// collection, and each standard container in the table. A request refused
/// for any reason is an error; two requests resolving to one range generate
/// its iteration once, and a request naming a container which iterates with
/// no directive generates nothing more.
pub fn settle(
    pending: PendingIterables,
    config: &IncludeCppConfig,
    apis: &ApiVec<FnPhase>,
    bridge_type_names: &BridgeTypeNames,
) -> Result<Iterables, ConvertErrorFromCpp> {
    let shim = |range: &QualifiedName, role: &str| {
        let bridge = bridge_type_names.get(range).to_string();
        generated_names::per_bridge(config, &generated_names::companion(&bridge, role))
    };
    let shims = |range: &QualifiedName| {
        (
            shim(range, "cursor"),
            shim(range, "iter"),
            shim(range, "next"),
        )
    };
    let mut iterables = Iterables::default();
    // `instantiable!` asks that Rust may create one, which a standard
    // container answers with `new` alone.
    let instantiable = inert_instantiable_concrete_types(apis, config);
    for api in apis.iter() {
        if let Api::ConcreteType {
            name,
            cpp_definition,
            holder_surface: Some(HolderSurface::Map { construction, .. }),
            ..
        } = api
        {
            if let (true, Err(why)) = (instantiable.contains(&name.name), construction.new_fn()) {
                return Err(ConvertErrorFromCpp::InstantiableContainerWithoutNew(
                    cpp_definition.clone(),
                    why.to_string(),
                ));
            }
        }
    }
    for api in apis.iter() {
        let Some([first, second]) = pair_accessors(api, apis, &config.unsafe_policy) else {
            continue;
        };
        let pair = api.name().clone();
        let mut withheld = Vec::new();
        let mut generated =
            |(method, outcome): (&'static str, Result<Type, Withheld>)| match outcome {
                Ok(member) => Some(PairAccessor {
                    shim: shim(&pair, method),
                    member,
                }),
                Err(why) => {
                    withheld.push(WithheldOperation { method, why });
                    None
                }
            };
        let first = generated(first);
        let second = generated(second);
        if first.is_some() || second.is_some() {
            iterables
                .accessors
                .insert(pair.clone(), PairAccessors { first, second });
        }
        if !withheld.is_empty() {
            iterables.withheld.insert(pair, withheld);
        }
    }
    for api in apis.iter() {
        let Some(operations) = automatic_operations(api, apis, &config.unsafe_policy) else {
            continue;
        };
        let range = api.name().clone();
        if let (true, Err(why), Api::ConcreteType { cpp_definition, .. }) =
            (instantiable.contains(&range), &operations.new, api)
        {
            return Err(ConvertErrorFromCpp::InstantiableContainerWithoutNew(
                cpp_definition.clone(),
                why.to_string(),
            ));
        }
        let mut withheld = Vec::new();
        let mut generated = |method: &'static str, outcome: Result<(), Withheld>| match outcome {
            Ok(()) => Some(shim(&range, method)),
            Err(why) => {
                withheld.push(WithheldOperation { method, why });
                None
            }
        };
        if let Some(shim) = generated("new", operations.new) {
            iterables.constructions.insert(
                range.clone(),
                ContainerNew {
                    container: operations.container,
                    shim,
                },
            );
        }
        let len = generated("len", operations.len);
        let is_empty = generated("is_empty", operations.is_empty);
        let mut lookup = None;
        let mut keyed =
            |method: &'static str, outcome: Option<Result<LookupKey, Withheld>>| match outcome? {
                Ok(key) => {
                    let str_shim = key.string.then(|| shim(&range, &format!("{method}_str")));
                    lookup.get_or_insert((key.ty, key.string));
                    Some(KeyedShim {
                        shim: shim(&range, method),
                        str_shim,
                    })
                }
                Err(why) => {
                    withheld.push(WithheldOperation { method, why });
                    None
                }
            };
        let contains = keyed("contains", operations.contains);
        let count = keyed("count", operations.count);
        let mut get_all_item = None;
        let get_all = operations.get_all.map(|outcome| {
            let key = outcome?;
            get_all_item = Some(operations.iteration.as_ref().map_err(Clone::clone)?.clone());
            Ok(key)
        });
        let get_all = keyed("get_all", get_all)
            .zip(get_all_item)
            .map(|(shim, item)| {
                let (cursor, _, next) = shims(&range);
                GetAll {
                    shim,
                    iterator: get_all_iterator_name(&range).get_final_item().to_string(),
                    cursor,
                    next,
                    item,
                }
            });
        if let Some((key, string)) = lookup {
            iterables.lookups.insert(
                range.clone(),
                ContainerLookup {
                    container: operations.container,
                    key: (*key).into(),
                    string,
                    contains,
                    count,
                    get_all,
                },
            );
        }
        let mut operand = None;
        let mut mapped = None;
        let mut moved = None;
        let mut mutators = Vec::new();
        for (mutator, outcome) in operations.mutators {
            let method = mutator.method();
            match outcome {
                Ok(operands) => {
                    let string = |part: &Option<LookupKey>| part.as_ref().is_some_and(|p| p.string);
                    let (string_operand, string_mapped) =
                        (string(&operands.operand), string(&operands.mapped));
                    let twin = |present: bool, role: &str| {
                        present.then(|| shim(&range, &format!("{method}_{role}")))
                    };
                    for (part, taken) in [
                        (operands.operand, &mut operand),
                        (operands.mapped, &mut mapped),
                    ] {
                        if let Some(part) = part {
                            if let Some(class) = &part.class {
                                moved.get_or_insert_with(|| class.cpp.clone());
                            }
                            taken.get_or_insert(((*part.ty).clone().into(), part.form()));
                        }
                    }
                    mutators.push((
                        mutator,
                        MutatorShims {
                            shim: shim(&range, method),
                            str_shim: twin(string_operand, "str"),
                            str_value_shim: twin(string_mapped, "str_value"),
                            str_str_value_shim: twin(
                                string_operand && string_mapped,
                                "str_str_value",
                            ),
                        },
                    ));
                }
                Err(why) => withheld.push(WithheldOperation { method, why }),
            }
        }
        if !mutators.is_empty() {
            iterables.mutations.insert(
                range.clone(),
                ContainerMutation {
                    container: operations.container,
                    operand,
                    mapped,
                    moved,
                    mutators,
                },
            );
        }
        let sized = len.is_some();
        if len.is_some() || is_empty.is_some() {
            iterables
                .sizes
                .insert(range.clone(), ContainerSize { len, is_empty });
        }
        match operations.iteration {
            Ok(item) => {
                let (cursor, iter, next) = shims(&range);
                iterables.entries.push(IterableEntry {
                    origin: IterableOrigin::Automatic(operations.container),
                    iterator: iterator_name(&range).get_final_item().to_string(),
                    range: range.clone(),
                    item,
                    cursor,
                    iter,
                    next,
                    sized,
                });
            }
            Err(why) => withheld.insert(
                0,
                WithheldOperation {
                    method: "iter",
                    why,
                },
            ),
        }
        if !withheld.is_empty() {
            iterables.withheld.insert(range, withheld);
        }
    }
    for (request, outcome) in pending.0 {
        let Some(Generated { range, item }) = outcome? else {
            continue;
        };
        if iterables.entries.iter().any(|entry| entry.range == range) {
            continue;
        }
        if matches!(
            config.unsafe_policy,
            UnsafePolicy::ReferencesWrappedAllFunctionsSafe
        ) {
            return Err(ConvertErrorFromCpp::IterableWrappedReferences(request));
        }
        check_range(&request, &range, apis)?;
        check_element(&request, &item, apis)?;
        if has_method(&range, "iter", apis) {
            return Err(ConvertErrorFromCpp::IterableMethodClash(request));
        }
        let iterator = iterator_name(&range);
        if apis.iter().any(|api| api.name() == &iterator) {
            return Err(ConvertErrorFromCpp::IterableIteratorNameClash(
                request,
                iterator.get_final_item().to_string(),
            ));
        }
        if let Some(withheld) = iterables.withheld.get_mut(&range) {
            withheld.retain(|operation| operation.method != "iter");
        }
        let (cursor, iter, next) = shims(&range);
        iterables.entries.push(IterableEntry {
            origin: IterableOrigin::Requested(request),
            iterator: iterator.get_final_item().to_string(),
            range,
            item,
            cursor,
            iter,
            next,
            sized: false,
        });
    }
    Ok(iterables)
}

fn check_range(
    request: &str,
    range: &QualifiedName,
    apis: &ApiVec<FnPhase>,
) -> Result<(), ConvertErrorFromCpp> {
    match apis.iter().find(|api| api.name() == range) {
        Some(Api::Struct { .. } | Api::OpaqueTypedef { .. } | Api::ConcreteType { .. }) => Ok(()),
        Some(Api::IgnoredItem { err, .. }) => {
            if matches!(err, ConvertErrorFromCpp::NonPublicNestedType) {
                Err(ConvertErrorFromCpp::IterableNonPublic(
                    request.to_string(),
                    "range",
                ))
            } else {
                Err(ConvertErrorFromCpp::IterableRangeNotGenerated(
                    request.to_string(),
                    Box::new(err.clone()),
                ))
            }
        }
        Some(Api::ExternCppType { .. }) => Err(ConvertErrorFromCpp::IterableRangeFromAnotherBlock(
            request.to_string(),
        )),
        Some(Api::ForwardDeclaration { .. }) => Err(ConvertErrorFromCpp::IterableRangeUnsupported(
            request.to_string(),
            "is declared but not defined by the headers this block includes".into(),
        )),
        Some(_) => Err(ConvertErrorFromCpp::IterableRangeUnsupported(
            request.to_string(),
            "is not a class, a typedef of one or a standard library container".into(),
        )),
        None => Err(ConvertErrorFromCpp::IterableNotFound(request.to_string())),
    }
}

/// What is wrong with an element for a `const T&` handed to Rust to refer
/// to it.
enum ElementProblem {
    Enum(String),
    NonPublic,
    NotGenerated(Box<ConvertErrorFromCpp>),
    /// Only declared: `iterable!` accepts it, its promise covering it.
    ForwardDeclared(String),
    Pointer,
    Array,
    Character,
    /// A class absent from the `Api`s.
    Unbound(String),
    /// Anything else, as messages name it.
    Unsupported(String),
}

impl ElementProblem {
    fn withheld(self, cpp: &str) -> Withheld {
        match self {
            Self::Enum(element) => Withheld::EnumElement(element),
            Self::NonPublic => Withheld::NonPublicElement,
            Self::NotGenerated(err) => {
                Withheld::ElementNotGenerated(cpp.to_string(), err.to_string())
            }
            Self::ForwardDeclared(element) => Withheld::IncompleteElement(element),
            Self::Pointer => Withheld::PointerElement,
            Self::Array => Withheld::ArrayElement,
            Self::Character => Withheld::CharacterElement,
            Self::Unbound(_) => Withheld::UnboundElement(cpp.to_string()),
            Self::Unsupported(_) => Withheld::UnsupportedElement(cpp.to_string()),
        }
    }
}

/// What, if anything, stops a `const T&` handed to Rust referring to the
/// element: it may be a class or typedef autocxx binds, `std::string`,
/// `bool`, an integer or a floating-point type.
fn element_problem(item: &Type, apis: &ApiVec<FnPhase>) -> Option<ElementProblem> {
    let Some(name) = element_name(item) else {
        return Some(match item {
            Type::Ptr(_) => ElementProblem::Pointer,
            Type::Array(_) => ElementProblem::Array,
            _ => ElementProblem::Unsupported(quote::ToTokens::to_token_stream(item).to_string()),
        });
    };
    if let Some(api) = apis.iter().find(|api| api.name() == &name) {
        return match api {
            Api::ForwardDeclaration { .. }
            | Api::OpaqueTypedef {
                forward_declaration: true,
                ..
            } => Some(ElementProblem::ForwardDeclared(name.to_cpp_name())),
            // This block cannot see which Rust type another block gave an
            // imported enum.
            Api::ExternCppType {
                definition: ImportedDefinition::Enum(_),
                ..
            } => Some(ElementProblem::Enum(name.to_cpp_name())),
            Api::Struct { .. }
            | Api::OpaqueTypedef { .. }
            | Api::ConcreteType { .. }
            | Api::ExternCppType { .. } => None,
            Api::Enum { item, .. } if item.holds_every_value() => None,
            Api::Enum { .. } => Some(ElementProblem::Enum(name.to_cpp_name())),
            Api::IgnoredItem { err, .. } => {
                Some(if matches!(err, ConvertErrorFromCpp::NonPublicNestedType) {
                    ElementProblem::NonPublic
                } else {
                    ElementProblem::NotGenerated(Box::new(err.clone()))
                })
            }
            _ => Some(ElementProblem::Unsupported(name.to_cpp_name())),
        };
    }
    let segments: Vec<&str> = name.segment_iter().collect();
    match segments.as_slice() {
        [primitive] if PRIMITIVES.contains(primitive) => None,
        ["autocxx", newtype] if C_INTEGERS.contains(newtype) => None,
        ["cxx", "CxxString"] => None,
        [.., "c_char" | "c_char16_t" | "c_char32_t" | "c_char8_t" | "c_wchar_t"] => {
            Some(ElementProblem::Character)
        }
        _ if !known_types().is_known_type(&name) => {
            Some(ElementProblem::Unbound(name.to_cpp_name()))
        }
        _ => Some(ElementProblem::Unsupported(name.to_cpp_name())),
    }
}

/// [`element_problem`] as `iterable!` reports it.
fn check_element(
    request: &str,
    item: &Type,
    apis: &ApiVec<FnPhase>,
) -> Result<(), ConvertErrorFromCpp> {
    let unsupported = |what: String| {
        Err(ConvertErrorFromCpp::IterableElementUnsupported(
            request.to_string(),
            what,
        ))
    };
    match element_problem(item, apis) {
        None | Some(ElementProblem::ForwardDeclared(_)) => Ok(()),
        Some(ElementProblem::Enum(element)) => Err(ConvertErrorFromCpp::IterableElementEnum(
            request.to_string(),
            element,
        )),
        Some(ElementProblem::NonPublic) => Err(ConvertErrorFromCpp::IterableNonPublic(
            request.to_string(),
            "element",
        )),
        Some(ElementProblem::NotGenerated(err)) => Err(
            ConvertErrorFromCpp::IterableElementNotGenerated(request.to_string(), err),
        ),
        Some(ElementProblem::Pointer) => unsupported("pointers".into()),
        Some(ElementProblem::Array) => unsupported("arrays".into()),
        Some(ElementProblem::Character) => unsupported("character types".into()),
        Some(ElementProblem::Unbound(what) | ElementProblem::Unsupported(what)) => {
            unsupported(what)
        }
    }
}

/// Whether the range's Rust binding already has something called `method`:
/// a method, or the stub standing for one autocxx could not generate.
fn has_method(range: &QualifiedName, method: &str, apis: &ApiVec<FnPhase>) -> bool {
    apis.iter().any(|api| match api {
        Api::Function { analysis, .. } => {
            matches!(&analysis.kind, FnKind::Method { impl_for, .. } if impl_for == range)
                && analysis.rust_name == method
        }
        Api::IgnoredItem {
            name,
            note: Note::Stub(ctx),
            ..
        } => {
            name.name.get_namespace() == range.get_namespace()
                && matches!(ctx.get_type(), ErrorContextType::Method { self_ty, method: named }
                    if self_ty == range.get_final_item() && named == method)
        }
        _ => false,
    })
}

/// Withholds iteration from a standard container in the table whose element
/// names an ignored item, or one nothing declares, saying why, and a pair's
/// accessor whose member does. Asked before the container's own dependencies
/// are, so that the element costs the container its iteration and not its
/// binding.
pub fn withhold_iteration_over_ignored(
    mut api: Api<FnPhase>,
    ignored: &IndexMap<QualifiedName, ConvertErrorFromCpp>,
    declared: impl Fn(&QualifiedName) -> bool,
) -> Api<FnPhase> {
    if let Api::ConcreteType {
        std_container: Some(facts),
        ..
    } = &mut api
    {
        for member in facts.members_mut() {
            let Ok(element) = member else {
                continue;
            };
            let why = element.deps.iter().find_map(|dep| match ignored.get(dep) {
                Some(err) => Some(err.to_string()),
                None if !declared(dep) => {
                    Some(ConvertErrorFromCpp::UnknownDependentType(dep.clone()).to_string())
                }
                None => None,
            });
            if let Some(why) = why {
                *member = Err(Withheld::ElementNotGenerated(element.cpp.clone(), why));
            }
        }
    }
    api
}

/// Why a standard container or a pair cannot hold the class `name`, if it
/// cannot: walking a container instantiates the node or block type holding
/// the element, and a pair's definition its members, which C++ refuses for
/// these, and the container's requirements exclude them besides. A container
/// in the table holding such a container or pair, or a pair holding one, is
/// the same.
fn unstorable(name: &QualifiedName, apis: &ApiVec<FnPhase>) -> Option<&'static str> {
    apis.iter()
        .filter(|api| api.name() == name)
        .find_map(|api| match api {
            Api::Struct { analysis, .. } if analysis.pod.kind == TypeKind::Abstract => {
                Some("is abstract")
            }
            Api::Struct { analysis, .. } if analysis.constructors.destructor_inaccessible => {
                Some("has a destructor nothing outside it may call")
            }
            Api::ConcreteType {
                std_container: Some(facts),
                ..
            } => facts
                .members()
                .any(|(_, member)| match member {
                    Err(Withheld::UnstorableElement(..)) => true,
                    Err(Withheld::PairMember(_, why)) => {
                        matches!(**why, Withheld::UnstorableElement(..))
                    }
                    Err(_) => false,
                    Ok(element) => {
                        let item: Type = (*element.ty).clone().into();
                        element_name(&item).is_some_and(|inner| unstorable(&inner, apis).is_some())
                    }
                })
                .then_some(match facts.container {
                    StdContainer::Pair => "has a member of a type it cannot hold",
                    _ => "holds elements it cannot hold",
                }),
            _ => None,
        })
}

/// Every name the iteration or the methods taking a key of a standard
/// container which still stands need, for the C types the generated C++ has
/// to declare: unlike an `iterable!` range's, nothing roots them.
pub fn automatic_element_names(apis: &ApiVec<FnPhase>) -> HashSet<QualifiedName> {
    apis.iter()
        .filter_map(|api| match api {
            Api::ConcreteType {
                std_container: Some(facts),
                ..
            } => Some(
                facts
                    .element_deps()
                    .chain(facts.key_deps())
                    .chain(facts.value_deps()),
            ),
            _ => None,
        })
        .flatten()
        .cloned()
        .collect()
}

/// Every element type the generated iteration names, for the C types the
/// generated C++ has to declare.
pub fn element_names(iterables: &PendingIterables) -> HashSet<QualifiedName> {
    iterables
        .0
        .iter()
        .filter_map(|(_, outcome)| outcome.as_ref().ok().and_then(Option::as_ref))
        .filter_map(|generated| element_name(&generated.item))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{automatic_operations, pair_accessors};
    use crate::conversion::refusal::{Note, Quiet};
    use crate::conversion::{
        analysis::{fun::FnPhase, map_lookup::IMPORTED},
        api::{Api, ApiName, ConcreteProvenance, ImportedDefinition, MappedClass},
        apivec::ApiVec,
        convert_error::ErrorContext,
        std_containers::{
            ClassValue, ContainerElement, LookupKey, StdContainer, StdContainerFacts, Withheld,
        },
        ConvertErrorFromCpp,
    };
    use crate::types::QualifiedName;
    use autocxx_parser::UnsafePolicy;
    use syn::parse_quote;

    fn name(cpp: &str) -> ApiName {
        ApiName::new_from_qualified_name(QualifiedName::new_from_cpp_name(cpp))
    }

    fn list(incomplete_argument: Option<&str>) -> Api<FnPhase> {
        let ty: syn::Type = parse_quote! { root::Item };
        let element = ContainerElement {
            ty: Box::new(ty.into()),
            cpp: "Item".into(),
            deps: std::iter::once(QualifiedName::new_from_cpp_name("Item")).collect(),
        };
        Api::ConcreteType {
            name: name("ItemList"),
            rs_definition: None,
            cpp_definition: "std::list<Item>".into(),
            function_value: None,
            holder_surface: None,
            constructor_and_allocator_deps: Vec::new(),
            incomplete_argument: incomplete_argument.map(QualifiedName::new_from_cpp_name),
            provenance: ConcreteProvenance::Written,
            std_container: Some(Box::new(StdContainerFacts {
                container: StdContainer::List,
                parts: vec![Ok(element.clone())],
                element: Ok(element),
                second: None,
                key: None,
                value: Some(Err(Withheld::UnsupportedValue("Item".into()))),
                allocator: Ok(()),
                destruction: None,
            })),
        }
    }

    fn iteration(apis: &ApiVec<FnPhase>, policy: &UnsafePolicy) -> Result<(), Withheld> {
        let api = apis
            .iter()
            .find(|api| api.name().get_final_item() == "ItemList")
            .unwrap();
        automatic_operations(api, apis, policy)
            .unwrap()
            .iteration
            .map(|_| ())
    }

    #[test]
    fn incomplete_elements_and_arguments_withhold_iteration() {
        let mut apis = ApiVec::new();
        apis.push(Api::ForwardDeclaration {
            name: name("Item"),
            err: None,
        });
        apis.push(list(None));
        assert_eq!(
            iteration(&apis, &UnsafePolicy::AllFunctionsUnsafe),
            Err(Withheld::IncompleteElement("Item".into()))
        );
        let mut apis = ApiVec::new();
        apis.push(list(Some("Fwd")));
        assert_eq!(
            iteration(&apis, &UnsafePolicy::AllFunctionsUnsafe),
            Err(Withheld::IncompleteArgument("Fwd".into()))
        );
    }

    #[test]
    fn size_is_decided_apart_from_the_element() {
        let mut apis = ApiVec::new();
        apis.push(Api::ForwardDeclaration {
            name: name("Item"),
            err: None,
        });
        apis.push(list(None));
        let api = apis.iter().nth(1).unwrap();
        let operations =
            automatic_operations(api, &apis, &UnsafePolicy::AllFunctionsUnsafe).unwrap();
        assert!(operations.iteration.is_err());
        assert_eq!(operations.len, Ok(()));
        assert_eq!(operations.is_empty, Ok(()));
        let mut apis = ApiVec::new();
        apis.push(list(Some("Fwd")));
        let api = apis.iter().next().unwrap();
        let operations =
            automatic_operations(api, &apis, &UnsafePolicy::AllFunctionsUnsafe).unwrap();
        let incomplete = Err(Withheld::IncompleteArgument("Fwd".into()));
        assert_eq!(operations.len, incomplete);
        assert_eq!(operations.is_empty, incomplete);
    }

    #[test]
    fn forward_list_has_no_len() {
        let mut apis = ApiVec::new();
        let mut forward_list = list(None);
        if let Api::ConcreteType {
            std_container: Some(facts),
            ..
        } = &mut forward_list
        {
            facts.container = StdContainer::ForwardList;
        }
        apis.push(forward_list);
        let api = apis.iter().next().unwrap();
        let operations =
            automatic_operations(api, &apis, &UnsafePolicy::AllFunctionsUnsafe).unwrap();
        assert_eq!(operations.len, Err(Withheld::NoSize("std::forward_list")));
        assert_eq!(operations.is_empty, Ok(()));
    }

    #[test]
    fn wrapped_references_withhold_iteration() {
        let mut apis = ApiVec::new();
        apis.push(list(None));
        assert_eq!(
            iteration(&apis, &UnsafePolicy::ReferencesWrappedAllFunctionsSafe),
            Err(Withheld::WrappedReferences)
        );
    }

    fn pair(first: syn::Type, second: syn::Type) -> Api<FnPhase> {
        let member = |ty: syn::Type, cpp: &str| {
            Ok(ContainerElement {
                ty: Box::new(ty.into()),
                cpp: cpp.into(),
                deps: indexmap::IndexSet::default(),
            })
        };
        Api::ConcreteType {
            name: name("IntPair"),
            rs_definition: None,
            cpp_definition: "std::pair<int, int>".into(),
            function_value: None,
            holder_surface: None,
            constructor_and_allocator_deps: Vec::new(),
            incomplete_argument: None,
            provenance: ConcreteProvenance::Written,
            std_container: Some(Box::new(StdContainerFacts {
                container: StdContainer::Pair,
                parts: Vec::new(),
                element: member(first, "int"),
                second: Some(member(second, "int")),
                key: None,
                value: None,
                allocator: Ok(()),
                destruction: None,
            })),
        }
    }

    #[test]
    fn a_method_of_the_same_name_withholds_that_accessor_alone() {
        let mut apis = ApiVec::new();
        apis.push(pair(parse_quote! { i32 }, parse_quote! { i32 }));
        apis.push(Api::IgnoredItem {
            name: name("IntPair_first"),
            err: ConvertErrorFromCpp::UnusedTemplateParam,
            note: Note::Stub(ErrorContext::new_for_method(
                crate::types::make_ident("IntPair"),
                crate::types::make_ident("first"),
            )),
        });
        let api = apis.iter().next().unwrap();
        let [(first, first_outcome), (second, second_outcome)] =
            pair_accessors(api, &apis, &UnsafePolicy::AllFunctionsUnsafe).unwrap();
        assert_eq!((first, second), ("first", "second"));
        assert_eq!(first_outcome, Err(Withheld::MethodClash("first")));
        assert!(second_outcome.is_ok());
    }

    #[test]
    fn a_pair_member_withholds_its_own_accessor_or_both() {
        let mut apis = ApiVec::new();
        apis.push(pair(parse_quote! { i32 }, parse_quote! { *const i32 }));
        let api = apis.iter().next().unwrap();
        let [(_, first), (_, second)] =
            pair_accessors(api, &apis, &UnsafePolicy::AllFunctionsUnsafe).unwrap();
        assert!(first.is_ok());
        assert_eq!(
            second,
            Err(Withheld::PairMember(
                "second",
                Box::new(Withheld::PointerElement)
            ))
        );
        let mut apis = ApiVec::new();
        apis.push(Api::ForwardDeclaration {
            name: name("Item"),
            err: None,
        });
        apis.push(pair(parse_quote! { i32 }, parse_quote! { root::Item }));
        let api = apis.iter().nth(1).unwrap();
        let [(_, first), (_, second)] =
            pair_accessors(api, &apis, &UnsafePolicy::AllFunctionsUnsafe).unwrap();
        let incomplete = Err(Withheld::PairMember(
            "second",
            Box::new(Withheld::IncompleteElement("Item".into())),
        ));
        assert_eq!((first, second), (incomplete.clone(), incomplete));
        assert!(automatic_operations(api, &apis, &UnsafePolicy::AllFunctionsUnsafe).is_none());
    }

    #[test]
    fn types_outside_the_table_get_nothing() {
        let mut apis = ApiVec::new();
        apis.push(Api::ForwardDeclaration {
            name: name("Item"),
            err: None,
        });
        let api = apis.iter().next().unwrap();
        assert!(automatic_operations(api, &apis, &UnsafePolicy::AllFunctionsUnsafe).is_none());
    }

    /// `list(None)` as the keyed `container`, with `key`.
    fn keyed(container: StdContainer, key: Result<LookupKey, Withheld>) -> Api<FnPhase> {
        let mut api = list(None);
        if let Api::ConcreteType {
            std_container: Some(facts),
            ..
        } = &mut api
        {
            facts.container = container;
            facts.key = Some(key);
        }
        api
    }

    fn int_key() -> LookupKey {
        let ty: syn::Type = parse_quote! { autocxx::c_int };
        LookupKey {
            ty: Box::new(ty.into()),
            string: false,
            deps: indexmap::IndexSet::default(),
            class: None,
        }
    }

    #[test]
    fn count_only_where_a_key_may_repeat() {
        for (container, has_count) in [
            (StdContainer::Set, false),
            (StdContainer::UnorderedSet, false),
            (StdContainer::Multiset, true),
            (StdContainer::UnorderedMultiset, true),
            (StdContainer::Multimap, true),
            (StdContainer::UnorderedMultimap, true),
        ] {
            let mut apis = ApiVec::new();
            apis.push(keyed(container, Ok(int_key())));
            let api = apis.iter().next().unwrap();
            let operations =
                automatic_operations(api, &apis, &UnsafePolicy::AllFunctionsUnsafe).unwrap();
            assert!(operations.contains.unwrap().is_ok());
            assert_eq!(operations.count.is_some(), has_count);
            assert_eq!(operations.get_all.is_some(), has_count);
        }
        let mut apis = ApiVec::new();
        apis.push(list(None));
        let api = apis.iter().next().unwrap();
        let operations =
            automatic_operations(api, &apis, &UnsafePolicy::AllFunctionsUnsafe).unwrap();
        assert!(operations.contains.is_none() && operations.count.is_none());
    }

    #[test]
    fn a_method_of_the_same_name_withholds_that_lookup_alone() {
        let mut apis = ApiVec::new();
        apis.push(keyed(StdContainer::Multiset, Ok(int_key())));
        apis.push(Api::IgnoredItem {
            name: name("ItemList_contains"),
            err: ConvertErrorFromCpp::UnusedTemplateParam,
            note: Note::Stub(ErrorContext::new_for_method(
                crate::types::make_ident("ItemList"),
                crate::types::make_ident("contains"),
            )),
        });
        let api = apis.iter().next().unwrap();
        let operations =
            automatic_operations(api, &apis, &UnsafePolicy::AllFunctionsUnsafe).unwrap();
        assert!(matches!(
            operations.contains,
            Some(Err(Withheld::MethodClash("contains")))
        ));
        assert!(matches!(operations.count, Some(Ok(_))));
        assert_eq!(operations.len, Ok(()));
    }

    #[test]
    fn an_unusable_key_withholds_the_lookups_alone() {
        let mut apis = ApiVec::new();
        apis.push(keyed(
            StdContainer::Multiset,
            Err(Withheld::UnsupportedKey("Item".into())),
        ));
        let api = apis.iter().next().unwrap();
        let operations =
            automatic_operations(api, &apis, &UnsafePolicy::AllFunctionsUnsafe).unwrap();
        let unsupported = Withheld::UnsupportedKey("Item".into());
        assert!(matches!(&operations.contains, Some(Err(why)) if *why == unsupported));
        assert!(matches!(&operations.count, Some(Err(why)) if *why == unsupported));
        assert_eq!(operations.len, Ok(()));
        let mut usable = ApiVec::new();
        usable.push(keyed(StdContainer::Multiset, Ok(int_key())));
        let usable = automatic_operations(
            usable.iter().next().unwrap(),
            &usable,
            &UnsafePolicy::AllFunctionsUnsafe,
        )
        .unwrap();
        assert_eq!(
            operations.iteration.map(|_| ()),
            usable.iteration.map(|_| ())
        );
    }

    #[test]
    fn wrapped_references_withhold_the_lookups_and_keep_the_size() {
        let mut apis = ApiVec::new();
        apis.push(keyed(StdContainer::Multiset, Ok(int_key())));
        let api = apis.iter().next().unwrap();
        let operations =
            automatic_operations(api, &apis, &UnsafePolicy::ReferencesWrappedAllFunctionsSafe)
                .unwrap();
        assert_eq!(
            operations.iteration.map(|_| ()),
            Err(Withheld::WrappedReferences)
        );
        assert_eq!(
            operations.contains.map(|outcome| outcome.map(|_| ())),
            Some(Err(Withheld::WrappedKey))
        );
        assert_eq!(
            operations.count.map(|outcome| outcome.map(|_| ())),
            Some(Err(Withheld::WrappedKey))
        );
        assert_eq!(operations.len, Ok(()));
        assert_eq!(operations.is_empty, Ok(()));
        assert_eq!(
            operations.get_all.map(|outcome| outcome.map(|_| ())),
            Some(Err(Withheld::NeedsIter(Box::new(
                Withheld::WrappedReferences
            ))))
        );
    }

    #[test]
    fn get_all_needs_iteration_and_its_own_names() {
        let mut apis = ApiVec::new();
        let mut multiset = keyed(StdContainer::Multiset, Ok(int_key()));
        if let Api::ConcreteType {
            std_container: Some(facts),
            ..
        } = &mut multiset
        {
            let ty: syn::Type = parse_quote! { i32 };
            facts.element = Ok(ContainerElement {
                ty: Box::new(ty.into()),
                cpp: "int".into(),
                deps: indexmap::IndexSet::default(),
            });
        }
        apis.push(multiset);
        apis.push(Api::IgnoredItem {
            name: name("ItemList_autocxx_get_all_iterator"),
            err: ConvertErrorFromCpp::UnusedTemplateParam,
            note: Note::Quiet(Quiet::Unnamed),
        });
        let api = apis.iter().next().unwrap();
        let operations =
            automatic_operations(api, &apis, &UnsafePolicy::AllFunctionsUnsafe).unwrap();
        assert!(operations.iteration.is_ok());
        assert_eq!(
            operations.get_all.map(|outcome| outcome.map(|_| ())),
            Some(Err(Withheld::IteratorNameClash(
                "ItemList_autocxx_get_all_iterator".into()
            )))
        );
    }

    /// The mutators each container gets, keyed by method, with what each
    /// decided.
    fn mutators(
        apis: &ApiVec<FnPhase>,
        policy: &UnsafePolicy,
    ) -> Vec<(&'static str, Result<(), Withheld>)> {
        let api = apis
            .iter()
            .find(|api| api.name().get_final_item() == "ItemList")
            .unwrap();
        automatic_operations(api, apis, policy)
            .unwrap()
            .mutators
            .into_iter()
            .map(|(mutator, outcome)| (mutator.method(), outcome.map(|_| ())))
            .collect()
    }

    /// `keyed` over `int`, holding `int`.
    fn int_container(container: StdContainer) -> Api<FnPhase> {
        let mut api = keyed(container, Ok(int_key()));
        if let Api::ConcreteType {
            std_container: Some(facts),
            ..
        } = &mut api
        {
            let ty: syn::Type = parse_quote! { autocxx::c_int };
            let element = ContainerElement {
                ty: Box::new(ty.into()),
                cpp: "int".into(),
                deps: indexmap::IndexSet::default(),
            };
            facts.parts = vec![Ok(element.clone())];
            facts.element = Ok(element);
            if !container.is_keyed() {
                facts.key = None;
            }
            if container.is_sequence() || container.has_mapped() {
                facts.value = Some(Ok(int_key()));
            }
        }
        api
    }

    #[test]
    fn each_container_gets_its_own_mutators() {
        for (container, methods) in [
            (StdContainer::Set, &["try_insert", "erase", "clear"][..]),
            (
                StdContainer::UnorderedSet,
                &["try_insert", "erase", "clear"],
            ),
            (StdContainer::Multiset, &["insert", "erase", "clear"]),
            (
                StdContainer::UnorderedMultiset,
                &["insert", "erase", "clear"],
            ),
            (StdContainer::Multimap, &["insert", "erase", "clear"]),
            (
                StdContainer::UnorderedMultimap,
                &["insert", "erase", "clear"],
            ),
            (
                StdContainer::List,
                &["push_back", "push_front", "pop_back", "pop_front", "clear"],
            ),
            (
                StdContainer::Deque,
                &["push_back", "push_front", "pop_back", "pop_front", "clear"],
            ),
            (
                StdContainer::ForwardList,
                &["push_front", "pop_front", "clear"],
            ),
        ] {
            let mut apis = ApiVec::new();
            apis.push(int_container(container));
            let decided = mutators(&apis, &UnsafePolicy::AllFunctionsUnsafe);
            assert_eq!(
                decided,
                methods
                    .iter()
                    .map(|method| (*method, Ok(())))
                    .collect::<Vec<_>>(),
                "{container:?}"
            );
        }
        let mut apis = ApiVec::new();
        apis.push(pair(parse_quote! { i32 }, parse_quote! { i32 }));
        let api = apis.iter().next().unwrap();
        assert!(automatic_operations(api, &apis, &UnsafePolicy::AllFunctionsUnsafe).is_none());
    }

    #[test]
    fn wrapped_references_withhold_every_mutator_and_the_lookups() {
        let mut apis = ApiVec::new();
        apis.push(int_container(StdContainer::Multiset));
        for (_, outcome) in mutators(&apis, &UnsafePolicy::ReferencesWrappedAllFunctionsSafe) {
            assert_eq!(outcome, Err(Withheld::WrappedMutation));
        }
        let api = apis.iter().next().unwrap();
        let operations =
            automatic_operations(api, &apis, &UnsafePolicy::ReferencesWrappedAllFunctionsSafe)
                .unwrap();
        assert_eq!(
            operations.contains.map(|outcome| outcome.map(|_| ())),
            Some(Err(Withheld::WrappedKey))
        );
    }

    #[test]
    fn an_allocator_of_its_own_withholds_the_mutators_alone() {
        let mut apis = ApiVec::new();
        let mut set = int_container(StdContainer::Set);
        if let Api::ConcreteType {
            std_container: Some(facts),
            ..
        } = &mut set
        {
            facts.allocator = Err(Withheld::UserAllocator("Pool<int>".into()));
        }
        apis.push(set);
        for (_, outcome) in mutators(&apis, &UnsafePolicy::AllFunctionsUnsafe) {
            assert_eq!(outcome, Err(Withheld::UserAllocator("Pool<int>".into())));
        }
        let api = apis.iter().next().unwrap();
        let operations =
            automatic_operations(api, &apis, &UnsafePolicy::AllFunctionsUnsafe).unwrap();
        assert!(matches!(operations.contains, Some(Ok(_))));
        assert_eq!(operations.len, Ok(()));
    }

    #[test]
    fn new_needs_the_standard_functors_and_allocator_and_destruction() {
        let new = |api: Api<FnPhase>, extra: Option<Api<FnPhase>>, policy: &UnsafePolicy| {
            let mut apis = ApiVec::new();
            apis.extend(extra.into_iter());
            apis.push(api);
            let api = apis.iter().last().expect("the container was pushed");
            automatic_operations(api, &apis, policy)
                .expect("a container in the table")
                .new
        };
        let with_facts = |container, change: &dyn Fn(&mut StdContainerFacts)| {
            let mut api = int_container(container);
            if let Api::ConcreteType {
                std_container: Some(facts),
                ..
            } = &mut api
            {
                change(facts);
            }
            api
        };
        for container in [
            StdContainer::Set,
            StdContainer::Multiset,
            StdContainer::UnorderedSet,
            StdContainer::UnorderedMultiset,
            StdContainer::List,
            StdContainer::Deque,
            StdContainer::ForwardList,
            StdContainer::Multimap,
            StdContainer::UnorderedMultimap,
        ] {
            for policy in [
                UnsafePolicy::AllFunctionsUnsafe,
                UnsafePolicy::ReferencesWrappedAllFunctionsSafe,
            ] {
                assert_eq!(new(int_container(container), None, &policy), Ok(()));
            }
            let pool = Withheld::UserAllocator("Pool<int>".into());
            let allocated = with_facts(container, &|facts| facts.allocator = Err(pool.clone()));
            assert_eq!(
                new(allocated, None, &UnsafePolicy::AllFunctionsUnsafe),
                Err(pool)
            );
        }
        let descending = Withheld::UserFunctor {
            role: "comparator",
            functor: "Descending".into(),
            default: "less",
        };
        let ordered = with_facts(StdContainer::Set, &|facts| {
            facts.key = Some(Err(descending.clone()));
        });
        assert_eq!(
            new(ordered, None, &UnsafePolicy::AllFunctionsUnsafe),
            Err(descending)
        );
        let declared = Api::ForwardDeclaration {
            name: name("Item"),
            err: None,
        };
        assert!(matches!(
            new(
                multimap_of_item(),
                Some(declared),
                &UnsafePolicy::AllFunctionsUnsafe
            ),
            Err(Withheld::Undestroyable(..))
        ));
        let mut incomplete = int_container(StdContainer::List);
        if let Api::ConcreteType {
            incomplete_argument,
            ..
        } = &mut incomplete
        {
            *incomplete_argument = Some(QualifiedName::new_from_cpp_name("Item"));
        }
        assert_eq!(
            new(incomplete, None, &UnsafePolicy::AllFunctionsUnsafe),
            Err(Withheld::IncompleteArgument("Item".into()))
        );
    }

    #[test]
    fn an_unusable_key_withholds_the_mutators_taking_one() {
        let mut apis = ApiVec::new();
        let mut set = int_container(StdContainer::Set);
        if let Api::ConcreteType {
            std_container: Some(facts),
            ..
        } = &mut set
        {
            facts.key = Some(Err(Withheld::UnsupportedKey("Colour".into())));
        }
        apis.push(set);
        let unsupported = Err(Withheld::UnsupportedKey("Colour".into()));
        assert_eq!(
            mutators(&apis, &UnsafePolicy::AllFunctionsUnsafe),
            [
                ("try_insert", unsupported.clone()),
                ("erase", unsupported),
                ("clear", Ok(()))
            ]
        );
    }

    #[test]
    fn a_method_of_the_same_name_withholds_that_mutator_alone() {
        let mut apis = ApiVec::new();
        apis.push(int_container(StdContainer::Multiset));
        apis.push(Api::IgnoredItem {
            name: name("ItemList_clear"),
            err: ConvertErrorFromCpp::UnusedTemplateParam,
            note: Note::Stub(ErrorContext::new_for_method(
                crate::types::make_ident("ItemList"),
                crate::types::make_ident("clear"),
            )),
        });
        assert_eq!(
            mutators(&apis, &UnsafePolicy::AllFunctionsUnsafe),
            [
                ("insert", Ok(())),
                ("erase", Ok(())),
                ("clear", Err(Withheld::MethodClash("clear")))
            ]
        );
    }

    /// `ItemList`, a multimap from `int` to `Item`, its parts the key and
    /// `Item`.
    fn multimap_of_item() -> Api<FnPhase> {
        let mut api = int_container(StdContainer::Multimap);
        if let Api::ConcreteType {
            std_container: Some(facts),
            ..
        } = &mut api
        {
            let ty: syn::Type = parse_quote! { root::Item };
            facts.parts.push(Ok(ContainerElement {
                ty: Box::new(ty.into()),
                cpp: "Item".into(),
                deps: indexmap::IndexSet::default(),
            }));
            facts.value = Some(Err(Withheld::UnsupportedMapped("Item".into())));
        }
        api
    }

    #[test]
    fn removal_needs_every_part_destroyable() {
        let undestroyable = |why: &str| Err(Withheld::Undestroyable("Item".into(), why.into()));
        let unsupported = || Err(Withheld::UnsupportedMapped("Item".into()));
        // Taken from another block, only declared and declared by nothing.
        let mut apis = ApiVec::new();
        apis.push(Api::ExternCppType {
            name: name("Item"),
            details: autocxx_parser::ExternCppType {
                rust_path: parse_quote! { crate::ffi::Item },
                opaque: false,
            },
            pod: false,
            definition: ImportedDefinition::Class,
            instantiation_typedef: None,
        });
        apis.push(multimap_of_item());
        let imported = undestroyable(
            "it comes from another include_cpp! block, so this one does not know its destructor",
        );
        assert_eq!(
            mutators(&apis, &UnsafePolicy::AllFunctionsUnsafe),
            [
                ("insert", unsupported()),
                ("erase", imported.clone()),
                ("clear", imported)
            ]
        );
        let mut apis = ApiVec::new();
        apis.push(Api::ForwardDeclaration {
            name: name("Item"),
            err: None,
        });
        apis.push(multimap_of_item());
        let declared = undestroyable("it is only declared by the headers this block includes");
        assert_eq!(
            mutators(&apis, &UnsafePolicy::AllFunctionsUnsafe),
            [
                ("insert", unsupported()),
                ("erase", declared.clone()),
                ("clear", declared)
            ]
        );
        let mut apis = ApiVec::new();
        apis.push(multimap_of_item());
        assert_eq!(
            mutators(&apis, &UnsafePolicy::AllFunctionsUnsafe)[2],
            (
                "clear",
                undestroyable("nothing the headers this block includes declares it")
            )
        );
        // An enum C++ destroys trivially.
        let mut apis = ApiVec::new();
        let item: syn::ItemEnum = parse_quote! { pub enum Item { A } };
        apis.push(Api::Enum {
            name: name("Item"),
            item: item.into(),
        });
        apis.push(multimap_of_item());
        assert_eq!(
            mutators(&apis, &UnsafePolicy::AllFunctionsUnsafe),
            [
                ("insert", unsupported()),
                ("erase", Ok(())),
                ("clear", Ok(()))
            ]
        );
    }

    #[test]
    fn removal_goes_by_destruction_settled_before_garbage_collection() {
        let mut apis = ApiVec::new();
        apis.push(Api::ForwardDeclaration {
            name: name("Item"),
            err: None,
        });
        apis.push(multimap_of_item());
        let apis = super::withhold_automatic_iteration(apis, &UnsafePolicy::AllFunctionsUnsafe);
        // As garbage collection would, the class no longer there.
        let apis: ApiVec<FnPhase> = apis
            .into_iter()
            .filter(|api| api.name().get_final_item() != "Item")
            .collect();
        assert_eq!(
            mutators(&apis, &UnsafePolicy::AllFunctionsUnsafe)[2],
            (
                "clear",
                Err(Withheld::Undestroyable(
                    "Item".into(),
                    "it is only declared by the headers this block includes".into()
                ))
            )
        );
    }

    #[test]
    fn an_element_pushes_do_not_take_withholds_them_alone() {
        let mut apis = ApiVec::new();
        let mut list = int_container(StdContainer::List);
        if let Api::ConcreteType {
            std_container: Some(facts),
            ..
        } = &mut list
        {
            facts.value = Some(Err(Withheld::UnsupportedValue("Colour".into())));
        }
        apis.push(list);
        let unsupported = Err(Withheld::UnsupportedValue("Colour".into()));
        assert_eq!(
            mutators(&apis, &UnsafePolicy::AllFunctionsUnsafe),
            [
                ("push_back", unsupported.clone()),
                ("push_front", unsupported),
                ("pop_back", Ok(())),
                ("pop_front", Ok(())),
                ("clear", Ok(()))
            ]
        );
    }

    /// `ItemList`, a `container` whose element, or mapped type for a
    /// multimap, is the class `Item`, as the conversion leaves it.
    fn class_container(container: StdContainer) -> Api<FnPhase> {
        let mut api = int_container(container);
        if let Api::ConcreteType {
            std_container: Some(facts),
            ..
        } = &mut api
        {
            let ty: syn::Type = parse_quote! { root::Item };
            facts.value = Some(Ok(LookupKey {
                ty: Box::new(ty.into()),
                string: false,
                deps: indexmap::IndexSet::default(),
                class: Some(Box::new(ClassValue {
                    name: QualifiedName::new_from_cpp_name("Item"),
                    cpp: "Item".into(),
                    role: if container.has_mapped() {
                        "mapped type"
                    } else {
                        "element"
                    },
                    insertion: MappedClass::Unsettled,
                })),
            }));
        }
        api
    }

    fn config(movable: Option<&str>) -> autocxx_parser::IncludeCppConfig {
        let hexathorpe = syn::token::Pound(proc_macro2::Span::call_site());
        match movable {
            Some(class) => parse_quote! {
                #hexathorpe include "a.h"
                movable!(#class)
            },
            None => parse_quote! {
                #hexathorpe include "a.h"
            },
        }
    }

    fn imported(definition: ImportedDefinition) -> Api<FnPhase> {
        Api::ExternCppType {
            name: name("Item"),
            details: autocxx_parser::ExternCppType {
                rust_path: parse_quote! { crate::ffi::Item },
                opaque: false,
            },
            pod: false,
            definition,
            instantiation_typedef: None,
        }
    }

    /// The pushes, or a multimap's `insert`, once `settle_class_values` has
    /// run over `apis` under `config`.
    fn class_insertions(
        apis: ApiVec<FnPhase>,
        config: &autocxx_parser::IncludeCppConfig,
    ) -> Vec<(&'static str, Result<(), Withheld>)> {
        let apis = super::settle_class_values(apis, config, &indexmap::IndexSet::default());
        mutators(&apis, &UnsafePolicy::AllFunctionsUnsafe)
            .into_iter()
            .filter(|(method, _)| ["push_back", "push_front", "insert"].contains(method))
            .collect()
    }

    #[test]
    fn a_class_another_block_imports_is_not_moved_in_and_movable_matches_it() {
        for container in [
            StdContainer::List,
            StdContainer::ForwardList,
            StdContainer::UnorderedMultimap,
        ] {
            let role = if container.has_mapped() {
                "mapped type"
            } else {
                "element"
            };
            for movable in [false, true] {
                let config = config(movable.then_some("Item"));
                let mut apis = ApiVec::new();
                apis.push(imported(ImportedDefinition::Class));
                apis.push(class_container(container));
                let why = IMPORTED.to_string();
                let expected = if movable {
                    Withheld::UnmovableClassValue {
                        role,
                        class: "Item".into(),
                        why,
                    }
                } else {
                    Withheld::UninsertableClassValue {
                        role,
                        class: "Item".into(),
                        why,
                    }
                };
                for (_, outcome) in class_insertions(apis, &config) {
                    assert_eq!(outcome, Err(expected.clone()), "{container:?}");
                }
                assert!(config.unmatched_directives().is_empty());
            }
        }
    }

    #[test]
    fn an_enum_value_is_unsupported_and_not_asked_of_movable() {
        let config = config(Some("Item"));
        for (container, expected) in [
            (
                StdContainer::Deque,
                Withheld::UnsupportedValue("Item".into()),
            ),
            (
                StdContainer::Multimap,
                Withheld::UnsupportedMapped("Item".into()),
            ),
        ] {
            for item in [
                imported(ImportedDefinition::Enum(Box::new(syn::ItemEnum::into(
                    parse_quote! { pub enum Item { A } },
                )))),
                Api::Enum {
                    name: name("Item"),
                    item: syn::ItemEnum::into(parse_quote! { pub enum Item { A } }),
                },
            ] {
                let mut apis = ApiVec::new();
                apis.push(item);
                apis.push(class_container(container));
                for (_, outcome) in class_insertions(apis, &config) {
                    assert_eq!(outcome, Err(expected.clone()));
                }
            }
            let mut apis = ApiVec::new();
            apis.push(class_container(container));
            let blocked = std::iter::once(QualifiedName::new_from_cpp_name("Item")).collect();
            let apis = super::settle_class_values(apis, &config, &blocked);
            assert!(matches!(
                mutators(&apis, &UnsafePolicy::AllFunctionsUnsafe)[0],
                (
                    _,
                    Err(Withheld::UnsupportedValue(_) | Withheld::UnsupportedMapped(_))
                )
            ));
        }
        assert_eq!(config.unmatched_directives().len(), 1);
    }

    #[test]
    fn a_class_nothing_declares_or_only_declared_is_not_moved_in() {
        for (item, why) in [
            (None, "nothing the headers this block includes declares it"),
            (
                Some(Api::ForwardDeclaration {
                    name: name("Item"),
                    err: None,
                }),
                "it is only declared by the headers this block includes",
            ),
        ] {
            let config = config(Some("Item"));
            let mut apis = ApiVec::new();
            if let Some(item) = item {
                apis.push(item);
            }
            apis.push(class_container(StdContainer::List));
            for (_, outcome) in class_insertions(apis, &config) {
                assert_eq!(
                    outcome,
                    Err(Withheld::UnmovableClassValue {
                        role: "element",
                        class: "Item".into(),
                        why: why.into()
                    })
                );
            }
            assert!(config.unmatched_directives().is_empty());
        }
    }

    /// What `settle_class_values` decided, read after garbage collection.
    #[test]
    fn a_settled_class_value_is_moved_in_only_while_bound_and_named() {
        let value = |insertion| ClassValue {
            name: QualifiedName::new_from_cpp_name("Item"),
            cpp: "ns::Item".into(),
            role: "element",
            insertion,
        };
        let apis = ApiVec::new();
        assert_eq!(
            super::class_insertion(&value(MappedClass::Moved), &apis),
            Err(Withheld::UnboundClassValue {
                role: "element",
                class: "ns::Item".into()
            })
        );
        let unnamed = super::class_insertion(&value(MappedClass::Unstated), &apis);
        assert_eq!(
            unnamed,
            Err(Withheld::UnnamedClassValue {
                role: "element",
                class: "ns::Item".into()
            })
        );
        assert_eq!(
            unnamed.unwrap_err().to_string(),
            "its element `ns::Item` is a class, which autocxx moves into the container from a UniquePtr only where a movable!(\"ns::Item\") directive states that it is nothrow move-constructible"
        );
    }

    /// An instantiation written through an alias names the class by the
    /// alias; `movable!` matches the class's own name, as for one completed.
    #[test]
    fn movable_matches_the_class_behind_an_alias() {
        for (movable, matched) in [("Item", true), ("Alias", false)] {
            let config = config(Some(movable));
            let mut apis = ApiVec::new();
            apis.push(imported(ImportedDefinition::Class));
            let mut list = class_container(StdContainer::List);
            if let Api::ConcreteType {
                std_container: Some(facts),
                ..
            } = &mut list
            {
                if let Some(Ok(LookupKey {
                    class: Some(class), ..
                })) = facts.value.as_mut()
                {
                    class.cpp = "Alias".into();
                }
            }
            apis.push(list);
            let why = IMPORTED.to_string();
            let expected = if matched {
                Withheld::UnmovableClassValue {
                    role: "element",
                    class: "Item".into(),
                    why,
                }
            } else {
                Withheld::UninsertableClassValue {
                    role: "element",
                    class: "Item".into(),
                    why,
                }
            };
            for (_, outcome) in class_insertions(apis, &config) {
                assert_eq!(outcome, Err(expected.clone()));
            }
            assert_eq!(config.unmatched_directives().is_empty(), matched);
        }
    }
}
