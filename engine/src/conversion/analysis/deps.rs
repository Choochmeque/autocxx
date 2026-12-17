// Copyright 2022 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use crate::{
    conversion::api::{Api, HolderSurface, TypeKind},
    types::QualifiedName,
};

use super::{
    fun::{FnPhase, FnPrePhase1, PodAndDepAnalysis},
    pod::PodAnalysis,
    tdef::TypedefAnalysis,
};

pub trait HasDependencies {
    fn deps(&self) -> Box<dyn Iterator<Item = &QualifiedName> + '_>;
}

impl HasDependencies for Api<FnPrePhase1> {
    fn deps(&self) -> Box<dyn Iterator<Item = &QualifiedName> + '_> {
        match self {
            Self::Typedef {
                old_tyname,
                analysis: TypedefAnalysis { deps, .. },
                ..
            } => Box::new(old_tyname.iter().chain(deps.iter())),
            Self::Struct {
                analysis: PodAnalysis {
                    bases, field_deps, ..
                },
                ..
            } => Box::new(field_deps.iter().chain(bases.iter())),
            Self::Function { analysis, .. } => Box::new(analysis.deps.iter()),
            Self::Subclass {
                name: _,
                superclass,
                ..
            } => Box::new(std::iter::once(superclass)),
            Self::RustSubclassFn { details, .. } => Box::new(details.dependencies.iter()),
            Self::RustFn { deps, .. } => Box::new(deps.iter()),
            Self::Static { cpp_ty, .. } => Box::new(cpp_ty.iter()),
            // An associated constant needs its class to hang off.
            Self::Const {
                member: Some(member),
                ..
            } => Box::new(std::iter::once(&member.class)),
            Self::ConcreteType {
                holder_surface,
                constructor_and_allocator_deps,
                ..
            } => Box::new(
                holder_surface
                    .iter()
                    .flat_map(HolderSurface::deps)
                    .chain(constructor_and_allocator_deps.iter()),
            ),
            _ => Box::new(std::iter::empty()),
        }
    }
}

impl HasDependencies for Api<FnPhase> {
    /// Any dependencies on other APIs which this API has.
    fn deps(&self) -> Box<dyn Iterator<Item = &QualifiedName> + '_> {
        match self {
            Self::Typedef {
                old_tyname,
                analysis: TypedefAnalysis { deps, .. },
                ..
            } => Box::new(old_tyname.iter().chain(deps.iter())),
            Self::Struct {
                analysis:
                    PodAndDepAnalysis {
                        pod:
                            PodAnalysis {
                                kind: TypeKind::Pod,
                                bases,
                                field_deps,
                                ..
                            },
                        constructor_and_allocator_deps,
                        ..
                    },
                ..
            } => Box::new(
                field_deps
                    .iter()
                    .chain(bases.iter())
                    .chain(constructor_and_allocator_deps.iter()),
            ),
            Self::Struct {
                analysis:
                    PodAndDepAnalysis {
                        constructor_and_allocator_deps,
                        ..
                    },
                ..
            } => Box::new(constructor_and_allocator_deps.iter()),
            Self::Function { analysis, .. } => Box::new(analysis.deps.iter()),
            Self::Subclass {
                name: _,
                superclass,
                ..
            } => Box::new(std::iter::once(superclass)),
            Self::RustSubclassFn { details, .. } => Box::new(details.dependencies.iter()),
            Self::RustFn { deps, .. } => Box::new(deps.iter()),
            Self::Static { cpp_ty, .. } => Box::new(cpp_ty.iter()),
            // An associated constant needs its class to hang off.
            Self::Const {
                member: Some(member),
                ..
            } => Box::new(std::iter::once(&member.class)),
            Self::ConcreteType {
                holder_surface,
                constructor_and_allocator_deps,
                ..
            } => Box::new(
                holder_surface
                    .iter()
                    .flat_map(HolderSurface::deps)
                    .chain(constructor_and_allocator_deps.iter()),
            ),
            _ => Box::new(std::iter::empty()),
        }
    }
}
