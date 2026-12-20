// Copyright 2020 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use indexmap::map::IndexMap as HashMap;
use indexmap::set::IndexSet as HashSet;
use syn::Type;

use autocxx_parser::IncludeCppConfig;

use crate::{
    conversion::{
        api::{Api, ConcreteProvenance, NestedCppNames},
        apivec::ApiVec,
        std_containers::{ContainerElement, Withheld},
    },
    types::QualifiedName,
};

use super::{
    deps::HasDependencies,
    fun::{function_value_types, FnPhase},
    tdef::instantiable_concrete_types,
};

/// This is essentially mark-and-sweep garbage collection of the
/// [Api]s that we've discovered. Why do we do this, you might wonder?
/// It seems a bit strange given that we pass an explicit allowlist
/// to bindgen.
/// There are two circumstances under which we want to discard
/// some of the APIs we encounter parsing the bindgen.
/// 1) We simplify some struct to be non-POD. In this case, we'll
///    discard all the fields within it. Those fields can be, and
///    in fact often _are_, stuff which we have trouble converting
///    e.g. `std::string` or `std::string::value_type` or
///    `my_derived_thing<std::basic_string::value_type>` or some
///    other permutation. In such cases, we want to discard those
///    field types with prejudice.
/// 2) block! may be used to ban certain APIs. This often eliminates
///    some methods from a given struct/class. In which case, we
///    don't care about the other parameter types passed into those
///    APIs either.
pub fn filter_apis_by_following_edges_from_allowlist(
    apis: ApiVec<FnPhase>,
    config: &IncludeCppConfig,
    iterable_roots: &[QualifiedName],
) -> ApiVec<FnPhase> {
    // A concrete template instantiation the user declared `instantiable!` is
    // named by a directive as surely as an allowlisted class is: the name
    // autocxx gave the instantiation is its own invention rather than anything
    // the user wrote, so `is_on_allowlist` cannot recognise it. Everything
    // which hangs off one is something autocxx synthesized because of that
    // directive - its special members and allocators, the member functions of
    // its class template, and the note saying why one of those members could
    // not be generated - and a method is otherwise kept only where an
    // allowlist directive names its type. The special members are also reached
    // through the instantiation's own dependencies; the members and the notes
    // have nothing else at all to keep them. See google/autocxx#723.
    let mut todos = roots(&apis, config, iterable_roots);
    // A function value type's members are named by no directive; they are
    // kept with the type, which may be a typedef with nowhere to list them.
    let function_value_members = function_value_types(&apis);
    let mut by_typename: HashMap<QualifiedName, ApiVec<FnPhase>> = HashMap::new();
    for api in apis.into_iter() {
        let tn = api.name().clone();
        by_typename.entry(tn).or_default().push(api);
    }
    let mut done = HashSet::new();
    let mut output = ApiVec::new();
    while !todos.is_empty() {
        let todo = todos.remove(0);
        if done.contains(&todo) {
            continue;
        }
        if let Some(mut these_apis) = by_typename.swap_remove(&todo) {
            todos.extend(these_apis.iter().flat_map(|api| api.deps().cloned()));
            output.append(&mut these_apis);
        } // otherwise, probably an intrinsic e.g. uint32_t.
        if let Some(members) = function_value_members.get(&todo) {
            todos.extend(members.iter().cloned());
        }
        done.insert(todo);
    }
    retain_std_container_elements(output, by_typename)
}

/// What the garbage collection starts from: what a directive names.
fn roots(
    apis: &ApiVec<FnPhase>,
    config: &IncludeCppConfig,
    iterable_roots: &[QualifiedName],
) -> Vec<QualifiedName> {
    let nested_cpp_names = NestedCppNames::new(config, apis.iter().map(Api::name_info));
    let instantiable = instantiable_concrete_types(apis, config);
    apis.iter()
        .filter(|api| {
            api.allowlist_names(&nested_cpp_names)
                .any(|name| config.is_on_allowlist(&name))
                || instantiable.contains(&api.name_for_allowlist())
                || iterable_roots.contains(api.name())
        })
        .map(Api::name)
        .cloned()
        .collect()
}

/// What `apis`, already collected, keep only because a holder or a map holds
/// it: a map's mapped class, say, which the block names nowhere else.
pub fn held_only(
    apis: &ApiVec<FnPhase>,
    config: &IncludeCppConfig,
    iterable_roots: &[QualifiedName],
) -> HashSet<QualifiedName> {
    let function_value_members = function_value_types(apis);
    let mut by_typename: HashMap<&QualifiedName, Vec<&Api<FnPhase>>> = HashMap::new();
    for api in apis.iter() {
        by_typename.entry(api.name()).or_default().push(api);
    }
    let mut todos = roots(apis, config, iterable_roots);
    let mut reached: HashSet<QualifiedName> = HashSet::new();
    while let Some(todo) = todos.pop() {
        if !reached.insert(todo.clone()) {
            continue;
        }
        for api in by_typename.get(&todo).into_iter().flatten() {
            todos.extend(deps_besides_holdings(api).cloned());
        }
        if let Some(members) = function_value_members.get(&todo) {
            todos.extend(members.iter().cloned());
        }
    }
    apis.iter()
        .map(Api::name)
        .filter(|name| !reached.contains(*name))
        .cloned()
        .collect()
}

/// `api`'s dependencies, less what a holder or a map holds.
fn deps_besides_holdings(api: &Api<FnPhase>) -> Box<dyn Iterator<Item = &QualifiedName> + '_> {
    match api {
        Api::ConcreteType {
            constructor_and_allocator_deps,
            ..
        } => Box::new(constructor_and_allocator_deps.iter()),
        _ => api.deps(),
    }
}

