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
use proc_macro2::TokenTree;
use syn::{Meta, Type};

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
use crate::vendored_bindgen::callbacks::TypeLayout;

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
    /// Where the generated struct puts each base class it holds a field for.
    /// See [`base_placements`].
    pub(crate) bases: Vec<BasePlacement>,
    /// How the generated accessors read each bitfield. See
    /// [`bitfield_placements`].
    pub(crate) bitfields: Vec<BitfieldPlacement>,
}

/// How the generated accessors read one bitfield of a by-value type, and
/// where clang put it.
pub struct BitfieldPlacement {
    /// The member as C++ spells it.
    pub(crate) cpp_name: String,
    /// The field holding the allocation unit the accessors read from.
    pub(crate) unit_field: String,
    /// The first bit the accessors read, counted from the start of the unit.
    pub(crate) offset_into_unit: usize,
    /// The member's first bit as clang placed it, counted from the start of
    /// the object. `None` where clang gave no offset.
    pub(crate) clang_bit_offset: Option<usize>,
    /// How many bits the accessors read.
    pub(crate) width: u32,
    /// Whether the getter sign-extends what it reads.
    pub(crate) sign_extends: bool,
    /// The size in bytes of the type the getter returns.
    pub(crate) value_size: usize,
    /// Whether C++ declared the member `public`, so that code outside the
    /// class may name it.
    pub(crate) is_public: bool,
}

