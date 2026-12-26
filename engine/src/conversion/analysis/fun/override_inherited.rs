// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! What became of each `override_inherited!` directive naming a class some
//! `subclass!` directive names.

use autocxx_parser::{same_cpp_name, IncludeCppConfig};
use indexmap::map::IndexMap as HashMap;
use indexmap::set::IndexSet as HashSet;

use super::{look_up_member, Ambiguity, FnPrePhase1, MemberLookup};
use crate::conversion::api::{Api, NestedCppNames};
use crate::conversion::apivec::ApiVec;
use crate::conversion::class_graph::{ClassGraph, Unseen};
use crate::conversion::convert_error::ConvertErrorFromCpp;
use crate::conversion::using_index::{MemberImport, UsingIndex};
use crate::types::QualifiedName;
use crate::vendored_bindgen::callbacks::Visibility as CppVisibility;

/// C++ member name lookup in a class, following a using-declaration to the
/// base declarations it brings in.
pub struct InheritedLookup {
    graph: ClassGraph,
    declared_names: HashMap<QualifiedName, HashSet<String>>,
    flat_scope: HashSet<String>,
    /// Each name a class takes by a using-declaration, with the base it takes
    /// it from and the access it gives it there; `None` where that is not one
    /// base autocxx can name.
    usings: HashMap<(QualifiedName, String), Option<(QualifiedName, CppVisibility)>>,
    /// Each name a class declares a function of itself.
    own_functions: HashSet<(QualifiedName, String)>,
}

/// An inherited virtual method declaration the override pass asks about.
#[derive(Clone, Copy)]
pub struct Declaration<'a> {
    /// The class declaring it.
    pub base: &'a QualifiedName,
    pub cpp_name: &'a str,
    pub rust_name: &'a str,
    pub is_pure: bool,
    pub is_final: bool,
}

/// What [`InheritedLookup::find`] finds.
pub struct Found {
    pub lookup: MemberLookup,
    /// The class whose using-declaration led to the base, and the access it
    /// gives the name there.
    pub through_using: Option<(QualifiedName, CppVisibility)>,
    /// Lookup stopped at a using-declaration in this class which could not be
    /// followed.
    pub unfollowed_using: Option<QualifiedName>,
}