/// Keeps what each surviving standard container's iteration, and each
/// surviving pair's accessors, need beyond what the allowlist kept: only
/// completed instantiations, which each bridge names by a name of its own,
/// and types taken from another block. Anything else - a class, or anything
/// one of those needs in turn, a map's mapped class say - binding it here
/// could define cxx's support for it a second time beside another block's,
/// so iteration, or that one accessor, is withheld instead.
fn retain_std_container_elements(
    output: ApiVec<FnPhase>,
    mut pool: HashMap<QualifiedName, ApiVec<FnPhase>>,
) -> ApiVec<FnPhase> {
    let mut output: Vec<Api<FnPhase>> = output.into_iter().collect();
    loop {
        let bound: HashSet<QualifiedName> = output.iter().map(|api| api.name().clone()).collect();
        let mut kept_more = false;
        for index in 0..output.len() {
            let Api::ConcreteType {
                std_container: Some(facts),
                ..
            } = &output[index]
            else {
                continue;
            };
            let outcomes: Vec<Result<Vec<QualifiedName>, Withheld>> = facts
                .members()
                .map(|(_, member)| match member {
                    Ok(element) => needed_for(element, &bound, &pool),
                    Err(why) => Err(why.clone()),
                })
                .collect();
            for (index_in_facts, outcome) in outcomes.into_iter().enumerate() {
                match outcome {
                    Err(why) => {
                        if let Api::ConcreteType {
                            std_container: Some(facts),
                            ..
                        } = &mut output[index]
                        {
                            if let Some(member) = facts.members_mut().nth(index_in_facts) {
                                *member = Err(why);
                            }
                        }
                    }
                    Ok(needed) => {
                        for name in needed {
                            if let Some(apis) = pool.swap_remove(&name) {
                                output.extend(apis.into_iter());
                                kept_more = true;
                            }
                        }
                    }
                }
            }
        }
        if !kept_more {
            return output.into_iter().collect();
        }
    }
}

/// What has to be kept for `element`, or why it may not be.
fn needed_for(
    element: &ContainerElement,
    bound: &HashSet<QualifiedName>,
    pool: &HashMap<QualifiedName, ApiVec<FnPhase>>,
) -> Result<Vec<QualifiedName>, Withheld> {
    let mut todo: Vec<QualifiedName> = element.deps.iter().cloned().collect();
    let mut seen = HashSet::new();
    let mut needed = Vec::new();
    while let Some(dep) = todo.pop() {
        if bound.contains(&dep) || !seen.insert(dep.clone()) {
            continue;
        }
        // Built in, or declared by nothing: settled elsewhere.
        let Some(apis) = pool.get(&dep) else {
            continue;
        };
        if apis.iter().all(binds_alike_in_every_block) {
            // A container kept here settles its own iteration in turn.
            todo.extend(apis.iter().flat_map(|api| api.deps()).cloned());
            needed.push(dep);
        } else if let Some(Api::ConcreteType { cpp_definition, .. }) = apis.iter().next() {
            let itself: crate::minisyn::Type = Type::Path(dep.to_type_path()).into();
            return Err(if *element.ty == itself {
                Withheld::UnboundInstantiation(cpp_definition.clone())
            } else {
                Withheld::ElementNeedsInstantiation(element.cpp.clone(), cpp_definition.clone())
            });
        } else if element.deps.contains(&dep) && element.cpp == dep.to_cpp_name() {
            return Err(Withheld::UnboundElement(element.cpp.clone()));
        } else {
            return Err(Withheld::ElementNeedsUnbound(
                element.cpp.clone(),
                dep.to_cpp_name(),
            ));
        }
    }
    Ok(needed)
}

/// Whether binding `api` in this block as well as in another defines nothing
/// twice and owns nothing: a completed instantiation, which gets no
/// smart-pointer support of its own, or a type another block binds. Any
/// other concrete type is named per bridge too, but brings `UniquePtr`
/// support which instantiates its destructor.
const fn binds_alike_in_every_block(api: &Api<FnPhase>) -> bool {
    matches!(
        api,
        Api::ConcreteType {
            provenance: ConcreteProvenance::CanonicalSpecialization,
            ..
        } | Api::ExternCppType { .. }
    )
}

#[cfg(test)]
mod tests {
    use super::binds_alike_in_every_block;
    use crate::conversion::{
        analysis::fun::FnPhase,
        api::{Api, ApiName, ConcreteProvenance},
    };
    use crate::types::QualifiedName;

    fn concrete(provenance: ConcreteProvenance) -> Api<FnPhase> {
        Api::ConcreteType {
            name: ApiName::new_from_qualified_name(QualifiedName::new_from_cpp_name(
                "Range_int_AutocxxConcrete",
            )),
            rs_definition: None,
            cpp_definition: "Range<int>".into(),
            function_value: None,
            holder_surface: None,
            constructor_and_allocator_deps: Vec::new(),
            incomplete_argument: None,
            provenance,
            std_container: None,
        }
    }

    /// A container's element is bound beside it only where that owns
    /// nothing: a completed instantiation. One bindgen writes out in full is
    /// named per bridge as well, but would bring its smart-pointer support.
    #[test]
    fn only_completed_instantiations_bind_alike() {
        assert!(binds_alike_in_every_block(&concrete(
            ConcreteProvenance::CanonicalSpecialization
        )));
        assert!(!binds_alike_in_every_block(&concrete(
            ConcreteProvenance::Written
        )));
        assert!(!binds_alike_in_every_block(&concrete(
            ConcreteProvenance::Directive
        )));
    }
}
