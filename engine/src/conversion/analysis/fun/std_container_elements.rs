// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use indexmap::set::IndexSet as HashSet;
use syn::Type;

use super::{FnAnalyzer, FnPrePhase3};
use crate::conversion::{
    analysis::type_converter::{add_analysis, MemberQualification},
    api::{Api, MappedClass},
    apivec::ApiVec,
    std_containers::{
        argument_of, check_allocator, inserted_value, lookup_key, multimap_element, raw_argument,
        ClassValue, ContainerElement, InsertedKind, LookupKey, StdContainer, StdContainerFacts,
        Withheld,
    },
};
use crate::types::QualifiedName;

impl FnAnalyzer<'_> {
    /// Converts the element of each instantiation of a standard container in
    /// the table, which is what its iteration hands out, and each member of
    /// each `std::pair`, which is what its accessors hand out.
    ///
    /// Last of the conversions, so that the elements' new concrete types are
    /// named after every type the signatures name, as they were before
    /// elements were converted at all. An element which is itself such a
    /// container, or a pair, is settled in turn.
    ///
    /// A pair a `concrete!` directive registered has no arguments of its own:
    /// it is settled from the ones the first conversion reaching the same
    /// type found, if any did.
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
                        rs_definition: None,
                        cpp_definition,
                        function_value,
                        holder_surface: None,
                        constructor_and_allocator_deps,
                        incomplete_argument,
                        provenance,
                        std_container: None,
                    } => {
                        let std_container = self
                            .type_converter
                            .definition_found_for(&name.name)
                            .filter(|definition| {
                                container_of(definition) == Some(StdContainer::Pair)
                            })
                            .map(|definition| {
                                settled_any = true;
                                Box::new(self.convert_pair(
                                    &definition,
                                    incomplete_argument.as_ref(),
                                    &mut manufactured,
                                ))
                            });
                        Api::ConcreteType {
                            name,
                            rs_definition: None,
                            cpp_definition,
                            function_value,
                            holder_surface: None,
                            constructor_and_allocator_deps,
                            incomplete_argument,
                            provenance,
                            std_container,
                        }
                    }
                    Api::ConcreteType {
                        name,
                        rs_definition: Some(rs_definition),
                        cpp_definition,
                        function_value,
                        holder_surface: None,
                        constructor_and_allocator_deps,
                        incomplete_argument,
                        provenance,
                        std_container: None,
                    } => {
                        let std_container = container_of(&rs_definition).map(|container| {
                            settled_any = true;
                            if container == StdContainer::Pair {
                                return Box::new(self.convert_pair(
                                    &rs_definition,
                                    incomplete_argument.as_ref(),
                                    &mut manufactured,
                                ));
                            }
                            let element = match (&incomplete_argument, container) {
                                (Some(argument), _) => {
                                    Err(Withheld::IncompleteArgument(argument.to_cpp_name()))
                                }
                                (
                                    None,
                                    StdContainer::Multimap | StdContainer::UnorderedMultimap,
                                ) => {
                                    self.convert_multimap_element(&rs_definition, &mut manufactured)
                                }
                                (None, _) => {
                                    self.convert_argument(&rs_definition, 0, &mut manufactured)
                                }
                            };
                            let key = container.is_keyed().then(|| {
                                incomplete_argument.as_ref().map_or_else(
                                    || {
                                        self.convert_key(
                                            &rs_definition,
                                            container,
                                            &mut manufactured,
                                        )
                                    },
                                    |argument| {
                                        Err(Withheld::IncompleteArgument(argument.to_cpp_name()))
                                    },
                                )
                            });
                            let value =
                                (container.is_sequence() || container.has_mapped()).then(|| {
                                    match &incomplete_argument {
                                        Some(argument) => Err(Withheld::IncompleteArgument(
                                            argument.to_cpp_name(),
                                        )),
                                        None => self.convert_value(
                                            &rs_definition,
                                            container,
                                            &mut manufactured,
                                        ),
                                    }
                                });
                            let parts = match (&incomplete_argument, container) {
                                (
                                    None,
                                    StdContainer::Multimap | StdContainer::UnorderedMultimap,
                                ) => (0..2)
                                    .map(|index| {
                                        self.convert_argument(
                                            &rs_definition,
                                            index,
                                            &mut manufactured,
                                        )
                                    })
                                    .collect(),
                                _ => vec![element.clone()],
                            };
                            let allocator = match &incomplete_argument {
                                Some(argument) => {
                                    Err(Withheld::IncompleteArgument(argument.to_cpp_name()))
                                }
                                None => self.check_allocator(
                                    &rs_definition,
                                    container,
                                    &mut manufactured,
                                ),
                            };
                            Box::new(StdContainerFacts {
                                container,
                                element,
                                second: None,
                                key,
                                value,
                                parts,
                                allocator,
                                destruction: None,
                            })
                        });
                        Api::ConcreteType {
                            name,
                            rs_definition: Some(rs_definition),
                            cpp_definition,
                            function_value,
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

    /// The members of the pair `rs_definition`. One which is only declared
    /// leaves the pair nothing to convert: its definition cannot be
    /// instantiated.
    fn convert_pair(
        &mut self,
        rs_definition: &Type,
        incomplete_argument: Option<&QualifiedName>,
        manufactured: &mut ApiVec<crate::conversion::api::NullPhase>,
    ) -> StdContainerFacts {
        let mut member = |index| {
            incomplete_argument.map_or_else(
                || self.convert_pair_member(rs_definition, index, manufactured),
                |argument| Err(Withheld::IncompleteArgument(argument.to_cpp_name())),
            )
        };
        let element = member(0);
        let second = member(1);
        StdContainerFacts {
            container: StdContainer::Pair,
            parts: vec![element.clone(), second.clone()],
            element,
            second: Some(second),
            key: None,
            value: None,
            allocator: Ok(()),
            destruction: None,
        }
    }

    /// Whether the allocator of the `container` `rs_definition` is
    /// `std::allocator` of its element, arguments converted as the key's
    /// functors' are.
    fn check_allocator(
        &mut self,
        rs_definition: &Type,
        container: StdContainer,
        manufactured: &mut ApiVec<crate::conversion::api::NullPhase>,
    ) -> Result<(), Withheld> {
        let mut convert = |ty: &Type| -> Result<Type, String> {
            let mut converted = self
                .type_converter
                .convert_container_element(ty.clone())
                .map_err(|err| err.to_string())?;
            manufactured.append(&mut converted.extra_apis);
            Ok(converted.ty)
        };
        check_allocator(rs_definition, container, &mut convert)
    }

    /// The key of the keyed `container` `rs_definition`, as the methods
    /// taking one take it: converted as iteration's element or a pair's
    /// member is, so the same Rust type. What a conversion manufactures is
    /// kept as an element's is, for the collector to drop if nothing needs
    /// it.
    fn convert_key(
        &mut self,
        rs_definition: &Type,
        container: StdContainer,
        manufactured: &mut ApiVec<crate::conversion::api::NullPhase>,
    ) -> Result<LookupKey, Withheld> {
        let mut deps = HashSet::new();
        let mut convert = |ty: &Type| -> Result<Type, String> {
            let mut converted = self
                .type_converter
                .convert_container_element(ty.clone())
                .map_err(|err| err.to_string())?;
            manufactured.append(&mut converted.extra_apis);
            deps.extend(converted.types_encountered);
            Ok(converted.ty)
        };
        let (key, string) = lookup_key(rs_definition, container, &mut convert)?;
        Ok(LookupKey {
            ty: Box::new(key.into()),
            string,
            deps,
            class: None,
        })
    }

    /// The element of the sequence `rs_definition`, or the mapped type of the
    /// multimap, as the methods adding one take it, converted as iteration's
    /// element is.
    fn convert_value(
        &mut self,
        rs_definition: &Type,
        container: StdContainer,
        manufactured: &mut ApiVec<crate::conversion::api::NullPhase>,
    ) -> Result<LookupKey, Withheld> {
        let mut deps = HashSet::new();
        let mut convert = |ty: &Type| -> Result<Type, String> {
            let mut converted = self
                .type_converter
                .convert_container_element(ty.clone())
                .map_err(|err| err.to_string())?;
            manufactured.append(&mut converted.extra_apis);
            deps.extend(converted.types_encountered);
            Ok(converted.ty)
        };
        let (value, kind) = inserted_value(rs_definition, container, &mut convert)?;
        let class = match (&kind, &value) {
            (InsertedKind::Class(cpp), Type::Path(path)) => Some(Box::new(ClassValue {
                name: QualifiedName::from_type_path(path),
                cpp: cpp.clone(),
                role: if container.has_mapped() {
                    "mapped type"
                } else {
                    "element"
                },
                insertion: MappedClass::Unsettled,
            })),
            _ => None,
        };
        Ok(LookupKey {
            ty: Box::new(value.into()),
            string: kind == InsertedKind::String,
            deps,
            class,
        })
    }

    fn convert_pair_member(
        &mut self,
        rs_definition: &Type,
        index: usize,
        manufactured: &mut ApiVec<crate::conversion::api::NullPhase>,
    ) -> Result<ContainerElement, Withheld> {
        // Converting one would lose the qualification, aliases included.
        let qualification = raw_argument(rs_definition, index)
            .map(|argument| self.type_converter.member_qualification(argument));
        match qualification {
            Some(MemberQualification::Reference) => Err(Withheld::ReferenceMember),
            Some(MemberQualification::Volatile) => Err(Withheld::VolatileMember),
            _ => self.convert_argument(rs_definition, index, manufactured),
        }
    }

    fn convert_multimap_element(
        &mut self,
        rs_definition: &Type,
        manufactured: &mut ApiVec<crate::conversion::api::NullPhase>,
    ) -> Result<ContainerElement, Withheld> {
        let Some((element, spelling)) = multimap_element(rs_definition) else {
            return Err(Withheld::UnsupportedElement(
                quote::ToTokens::to_token_stream(rs_definition).to_string(),
            ));
        };
        // One C++ type, one Rust type: a signature's spelling of this pair,
        // typedefs and all, may already have made it.
        if let Some(pair) = self.type_converter.pair_made_for(&element) {
            return Ok(ContainerElement {
                ty: Box::new(Type::Path(pair.to_type_path()).into()),
                cpp: spelling,
                deps: std::iter::once(pair).collect(),
            });
        }
        self.convert_element(element, spelling, manufactured)
    }

    fn convert_argument(
        &mut self,
        rs_definition: &Type,
        index: usize,
        manufactured: &mut ApiVec<crate::conversion::api::NullPhase>,
    ) -> Result<ContainerElement, Withheld> {
        let Some((element, spelling)) = argument_of(rs_definition, index) else {
            return Err(Withheld::UnsupportedElement(
                quote::ToTokens::to_token_stream(rs_definition).to_string(),
            ));
        };
        self.convert_element(element, spelling, manufactured)
    }

    fn convert_element(
        &mut self,
        element: Type,
        spelling: String,
        manufactured: &mut ApiVec<crate::conversion::api::NullPhase>,
    ) -> Result<ContainerElement, Withheld> {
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
