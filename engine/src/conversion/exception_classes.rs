// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The classes `exception!` registers, each resolved to the class autocxx
//! generated for it.

use autocxx_parser::IncludeCppConfig;
use indexmap::set::IndexSet as HashSet;

use super::{
    analysis::{fun::FnPhase, fun::PodAndDepAnalysis, pod::PodAnalysis},
    api::{Api, NestedCppNames, TypeKind},
    apivec::ApiVec,
    ConvertErrorFromCpp,
};
use crate::types::QualifiedName;

/// The classes `exception!` registers in one block, in the order of the
/// entries the block's C++ copy holder keeps for them: the copy of class `i`
/// is in entry `i`, and `autocxx::ExceptionClass` is implemented for class
/// `i` with index `i`.
#[derive(Default)]
pub(crate) struct ExceptionClasses(Vec<QualifiedName>);

impl ExceptionClasses {
    /// Each `exception!` request, resolved to the class it names. A request
    /// naming nothing, or something autocxx cannot copy into a
    /// `cxx::UniquePtr`, is refused. Two requests naming one class register
    /// it once.
    pub(crate) fn find(
        config: &IncludeCppConfig,
        apis: &ApiVec<FnPhase>,
    ) -> Result<Self, ConvertErrorFromCpp> {
        let nested_cpp_names = NestedCppNames::new(config, apis.iter().map(|api| api.name_info()));
        let mut classes: HashSet<QualifiedName> = HashSet::new();
        for request in config.exception_classes() {
            let named: Vec<&Api<FnPhase>> = apis
                .iter()
                .filter(|api| !matches!(api, Api::Function { .. }))
                .filter(|api| {
                    nested_cpp_names
                        .spellings(api.name())
                        .any(|spelling| spelling == request)
                })
                .collect();
            let class = named
                .iter()
                .find(|api| matches!(api, Api::Struct { .. }))
                .or_else(|| named.first())
                .ok_or_else(|| ConvertErrorFromCpp::ExceptionClassNotFound(request.to_string()))?;
            classes.insert(resolve(config, request, class)?);
        }
        Ok(Self(classes.into_iter().collect()))
    }

    #[cfg(test)]
    pub(crate) fn for_test(classes: Vec<QualifiedName>) -> Self {
        Self(classes)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &QualifiedName> {
        self.0.iter()
    }
}

fn resolve(
    config: &IncludeCppConfig,
    request: &str,
    api: &Api<FnPhase>,
) -> Result<QualifiedName, ConvertErrorFromCpp> {
    let refuse =
        |reason| ConvertErrorFromCpp::ExceptionClassNotOwnable(request.to_string(), reason);
    match api {
        Api::Struct {
            name,
            analysis:
                PodAndDepAnalysis {
                    pod:
                        PodAnalysis {
                            num_generics, kind, ..
                        },
                    constructors,
                    ..
                },
            ..
        } => {
            // The terms on which Rust codegen gives a class its
            // `impl UniquePtr<T> {}`.
            if *num_generics > 0 {
                Err(ConvertErrorFromCpp::ExceptionClassNotAClass(
                    request.to_string(),
                ))
            } else if config.exclude_impls {
                Err(refuse(
                    "exclude_impls!() withholds the UniquePtr support autocxx would give it",
                ))
            } else if matches!(kind, TypeKind::Abstract) {
                Err(ConvertErrorFromCpp::ExceptionClassAbstract(
                    request.to_string(),
                ))
            } else if !constructors.destructor || constructors.undestroyable_member.is_some() {
                Err(refuse(
                    "autocxx cannot destroy one, because its destructor is inaccessible or \
                     cannot be written in this translation unit",
                ))
            } else {
                Ok(name.name.clone())
            }
        }
        Api::IgnoredItem { err, .. } => Err(ConvertErrorFromCpp::ExceptionClassNotGenerated(
            request.to_string(),
            Box::new(err.clone()),
        )),
        Api::ForwardDeclaration { .. } => Err(ConvertErrorFromCpp::ExceptionClassIncomplete(
            request.to_string(),
        )),
        Api::ExternCppType { .. } => Err(ConvertErrorFromCpp::ExceptionClassFromAnotherBlock(
            request.to_string(),
        )),
        _ => Err(ConvertErrorFromCpp::ExceptionClassNotAClass(
            request.to_string(),
        )),
    }
}