impl InheritedLookup {
    pub fn new(
        graph: ClassGraph,
        declared: (HashMap<QualifiedName, HashSet<String>>, HashSet<String>),
        apis: &ApiVec<FnPrePhase1>,
        written: &UsingIndex,
        imports_by_base: &HashMap<QualifiedName, Vec<MemberImport>>,
    ) -> Self {
        let own_functions: HashSet<_> = apis
            .iter()
            .filter_map(|api| match api {
                Api::Function {
                    name,
                    fun,
                    analysis,
                } => match &analysis.kind {
                    super::FnKind::Method { impl_for, .. } => Some((
                        impl_for.clone(),
                        super::signature_check::member_key(name, fun),
                    )),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        let mut usings = HashMap::new();
        for api in apis.iter() {
            let Api::Struct { name, .. } = api else {
                continue;
            };
            for using in written.in_class(&name.name) {
                let key = (name.name.clone(), using.name.clone());
                // The base an import came from is the end of any chain of
                // using-declarations, not the class this one names; a class
                // on the way declaring a member of the name merges it in.
                let followed = using.source_scope.as_ref().and_then(|_| {
                    imports_by_base.iter().find_map(|(base, imports)| {
                        imports.iter().find_map(|import| {
                            (import.importer == name.name
                                && import.name == using.name
                                && !import.through.iter().any(|class| {
                                    own_functions.contains(&(class.clone(), using.name.clone()))
                                }))
                            .then(|| (base.clone(), import.visibility))
                        })
                    })
                });
                usings.insert(key, followed);
            }
        }
        let (declared_names, flat_scope) = declared;
        Self {
            graph,
            declared_names,
            flat_scope,
            usings,
            own_functions,
        }
    }

    /// Plain C++ member name lookup.
    #[must_use]
    pub fn look_up(&self, class: &QualifiedName, name: &str) -> MemberLookup {
        look_up_member(
            &self.graph,
            &self.declared_names,
            &self.flat_scope,
            class,
            name,
        )
    }

    /// Lookup of `name` in `class`, where a class which takes the name only by
    /// a using-declaration stands for the base it takes it from.
    #[must_use]
    pub fn find(&self, class: &QualifiedName, name: &str) -> Found {
        let lookup = self.look_up(class, name);
        let Some(found) = lookup.one_class() else {
            return Found {
                lookup,
                through_using: None,
                unfollowed_using: None,
            };
        };
        let key = (found.clone(), name.to_string());
        match self.usings.get(&key) {
            Some(Some((base, visibility))) if !self.own_functions.contains(&key) => Found {
                lookup: match lookup {
                    MemberLookup::Ambiguous(_) => {
                        MemberLookup::Ambiguous(Ambiguity::Subobjects(base.clone()))
                    }
                    _ => MemberLookup::Found(base.clone()),
                },
                through_using: Some((found.clone(), *visibility)),
                unfollowed_using: None,
            },
            Some(None) if !self.own_functions.contains(&key) => Found {
                unfollowed_using: Some(found.clone()),
                lookup,
                through_using: None,
            },
            _ => Found {
                lookup,
                through_using: None,
                unfollowed_using: None,
            },
        }
    }
}

/// One `override_inherited!` directive and what function analysis found for
/// the method it names.
struct Request {
    /// The superclass as the directive spells it.
    written: String,
    /// The method as the directive spells it.
    method: String,
    /// The method as autocxx compares it with the names C++ declares.
    method_key: String,
    /// The items made for the overrides of the method's declarations, which
    /// a later pass may still discard.
    granted: Vec<QualifiedName>,
    /// Why one declaration of the method cannot be overridden, for a reason
    /// which holds for the whole name: where it is declared, or how the
    /// superclass reaches it.
    refused: Option<ConvertErrorFromCpp>,
    /// Why one declaration cannot be overridden, for a reason of its own
    /// signature, which leaves it to C++ as it would one the superclass
    /// declares.
    left_to_cpp: Option<ConvertErrorFromCpp>,
}

/// An `override_inherited!` directive function analysis obeyed, with the
/// items it made: it is refused after all where a later pass discards every
/// override among them.
#[derive(Clone, Debug)]
pub struct Grant {
    /// The superclass as the directive spells it.
    pub superclass: String,
    pub method: String,
    /// The `_super` helpers and overrides made, in the order made.
    pub items: Vec<QualifiedName>,
    /// Why a declaration of the method was left to C++, if one was.
    pub left_to_cpp: Option<ConvertErrorFromCpp>,
}

/// What C++ name lookup in the superclass finds for a method no declaration
/// of which reached [`Requests::grant`] or a refusal.
pub enum Unanswered {
    Nothing,
    /// Lookup stops at a using-declaration in this class which autocxx
    /// cannot follow to one base.
    UnfollowedUsing(QualifiedName),
    Ambiguous,
    /// Lookup reaches a class whose bases the graph does not all see.
    Unknown(Unseen),
    /// Declared by a class template instantiation among the bases, spelled
    /// as C++ spells it.
    ThroughInstantiation(String),
    /// Declared by the superclass itself.
    Own,
    /// Declared by this base, whose declarations of the name are all pure
    /// virtual: those are overridden without the directive.
    OnlyPure(QualifiedName),
    /// Declared by this base, not as a virtual method.
    NotVirtual(QualifiedName),
}

/// The `override_inherited!` directives naming a subclassed class, by that
/// class.
pub struct Requests {
    by_superclass: HashMap<QualifiedName, Vec<Request>>,
}

impl Requests {
    /// The directives naming one of `superclasses`. One naming another class
    /// is refused where no subclass of it is found, see
    /// [`crate::conversion`].
    #[must_use]
    pub fn new(
        config: &IncludeCppConfig,
        nested_cpp_names: &NestedCppNames,
        superclasses: &[QualifiedName],
    ) -> Self {
        let mut by_superclass: HashMap<QualifiedName, Vec<Request>> = HashMap::new();
        for (spelling, method) in config.override_inherited_requests() {
            let superclass = nested_cpp_names.name_for_spelling(spelling.cpp());
            if superclasses.contains(&superclass) {
                by_superclass.entry(superclass).or_default().push(Request {
                    written: spelling.written().to_string(),
                    method: method.written().to_string(),
                    method_key: method.canonical().to_string(),
                    granted: Vec::new(),
                    refused: None,
                    left_to_cpp: None,
                });
            }
        }
        Self { by_superclass }
    }

    fn request_mut(&mut self, superclass: &QualifiedName, method: &str) -> Option<&mut Request> {
        self.by_superclass
            .get_mut(superclass)?
            .iter_mut()
            .find(|request| same_cpp_name(&request.method_key, method))
    }

    #[must_use]
    pub fn is_requested(&self, superclass: &QualifiedName, method: &str) -> bool {
        self.by_superclass.get(superclass).is_some_and(|requests| {
            requests
                .iter()
                .any(|request| same_cpp_name(&request.method_key, method))
        })
    }

    /// Record the items made for an override of one declaration of the
    /// method.
    pub fn grant(
        &mut self,
        superclass: &QualifiedName,
        method: &str,
        items: impl IntoIterator<Item = QualifiedName>,
    ) {
        if let Some(request) = self.request_mut(superclass, method) {
            request.granted.extend(items);
        }
    }

    /// Record a reason which refuses the directive.
    pub fn refuse(&mut self, superclass: &QualifiedName, method: &str, err: ConvertErrorFromCpp) {
        if let Some(request) = self.request_mut(superclass, method) {
            request.refused.get_or_insert(err);
        }
    }

    /// Record a declaration left to C++, which refuses the directive only
    /// where no other declaration of the name is overridden.
    pub fn leave_to_cpp(
        &mut self,
        superclass: &QualifiedName,
        method: &str,
        err: ConvertErrorFromCpp,
    ) {
        if let Some(request) = self.request_mut(superclass, method) {
            request.left_to_cpp.get_or_insert(err);
        }
    }

    /// The first directive naming each superclass which cannot be obeyed,
    /// and why, and each of the others with the items made for it.
    /// `unanswered` says what C++ name lookup in a superclass finds for a
    /// method nothing was recorded about.
    #[must_use]
    pub fn settle(
        self,
        unanswered: impl Fn(&QualifiedName, &str) -> Unanswered,
    ) -> (
        HashMap<QualifiedName, ConvertErrorFromCpp>,
        HashMap<QualifiedName, Vec<Grant>>,
    ) {
        let mut refusals = HashMap::new();
        let mut grants: HashMap<QualifiedName, Vec<Grant>> = HashMap::new();
        for (superclass, requests) in self.by_superclass {
            let refusal = requests.into_iter().find_map(|request| {
                let granted = !request.granted.is_empty();
                let reason = match (request.refused, granted, request.left_to_cpp) {
                    (Some(reason), _, _) | (None, false, Some(reason)) => reason,
                    (None, true, left_to_cpp) => {
                        grants.entry(superclass.clone()).or_default().push(Grant {
                            superclass: request.written,
                            method: request.method,
                            items: request.granted,
                            left_to_cpp,
                        });
                        return None;
                    }
                    (None, false, None) => match unanswered(&superclass, &request.method_key) {
                        Unanswered::Nothing => {
                            ConvertErrorFromCpp::OverrideInheritedNotFound(superclass.to_cpp_name())
                        }
                        Unanswered::Ambiguous => ConvertErrorFromCpp::OverrideInheritedAmbiguous,
                        Unanswered::Unknown(unseen) => {
                            ConvertErrorFromCpp::OverrideInheritedUnseen(unseen.describe())
                        }
                        Unanswered::ThroughInstantiation(base) => {
                            ConvertErrorFromCpp::OverrideOfInstantiationVirtual(base)
                        }
                        Unanswered::UnfollowedUsing(class) => {
                            ConvertErrorFromCpp::OverrideInheritedUnfollowedUsing(
                                class.to_cpp_name(),
                            )
                        }
                        Unanswered::Own => ConvertErrorFromCpp::OverrideInheritedOwnMethod(
                            superclass.to_cpp_name(),
                        ),
                        Unanswered::OnlyPure(base) => {
                            ConvertErrorFromCpp::OverrideInheritedOnlyPure(base.to_cpp_name())
                        }
                        Unanswered::NotVirtual(base) => {
                            ConvertErrorFromCpp::OverrideInheritedNotVirtual(base.to_cpp_name())
                        }
                    },
                };
                Some(ConvertErrorFromCpp::OverrideInheritedRefused {
                    superclass: request.written,
                    method: request.method,
                    reason: Box::new(reason),
                })
            });
            if let Some(refusal) = refusal {
                refusals.insert(superclass, refusal);
            }
        }
        (refusals, grants)
    }
}