/// Where the generated struct puts one base class of a by-value type.
pub struct BasePlacement {
    /// The field of the generated struct which holds the base.
    pub(crate) rust_name: String,
    /// The base class.
    pub(crate) base: QualifiedName,
    /// The offset in bytes `repr(C)` gives the field, which is where Rust
    /// reads and writes the base.
    pub(crate) offset: usize,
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
    let struct_layouts: IndexMap<&QualifiedName, TypeLayout> = apis
        .iter()
        .filter_map(|api| match api {
            Api::Struct { name, details, .. } => details.layout.map(|layout| (&name.name, layout)),
            _ => None,
        })
        .collect();
    apis.iter()
        .filter_map(|api| match api {
            Api::Struct {
                name,
                details,
                analysis:
                    PodAndDepAnalysis {
                        pod:
                            pod @ PodAnalysis {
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
                        bases: if matches!(kind, TypeKind::Pod) {
                            base_placements(
                                &name.name,
                                details,
                                pod,
                                &struct_layouts,
                                parse_callback_results,
                            )
                        } else {
                            Vec::new()
                        },
                        bitfields: if matches!(kind, TypeKind::Pod) {
                            bitfield_placements(&name.name, parse_callback_results)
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
                        assert_cpp: !parse_callback_results
                            .anonymous_namespaces()
                            .declare(&name.name),
                        enum_underlying: Some(item.underlying),
                        fields: Vec::new(),
                        bases: Vec::new(),
                        bitfields: Vec::new(),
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

/// Where the generated struct of a by-value type puts each base class it holds
/// a field for.
///
/// clang reports no offset for a base before libclang 20, so the Rust half
/// cannot compare a base field with clang as it compares a member. Instead the
/// offset is worked out here as `repr(C)` places the fields, and the Rust half
/// holds the struct to it. The bases lead the struct, each at the first offset
/// past the one before that its alignment, or the struct's `packed(N)` where
/// lower, divides. A base whose size or alignment is not known ends the list,
/// since nothing after it can be placed.
///
/// The C++ half has nothing to ask: a by-value class has at most one base with
/// data, as one with more is refused, and that base is the first, which sits
/// at 0 under every ABI for a class with no virtual functions. Where it holds
/// a member in the base's tail padding, that member's own assertion fails.
fn base_placements(
    name: &QualifiedName,
    details: &StructDetails,
    pod: &PodAnalysis,
    struct_layouts: &IndexMap<&QualifiedName, TypeLayout>,
    parse_callback_results: &ParseCallbackResults,
) -> Vec<BasePlacement> {
    let own_members = parse_callback_results.data_members(name).unwrap_or(&[]);
    let packed_to = packed_to(details);
    let mut placements = Vec::new();
    let mut end = 0_usize;
    for field in &details.item.fields {
        let Some(rust_name) = field.ident.as_ref().map(ToString::to_string) else {
            break;
        };
        let Type::Path(typ) = &field.ty else {
            break;
        };
        let base = QualifiedName::from_type_path(typ);
        if !pod.bases.contains(&base)
            || own_members
                .iter()
                .any(|member| member.name.as_deref() == Some(rust_name.as_str()))
        {
            break;
        }
        let Some(layout) = struct_layouts.get(&base) else {
            break;
        };
        let align = packed_to
            .map_or(layout.align, |n| layout.align.min(n))
            .max(1);
        let offset = end.div_ceil(align) * align;
        end = offset + layout.size;
        placements.push(BasePlacement {
            rust_name,
            base,
            offset,
        });
    }
    placements
}

/// The `N` of a struct's `repr(packed(N))`, 1 for a bare `packed`.
fn packed_to(details: &StructDetails) -> Option<usize> {
    details
        .item
        .attrs
        .iter()
        .filter(|attr| attr.path().is_ident("repr"))
        .find_map(|attr| {
            let Meta::List(list) = &attr.meta else {
                return None;
            };
            let mut tokens = list.tokens.clone().into_iter().peekable();
            while let Some(token) = tokens.next() {
                if matches!(&token, TokenTree::Ident(ident) if ident == "packed") {
                    return match tokens.peek() {
                        // bindgen writes a literal there. Anything else reads
                        // as unpacked, which the Rust half then fails loudly.
                        Some(TokenTree::Group(group)) => {
                            group.stream().to_string().trim().parse().ok()
                        }
                        _ => Some(1),
                    };
                }
            }
            None
        })
}

/// The bitfields of a by-value type, as its accessors read them.
///
/// A bitfield has no offset C++ can name and no field of its own, so neither
/// half can ask where it is as for a member. What can be checked is what the
/// accessors do: the bit they start at, held by the Rust half to the bit
/// clang put the member at, which is what goes wrong where the target
/// allocates bitfields differently from bindgen's assumptions; and whether
/// they sign-extend, held by the C++ half to the declared type's signedness.
fn bitfield_placements(
    name: &QualifiedName,
    parse_callback_results: &ParseCallbackResults,
) -> Vec<BitfieldPlacement> {
    let members = parse_callback_results.data_members(name).unwrap_or(&[]);
    parse_callback_results
        .bitfield_accessors(name)
        .unwrap_or(&[])
        .iter()
        .filter_map(|accessor| {
            let member = members.iter().find(|member| {
                member.is_bitfield && member.cpp_name.as_deref() == Some(&accessor.cpp_name)
            })?;
            Some(BitfieldPlacement {
                cpp_name: accessor.cpp_name.clone(),
                unit_field: accessor.unit_field.clone(),
                offset_into_unit: accessor.offset_into_unit,
                clang_bit_offset: member.offset_bits,
                width: accessor.width,
                sign_extends: accessor.sign_extends,
                value_size: accessor.value_size,
                is_public: member.is_public,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::packed_to;
    use crate::conversion::api::StructDetails;
    use syn::parse_quote;

    fn details(item: syn::ItemStruct) -> StructDetails {
        StructDetails {
            item: item.into(),
            has_rvalue_reference_fields: false,
            layout: None,
            assignment_operators: Vec::new(),
        }
    }

    #[test]
    fn packing_is_read_off_the_repr() {
        let packed = details(parse_quote! { #[repr(C, packed)] pub struct S { pub a: u8 } });
        let packed_2 = details(parse_quote! { #[repr(C, packed(2))] pub struct S { pub a: u8 } });
        let aligned = details(parse_quote! { #[repr(C, align(8))] pub struct S { pub a: u8 } });
        let plain = details(parse_quote! { #[repr(C)] pub struct S { pub a: u8 } });
        assert_eq!(packed_to(&packed), Some(1));
        assert_eq!(packed_to(&packed_2), Some(2));
        assert_eq!(packed_to(&aligned), None);
        assert_eq!(packed_to(&plain), None);
    }
}
