// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! What `exception!` registers in one block: classes and enums, each
//! resolved to the type autocxx generated for it, thrown strings and scalars.

use autocxx_parser::{ExceptionRequest, IncludeCppConfig, ThrownText};
use indexmap::map::IndexMap as HashMap;
use syn::TypePath;

use super::{
    analysis::{fun::FnPhase, fun::PodAndDepAnalysis, map_lookup::copied_enum, pod::PodAnalysis},
    api::{Api, CopiedEnum, MapLookupRefusal, NestedCppNames, TypeKind},
    apivec::ApiVec,
    ConvertErrorFromCpp,
};
use crate::known_types::known_types;
use crate::types::QualifiedName;

/// One entry of the C++ holder a block's `throws!` wrappers fill: what it
/// keeps of a thrown object and how.
#[derive(Debug, Clone)]
pub(crate) enum ExceptionEntry {
    /// A copy of a class, made by its copy constructor and allocated with
    /// `new`, which `take_as` hands over in a `UniquePtr`.
    Class(QualifiedName),
    /// An enum value, kept in the holder, which `take_as` hands over as the
    /// Rust enum where it is one of its enumerators.
    Enum(QualifiedName, CopiedEnum),
    /// A scalar of the C++ type `cpp`, kept in the holder, which `take_as`
    /// hands over as `rust`.
    Scalar { cpp: &'static str, rust: TypePath },
    /// A thrown string of each kind listed, copied into a `std::string`
    /// allocated with `new`. One entry for every kind: a thrown object is at
    /// most one of them.
    Text(Vec<ThrownText>),
}

/// What `exception!` registers in one block, in the order of the entries the
/// block's C++ copy holder keeps: entry `i` keeps what is thrown as the `i`th.
#[derive(Default)]
pub(crate) struct ExceptionClasses(Vec<ExceptionEntry>);

/// What makes two registrations one entry.
#[derive(PartialEq, Eq, Hash)]
enum EntryKey {
    Named(QualifiedName),
    Scalar(&'static str),
    Text,
}

impl ExceptionClasses {
    /// Each `exception!` request, resolved. A request naming nothing, or
    /// something autocxx cannot hand over through `take_as`, is refused. Two
    /// requests naming one class or enum, or spelling one scalar two ways
    /// (`int` and `signed int`), register it once.
    pub(crate) fn find(
        config: &IncludeCppConfig,
        apis: &ApiVec<FnPhase>,
    ) -> Result<Self, ConvertErrorFromCpp> {
        let nested_cpp_names = NestedCppNames::new(config, apis.iter().map(|api| api.name_info()));
        let mut entries: HashMap<EntryKey, ExceptionEntry> = HashMap::new();
        for request in config.exception_requests() {
            match request {
                ExceptionRequest::Named(request) => {
                    let named: Vec<&Api<FnPhase>> = apis
                        .iter()
                        .filter(|api| !matches!(api, Api::Function { .. }))
                        .filter(|api| {
                            nested_cpp_names
                                .spellings(api.name())
                                .any(|spelling| spelling == request)
                        })
                        .collect();
                    let found = named
                        .iter()
                        .find(|api| matches!(api, Api::Struct { .. } | Api::Enum { .. }))
                        .or_else(|| named.first())
                        .ok_or_else(|| {
                            ConvertErrorFromCpp::ExceptionClassNotFound(request.to_string())
                        })?;
                    let entry = resolve(config, request, found)?;
                    let name = match &entry {
                        ExceptionEntry::Class(name) | ExceptionEntry::Enum(name, _) => name.clone(),
                        _ => unreachable!("a name resolves to a class or an enum"),
                    };
                    entries.entry(EntryKey::Named(name)).or_insert(entry);
                }
                ExceptionRequest::Scalar(cpp) => {
                    let rust = known_types()
                        .known_type_type_path(&QualifiedName::new_from_cpp_name(cpp))
                        .expect("every scalar exception! registers is a known type");
                    entries
                        .entry(EntryKey::Scalar(cpp))
                        .or_insert(ExceptionEntry::Scalar { cpp, rust });
                }
                ExceptionRequest::Text(kind) => {
                    if let ExceptionEntry::Text(kinds) = entries
                        .entry(EntryKey::Text)
                        .or_insert_with(|| ExceptionEntry::Text(Vec::new()))
                    {
                        if !kinds.contains(&kind) {
                            kinds.push(kind);
                        }
                    }
                }
            }
        }
        Ok(Self(entries.into_values().collect()))
    }

    #[cfg(test)]
    pub(crate) fn for_test(entries: Vec<ExceptionEntry>) -> Self {
        Self(entries)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &ExceptionEntry> {
        self.0.iter()
    }
}

fn resolve(
    config: &IncludeCppConfig,
    request: &str,
    api: &Api<FnPhase>,
) -> Result<ExceptionEntry, ConvertErrorFromCpp> {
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
                Ok(ExceptionEntry::Class(name.name.clone()))
            }
        }
        Api::Enum { name, item } => copied_enum(item, false, request.to_string(), "thrown value")
            .map(|copied| ExceptionEntry::Enum(name.name.clone(), copied))
            .map_err(|refusal| match refusal {
                MapLookupRefusal::UncopyableEnum { why, .. } => {
                    ConvertErrorFromCpp::ExceptionEnumNotCopyable(request.to_string(), why)
                }
                MapLookupRefusal::EnumWithoutEnumerators { .. } => {
                    ConvertErrorFromCpp::ExceptionEnumNotCopyable(
                        request.to_string(),
                        "it has no enumerators",
                    )
                }
                _ => ConvertErrorFromCpp::ExceptionClassNotAClass(request.to_string()),
            }),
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

#[cfg(test)]
mod tests {
    use autocxx_parser::ExceptionRequest;
    use quote::ToTokens;

    use crate::known_types::known_types;
    use crate::types::QualifiedName;

    /// Each scalar `exception!` registers is taken as the Rust type autocxx
    /// gives that C++ type in a function signature.
    #[test]
    fn test_exception_scalar_rust_types() {
        for (spelling, rust) in [
            ("bool", "bool"),
            ("char", ":: std :: os :: raw :: c_char"),
            ("signed char", "i8"),
            ("unsigned char", "u8"),
            ("int8_t", "i8"),
            ("uint8_t", "u8"),
            ("int16_t", "i16"),
            ("uint16_t", "u16"),
            ("int32_t", "i32"),
            ("std::uint32_t", "u32"),
            ("int64_t", "i64"),
            ("uint64_t", "u64"),
            ("short", "autocxx :: c_short"),
            ("unsigned short", "autocxx :: c_ushort"),
            ("int", "autocxx :: c_int"),
            ("unsigned", "autocxx :: c_uint"),
            ("long", "autocxx :: c_long"),
            ("unsigned long", "autocxx :: c_ulong"),
            ("long long", "autocxx :: c_longlong"),
            ("unsigned long long", "autocxx :: c_ulonglong"),
            ("float", "f32"),
            ("double", "f64"),
            ("size_t", "usize"),
        ] {
            let Ok(ExceptionRequest::Scalar(cpp)) = ExceptionRequest::new(spelling) else {
                panic!("{spelling} is not a scalar");
            };
            let path = known_types()
                .known_type_type_path(&QualifiedName::new_from_cpp_name(cpp))
                .unwrap_or_else(|| panic!("{cpp} is not a known type"));
            assert_eq!(path.to_token_stream().to_string(), rust, "{spelling}");
        }
    }
}
