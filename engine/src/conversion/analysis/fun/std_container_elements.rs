// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use syn::Type;

use super::{FnAnalyzer, FnPrePhase3};
use crate::conversion::{
    analysis::type_converter::add_analysis,
    api::Api,
    apivec::ApiVec,
    std_containers::{element_of, ContainerElement, StdContainer, StdContainerFacts, Withheld},
};
use crate::types::QualifiedName;

impl FnAnalyzer<'_> {
    /// Converts the element of each instantiation of a standard container in
    /// the table, which is what its iteration hands out.
    ///
    /// Last of the conversions, so that the elements' new concrete types are
    /// named after every type the signatures name, as they were before
    /// elements were converted at all. An element which is itself such a
    /// container is settled in turn.
    pub(super) fn settle_std_container_elements(
        &mut self,
        mut apis: ApiVec<FnPrePhase3>,
    ) -> ApiVec<FnPrePhase3> {
        loop {
            let mut settled_any = false;
            let mut manufactured = ApiVec::new();
            apis = apis
                .into_iter()
                .map(|api| match api {
                    Api::ConcreteType {
                        name,
                        rs_definition: Some(rs_definition),
                        cpp_definition,
                        holder_surface: None,
                        constructor_and_allocator_deps,
                        incomplete_argument,
                        provenance,
                        std_container: None,
                    } => {
                        let std_container = container_of(&rs_definition).map(|container| {
                            settled_any = true;
                            let element = match &incomplete_argument {
                                Some(argument) => {
                                    Err(Withheld::IncompleteArgument(argument.to_cpp_name()))
                                }
                                None => self.convert_element(&rs_definition, &mut manufactured),
                            };
                            Box::new(StdContainerFacts { container, element })
                        });
                        Api::ConcreteType {
                            name,
                            rs_definition: Some(rs_definition),
                            cpp_definition,
                            holder_surface: None,
                            constructor_and_allocator_deps,
                            incomplete_argument,
                            provenance,
                            std_container,
                        }
                    }
                    _ => api,
                })
                .collect();
            apis.extend(manufactured.into_iter().map(add_analysis));
            if !settled_any {
                return apis;
            }
        }
    }

    fn convert_element(
        &mut self,
        rs_definition: &Type,
        manufactured: &mut ApiVec<crate::conversion::api::NullPhase>,
    ) -> Result<ContainerElement, Withheld> {
        let Some((element, spelling)) = element_of(rs_definition) else {
            return Err(Withheld::UnsupportedElement(
                quote::ToTokens::to_token_stream(rs_definition).to_string(),
            ));
        };
        match self.type_converter.convert_container_element(element) {
            Ok(mut converted) => {
                manufactured.append(&mut converted.extra_apis);
                Ok(ContainerElement {
                    ty: Box::new(converted.ty.into()),
                    cpp: spelling,
                    deps: converted.types_encountered,
                })
            }
            Err(err) => Err(Withheld::ElementNotGenerated(spelling, err.to_string())),
        }
    }
}

/// The table's entry for the template `rs_definition` instantiates.
fn container_of(rs_definition: &Type) -> Option<StdContainer> {
    match rs_definition {
        Type::Path(typ) if typ.qself.is_none() => {
            StdContainer::of(&QualifiedName::from_type_path(typ))
        }
        _ => None,
    }
}
