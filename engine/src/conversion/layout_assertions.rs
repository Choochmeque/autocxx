// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Which types get a size and alignment assertion written for them, on both
//! sides of the bridge.

use indexmap::map::IndexMap;

use crate::conversion::{
    analysis::{
        fun::{FnPhase, PodAndDepAnalysis},
        pod::PodAnalysis,
    },
    api::{Api, EnumUnderlying, StructDetails, TypeKind},
    apivec::ApiVec,
};
use crate::parse_callbacks::ParseCallbackResults;
use crate::types::QualifiedName;

/// What is to be asserted about one type's layout.
///
/// The numbers are clang's, read when it parsed the header. Rust owns storage
/// of that size for the C++ object - `within_box`, `within_cpp_pin` and stack
/// emplacement each allocate the Rust type's size and then ask C++ to
/// construct one there - so a disagreement is a write past the end of that
/// storage rather than a wrong answer. Everything the two renderings pass
/// through between clang's measurement and the emitted type is checked by
/// holding each of them to that measurement.
pub struct LayoutAssertion {
    /// The size in bytes, which is what C++'s `sizeof` must answer and what
    /// the generated Rust type must come to.
    pub(crate) size: usize,
    /// The alignment in bytes, which is what C++'s `alignof` must answer.
    pub(crate) align: usize,
    /// Whether the Rust half is to be written. See [`layout_assertions`].
    pub(crate) assert_rust: bool,
    /// Whether the C++ half is to be written. See [`layout_assertions`].
    pub(crate) assert_cpp: bool,
    /// For an enum, the underlying type the Rust type reads and writes values
    /// as, which C++'s `std::underlying_type` must match.
    pub(crate) enum_underlying: Option<EnumUnderlying>,
    /// Where clang put each data member Rust reads and writes in place. See
    /// [`field_placements`].
    pub(crate) fields: Vec<FieldPlacement>,
}

/// Where clang put one data member of a by-value type.
pub struct FieldPlacement {
    /// The field of the generated struct which holds the member.
    pub(crate) rust_name: String,
    /// The member as C++ spells it.
    pub(crate) cpp_name: String,
    /// The member's offset in bytes from the start of the object.
    pub(crate) offset: usize,
    /// Whether C++ declared the member `public`, so that code outside the
    /// class may name it.
    pub(crate) is_public: bool,
}

/// The types to write a layout assertion for, and which halves each gets.
///
/// Read by both code generators, so that the two halves are decided in one
/// place: the C++ half alone would say nothing about the Rust rendering, which
/// is the half a layout mistake lands in, and the Rust half alone would not
/// notice the header being compiled under options, a standard library or an
/// ABI clang was not given.
///
/// Nothing at all is written for anything but a struct bindgen laid out. A
/// forward declaration and a class template's own pattern reach codegen with
/// no layout, because clang measured none. An `Api::ConcreteType` - a template
/// instantiation autocxx invented, or a subclass's C++ peer class - is not a
/// bindgen struct at all and nothing ever measured it, and neither is an
/// `extern_cpp_type!`, whose Rust side is the user's own type. A class
/// template is left out by `num_generics` as well as by the missing layout,
/// because the Rust side of one is not a cxx type either.
///
/// The C++ half is withheld from a type in an anonymous namespace, which C++
/// has no spelling for: bindgen invents a name for the namespace
/// (`_bindgen_mod_id_47`) and generated C++ using it does not compile. Every
/// other place autocxx would name one is refused for the same reason - see
/// `ConvertErrorFromCpp::MethodInAnonymousNamespace`.
///
/// The Rust half is withheld from an abstract class, whose Rust side is cxx's
/// opaque stand-in. That is zero-sized on purpose: no Rust storage of the type
/// ever holds the C++ object, and every route which would build one there is
/// withdrawn. Every other struct bindgen laid out gets it, whatever it holds: a
/// member bindgen could not write as itself is written as a blob of the layout
/// clang measured or padded out around, and where neither was possible the
/// assertion failing is the only thing between the short type and a C++
/// constructor writing past the end of it.
///
/// Every enum bindgen laid out gets both halves, bar the C++ one in an
/// anonymous namespace, whichever shape its Rust type has: a value is copied
/// between the two at the Rust type's width.
///
/// The types autocxx hands bindgen a `replaces=` substitute for need no
/// exception: `parse_bindgen` drops the substitute itself, and a class holding
/// one is padded out to the size clang reported for the class, so the
/// assertion is the check that the padding was computed right rather than a
/// complaint that a stand-in is a stand-in.
pub fn layout_assertions(
    apis: &ApiVec<FnPhase>,
    parse_callback_results: &ParseCallbackResults,
) -> IndexMap<QualifiedName, LayoutAssertion> {
    apis.iter()
        .filter_map(|api| match api {
            Api::Struct {
                name,
                details,
                analysis:
                    PodAndDepAnalysis {
                        pod:
                            PodAnalysis {
                                kind,
                                num_generics: 0,
                                in_anonymous_namespace,
                                ..
                            },
                        ..
                    },
            } => details.layout.map(|layout| {
                (
                    name.name.clone(),
                    LayoutAssertion {
                        size: layout.size,
                        align: layout.align,
                        assert_rust: !matches!(kind, TypeKind::Abstract),
                        assert_cpp: !in_anonymous_namespace,
                        enum_underlying: None,
                        fields: if matches!(kind, TypeKind::Pod) {
                            field_placements(&name.name, details, parse_callback_results)
                        } else {
                            Vec::new()
                        },
                    },
                )
            }),
            Api::Enum { name, item } => item.layout.map(|layout| {
                (
                    name.name.clone(),
                    LayoutAssertion {
                        size: layout.size,
                        align: layout.align,
                        assert_rust: true,
                        assert_cpp: !name.name.is_in_anonymous_namespace(),
                        enum_underlying: Some(item.underlying),
                        fields: Vec::new(),
                    },
                )
            }),
            _ => None,
        })
        .collect()
}

/// The data members of a by-value type whose offset is to be asserted.
///
/// Only a by-value type's: Rust reads and writes its fields in place, so a
/// field Rust puts somewhere other than C++ does is a wrong read or a write
/// over a neighbour, with nothing to say so. Size and alignment can agree all
/// the same: under `#pragma pack(1)`, `struct alignas(4) S { char c; int i; }`
/// is 8 bytes aligned to 4 either way, with `i` at 1 in C++ and at 4 in Rust.
/// Every other type's fields are reached through C++.
///
/// A member is asserted where clang gave it an offset and the generated struct
/// has a field of its name. That leaves out a bitfield, which shares an
/// allocation unit with its neighbours and has no field of its own, and an
/// anonymous struct or union member, which bindgen names itself.
fn field_placements(
    name: &QualifiedName,
    details: &StructDetails,
    parse_callback_results: &ParseCallbackResults,
) -> Vec<FieldPlacement> {
    let Some(members) = parse_callback_results.data_members(name) else {
        return Vec::new();
    };
    members
        .iter()
        .filter(|member| !member.is_bitfield)
        .filter_map(|member| {
            let rust_name = member.name.as_ref()?;
            let offset = member.offset_bits.filter(|bits| bits % 8 == 0)? / 8;
            details
                .item
                .fields
                .iter()
                .any(|field| field.ident.as_ref().is_some_and(|ident| ident == rust_name))
                .then(|| FieldPlacement {
                    rust_name: rust_name.clone(),
                    cpp_name: member.cpp_name.clone().unwrap_or_else(|| rust_name.clone()),
                    offset,
                    is_public: member.is_public,
                })
        })
        .collect()
}
