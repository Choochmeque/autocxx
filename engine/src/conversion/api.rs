// Copyright 2020 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use crate::conversion::analysis::fun::conversion_names;
use crate::conversion::calling_convention::CallingConvention;
use crate::conversion::cpp_type::CppType;
use crate::conversion::refusal::Note;
use crate::cpp_operators::CppOperator;
use crate::vendored_bindgen::callbacks::{
    CppLinkage, ExceptionSpecification, Explicitness, MethodKind as CppMethodKind,
    SpecialMemberKind, StandardFunctor, TypeLayout, Virtualness,
};

use syn::{
    punctuated::Punctuated,
    token::{Comma, Unsafe},
};

use crate::conversion::name_index::first_free_by;
use crate::conversion::{CppName, ScopeKind};
use crate::types::{make_ident, Namespace, QualifiedName};
use crate::{
    minisyn::{
        Attribute, FnArg, Ident, ItemConst, ItemEnum, ItemStruct, ItemType, ReturnType, Type,
        Visibility,
    },
    parse_callbacks::{CppOriginalName, FunctorSpecialization},
};
use autocxx_parser::{
    same_cpp_name, ExternCppType, IncludeCppConfig, RustFun, RustPath, UnsafePolicy,
};
use indexmap::map::IndexMap as HashMap;
use indexmap::set::IndexSet as HashSet;
use quote::ToTokens;

pub use crate::vendored_bindgen::callbacks::Visibility as CppVisibility;

use super::{
    analysis::fun::{
        function_wrapper::{
            CppFunction, CppFunctionBody, CppFunctionKind, DeclaredCppType, TypeConversionPolicy,
        },
        ReceiverMutability,
    },
    convert_error::ConvertErrorWithContext,
    generated_names,
    parse::{CppRefQualifier, ParamSignature},
    std_containers::StdContainerFacts,
    std_kinds::StdKind,
    ConvertErrorFromCpp, CppEffectiveName,
};

#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum TypeKind {
    Pod,    // trivial. Can be moved and copied in Rust.
    NonPod, // has destructor or non-trivial move constructors. Can only hold by UniquePtr
    Opaque, // bindgen opaque data. We can't generate any constructors as we don't
    // know what fields it has.
    // NB you might not find references to this in the codebase - that's
    // because `implicit_constructor.rs` acts on all the other types of TypeKind
    Abstract, // has pure virtual members - can't be constructed, and can only be
              // held in a UniquePtr if its destructor is virtual; see
              // `PublicConstructors::abstract_without_virtual_destructor`.
              // It's possible that the type itself isn't pure virtual, but it inherits from
              // some other type which is pure virtual. Alternatively, maybe we just don't
              // know if the base class is pure virtual because it wasn't on the allowlist,
              // in which case we'll err on the side of caution.
}

/// What autocxx knows an opaque holder to be, where it lowered a template
/// instantiation cxx cannot spell to one.
///
/// cxx sees a holder as an ordinary opaque extern type, so nothing about what
/// it holds reaches Rust by itself. This says which set of shims to write
/// beside it and what those carry. `None` on an `Api::ConcreteType` is every
/// other concrete type, which gets no accessors at all.
#[derive(Debug)]
pub enum HolderSurface {
    /// A `std::shared_ptr<const T>`, carrying the `T` as the `cxx::bridge`
    /// spells it. See google/autocxx#799.
    SharedPtr {
        payload: Box<Type>,
        deps: HashSet<QualifiedName>,
    },
    /// A `std::unique_ptr<const T>`, carrying the `T` the same way. See
    /// google/autocxx#799.
    UniquePtr {
        payload: Box<Type>,
        deps: HashSet<QualifiedName>,
    },
    /// A `std::weak_ptr<const T>`. It carries no payload of its own: the only
    /// thing which reads one is `lock`, and what that hands back is the
    /// `std::shared_ptr<const T>` holder named here - manufactured alongside
    /// this one, whether or not the header ever mentions that specialization.
    /// See google/autocxx#799.
    WeakPtr {
        shared_holder: QualifiedName,
        deps: HashSet<QualifiedName>,
    },
    /// A `std::vector<T*>`, carrying the element - a raw pointer - as the
    /// `cxx::bridge` spells it. See google/autocxx#330.
    VectorOfPointers {
        element: Box<Type>,
        deps: HashSet<QualifiedName>,
    },
    /// An instantiation of a class template a `smart_pointer!` directive says
    /// points at its first argument. Carries that argument as the `cxx::bridge`
    /// spells it, for the accessor, and as C++ spells it, for the shim which
    /// has to name the pointer type C++ hands back. See google/autocxx#670.
    CustomPtr {
        payload: Box<Type>,
        /// The argument as C++ wrote it, unconverted, for the shim which has to
        /// name the pointer type C++ hands back. Kept as a type rather than as
        /// the C++ spelling of one, because the spelling is the code
        /// generator's to make: only it knows the aliases which stand in for
        /// type names a function or variable of the same name hides.
        payload_cpp: Box<Type>,
        /// Whether C++ qualified the argument `const`, which is what decides
        /// whether Rust is handed a `*const T` or a `*mut T`: the shim returns
        /// what the C++ member function returns, and for `MyPtr<const T>` that
        /// is a `const T*`.
        payload_is_const: bool,
        deps: HashSet<QualifiedName>,
    },
    /// A `const` reference to an object autocxx did not create and does not
    /// own - the C++ variable an `Api::Static` of non-POD type stands for. It
    /// is spelled in C++ as a `std::reference_wrapper<const T>`, which is a
    /// pointer's worth of trivially copyable vocabulary type, so the holder
    /// costs no copy of the referent and asks nothing of its copy constructor.
    /// Carries the referent as the `cxx::bridge` spells it. See
    /// google/autocxx#94.
    ConstRef {
        payload: Box<Type>,
        deps: HashSet<QualifiedName>,
    },
    /// A `std::map` or `std::unordered_map` specialization: `len` and
    /// `is_empty` always, and `get` and `iter` where [`MapLookup`] allows
    /// them.
    Map {
        lookup: MapLookup,
        container: MapContainer,
        /// Whether it gets `new`.
        construction: MapConstruction,
    },
}

/// Whether a bound map gets `new`, which default-constructs one on the C++
/// heap. Decided apart from [`MapLookup`]: an empty map holds no key or value.
#[derive(Debug, Clone)]
pub enum MapConstruction {
    /// The comparator, hasher, key equality and allocator are the standard
    /// library's; what is left needs the analysed classes, and
    /// `settle_map_lookups` decides it.
    Unsettled(Box<MapConstructionChecks>),
    Generated,
    Refused(MapNewRefusal),
}

/// The classes [`MapConstruction::Unsettled`] waits on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MapConstructionChecks {
    /// Classes in the key or mapped type, which dropping the map destroys.
    pub(crate) destroyed: Vec<QualifiedName>,
    /// The map's own key, where `std::hash` hashes it and it is a class or
    /// enum: the standard library hashes only an enum. With its C++ spelling.
    pub(crate) hashed: Vec<(QualifiedName, String)>,
    /// The key of a `std::map`, where it is a class or enum, which `new`
    /// value-initializes a `std::less` of; with its C++ spelling.
    pub(crate) ordered: Option<Box<(QualifiedName, String)>>,
    /// The classes and enums `std::hash` hashes in the maps the map holds,
    /// which destroying the map destroys.
    pub(crate) inner_hashed: Vec<QualifiedName>,
    /// The functor and allocator classes of the maps the map holds, which
    /// destroying the map destroys.
    pub(crate) functors: Vec<DestroyedFunctor>,
}

/// A comparator, hasher, key equality or allocator class of a map held in a
/// bound map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DestroyedFunctor {
    pub(crate) class: QualifiedName,
    /// The holding map, as C++ spells it.
    pub(crate) map: String,
    pub(crate) role: &'static str,
    /// The class, as C++ spells it.
    pub(crate) ty: String,
}

impl MapConstruction {
    /// Whether `new` is generated, or why not.
    pub(crate) fn new_fn(&self) -> Result<(), MapNewRefusal> {
        match self {
            Self::Generated => Ok(()),
            Self::Refused(refusal) => Err(refusal.clone()),
            Self::Unsettled(_) => unreachable!("settle_map_lookups settles every map"),
        }
    }
}

/// Why a bound map has no `new`. Displayed as the reason on the stub
/// generated in its place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MapNewRefusal {
    /// A comparator, hasher, key equality or allocator other than the
    /// standard library's: its `role` and C++ spelling.
    Functor {
        role: &'static str,
        spelling: String,
    },
    /// `std::hash` of a key the standard library does not hash.
    KeyHash { hasher: String, key: String },
    /// A comparator, hasher or key equality, `functor` in its `role`, which
    /// a specialization of the program's may replace.
    SpecializedFunctor {
        role: &'static str,
        functor: String,
        of_the_enum: bool,
    },
    /// An enum key nothing reported, so nothing says whether the functors
    /// named are specialized.
    UnknownSpecializations(String),
    /// A key or mapped type C++ may not be able to destroy.
    Undestroyable { ty: String, why: String },
    /// `std::hash` of a key the standard library does not hash, in a map
    /// destroying the map destroys.
    InnerKeyHash { hasher: String, key: String },
    /// A functor or allocator of a held map C++ may not be able to destroy.
    UndestroyableFunctor(Box<FunctorRefusal>),
    /// Template arguments autocxx cannot read.
    Unreadable(String),
}

/// A functor or allocator `ty`, standing as `role` in the held map `map`,
/// and why C++ may not be able to destroy it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctorRefusal {
    pub(crate) map: String,
    pub(crate) role: &'static str,
    pub(crate) ty: String,
    pub(crate) why: String,
}

impl std::fmt::Display for MapNewRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Functor { role, spelling } => write!(
                f,
                "the {role} `{spelling}` is not the standard library's default; autocxx cannot establish that it is default-constructible, so new is generated only for std::less, std::hash, std::equal_to and std::allocator"
            ),
            Self::KeyHash { hasher, key } => write!(
                f,
                "the hasher `{hasher}` hashes `{key}`, which the standard library does not hash; autocxx cannot establish that it is enabled and default-constructible"
            ),
            Self::SpecializedFunctor {
                role,
                functor,
                of_the_enum: true,
            } => write!(
                f,
                "the {role} `{functor}` is a specialization the program declares; autocxx cannot establish that it is default-constructible, so new is generated only for the standard library's own"
            ),
            Self::SpecializedFunctor {
                role,
                functor,
                of_the_enum: false,
            } => write!(
                f,
                "the {role} `{functor}` may be a partial specialization the program declares, which autocxx cannot rule out; autocxx cannot establish that it is default-constructible, so new is not generated"
            ),
            Self::UnknownSpecializations(functors) => write!(
                f,
                "autocxx cannot establish whether {functors} is a specialization the program declares, so new is not generated"
            ),
            Self::Undestroyable { ty, why } => write!(
                f,
                "dropping the map destroys its `{ty}` entries, and autocxx cannot establish that C++ can destroy one: {why}"
            ),
            Self::InnerKeyHash { hasher, key } => write!(
                f,
                "the hasher `{hasher}` hashes `{key}`, which the standard library does not hash; autocxx cannot establish that it is enabled"
            ),
            Self::UndestroyableFunctor(refusal) => write!(
                f,
                "destroying a `{}` destroys its {} `{}`, and autocxx cannot establish that C++ can destroy one: {}",
                refusal.map, refusal.role, refusal.ty, refusal.why
            ),
            Self::Unreadable(map) => write!(
                f,
                "autocxx cannot read the template arguments of `{map}`"
            ),
        }
    }
}

/// Which of the map templates a bound map specializes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapContainer {
    /// `std::map`.
    Ordered,
    /// `std::unordered_map`.
    Unordered,
}

impl MapContainer {
    /// The container `template`, an identity template, names.
    pub(crate) fn of(template: &QualifiedName) -> Option<Self> {
        match StdKind::of_cpp_name(template) {
            Some(StdKind::Map(container)) => Some(container),
            _ => None,
        }
    }

    /// The template's C++ name.
    pub(crate) const fn cpp_name(self) -> &'static str {
        StdKind::Map(self).cpp_name()
    }

    /// The standard header declaring it.
    pub(crate) const fn header(self) -> &'static str {
        match self {
            Self::Ordered => "map",
            Self::Unordered => "unordered_map",
        }
    }
}

/// The template of a concrete type made from a completed specialization
/// marker: a map, or any other class template named by all of its
/// canonical arguments, by its C++ name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CanonicalTemplate {
    Map(MapContainer),
    Other(String),
}

impl CanonicalTemplate {
    pub(crate) const fn map(&self) -> Option<MapContainer> {
        match self {
            Self::Map(container) => Some(*container),
            Self::Other(_) => None,
        }
    }

    /// The template's C++ name.
    pub(crate) fn cpp_name(&self) -> &str {
        match self {
            Self::Map(container) => container.cpp_name(),
            Self::Other(template) => template,
        }
    }

    /// Why a signature may not take a specialization by value.
    pub(crate) fn by_value_refusal(&self) -> ConvertErrorFromCpp {
        ConvertErrorFromCpp::SpecializationByValue(self.cpp_name().to_string())
    }

    /// Why a function may not return a specialization by value, `const` if
    /// `is_const`, if it may not.
    pub(crate) fn by_value_return_refusal(&self, is_const: bool) -> Option<ConvertErrorFromCpp> {
        is_const
            .then(|| ConvertErrorFromCpp::SpecializationByConstValue(self.cpp_name().to_string()))
    }
}

/// Whether a bound map hands out references to its keys and mapped
/// values, and with what types.
#[derive(Debug)]
pub enum MapLookup {
    Typed {
        /// The key, as the `cxx::bridge` spells it.
        key: Box<Type>,
        /// The mapped type, as the `cxx::bridge` spells it.
        value: Box<Type>,
        /// The mapped type, where it is a class, which has to be generated
        /// for `get` and `iter` to name it.
        value_class: Option<QualifiedName>,
        /// Whether the mapped type is a map's specialization.
        value_is_map: bool,
        /// The mapped type's C++ spelling, for messages.
        value_cpp: String,
        /// Every name converting the key and the mapped type met.
        deps: HashSet<QualifiedName>,
        /// Why `get` alone is withheld: the comparator, or the hasher or key
        /// equality. `iter` calls none of them.
        get_withheld: Option<MapLookupRefusal>,
        /// Whether the key is `std::string`, so `get` has a `&str` sibling.
        string_key: bool,
        /// How `index_mut` hands out the mapped value.
        value_mut: MutableValue,
        /// Where the key is an enum: how `iter` copies it out, or why `iter`
        /// is withheld.
        enum_key: Option<Box<Result<CopiedEnum, MapLookupRefusal>>>,
        /// Where the mapped type is an enum: how it is copied out, as no
        /// reference to it is handed out.
        value_enum: Option<Box<CopiedEnum>>,
        /// Where the mapped type is a class: what `movable!` and its destructor
        /// allow.
        mapped_class: Box<MappedClass>,
        /// Why the allocator withholds inserting and erasing: where it is not
        /// `std::allocator` of the map's value type.
        allocator_refusal: Option<Box<MapLookupRefusal>>,
    },
    Withheld(MapLookupRefusal),
    /// A map keyed by a class or enum, which `settle_map_lookups` decides:
    /// `lookup` if `key` is an enum autocxx generates, otherwise
    /// [`MapLookupRefusal::ClassOrEnumKey`].
    KeyUnsettled {
        key: QualifiedName,
        key_cpp: String,
        container: MapContainer,
        lookup: Box<Self>,
    },
}

/// What a class mapped type allows beyond `get`: whether `try_insert` and
/// `insert_or_assign` move a value in, and whether `erase` may destroy one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MappedClass {
    /// Not yet settled by `settle_map_lookups`.
    Unsettled,
    /// C++ may destroy it, and no `movable!` names it.
    Unstated,
    /// C++ may destroy it, and a `movable!` names it, so C++ moves it out of
    /// a `UniquePtr`.
    Moved,
    /// Why autocxx knows C++ may not destroy it, and whether a `movable!`
    /// names it.
    Undestroyable { movable: bool, why: String },
}

/// An enum which a bound map or an exception hands out by value: C++ answers
/// the value as the integer `repr`, and Rust builds the enum from it as
/// `construction` says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopiedEnum {
    /// Its C++ spelling, for messages.
    pub(crate) cpp: String,
    pub(crate) repr: EnumRepr,
    /// For a Rust enum every variant, one per distinct enumerator value, as
    /// bindgen makes an alias a constant; for a newtype every enumerator
    /// constant.
    pub(crate) variants: Vec<syn::Ident>,
    pub(crate) construction: EnumConstruction,
    /// Whether a reference to a stored value may be handed out: every bit
    /// pattern of the Rust type is one of its values, and this block's type
    /// is known to be that one.
    pub(crate) by_reference: bool,
}

/// Why a newtype enum cannot be copied out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UncopyableNewtype {
    WChar,
    NoEnumerators,
}

impl UncopyableNewtype {
    pub(crate) const fn why(self) -> &'static str {
        match self {
            Self::WChar => {
                "its underlying type is wchar_t, whose width and signedness differ by target"
            }
            Self::NoEnumerators => {
                "its values are checked against its enumerators, and it has none"
            }
        }
    }
}

/// How Rust builds a [`CopiedEnum`] from the integer C++ answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnumConstruction {
    /// A Rust enum: the integer is matched against each variant cast to
    /// `repr`, panicking on any other.
    Variants,
    /// A newtype whose values are taken to be its enumerators: the integer is
    /// matched against each constant's field, panicking on any other.
    CheckedConstants,
    /// A newtype over an integer, which holds any value of it.
    Unchecked,
}

impl EnumConstruction {
    /// Whether a value which is none of the enumerators is refused.
    pub(crate) const fn is_checked(self) -> bool {
        !matches!(self, Self::Unchecked)
    }
}

/// A C++ enum as bindgen wrote it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumDefinition {
    pub(crate) shape: EnumShape,
    /// The underlying type clang resolved.
    pub(crate) underlying: EnumUnderlying,
    /// The size and alignment bindgen laid the enum out to, where it reported
    /// them.
    pub(crate) layout: Option<TypeLayout>,
    /// The associated constants bindgen writes beside a Rust enum, one for
    /// each enumerator repeating an earlier one's value: names in the type's
    /// scope which are no variant. Empty for a newtype, whose constants are
    /// its enumerators.
    pub(crate) aliases: Vec<syn::Ident>,
}

/// The Rust rendering bindgen chose for an enum by its `enum_style!`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnumShape {
    /// A Rust `enum`, which may hold only its variants.
    Rust(ItemEnum),
    /// `#[repr(transparent)] struct E(pub <underlying>)`, with an associated
    /// constant per enumerator, gathered from every inherent `impl` of it.
    /// A bitfield enum also has the bitwise operator impls.
    Newtype {
        item: ItemStruct,
        enumerators: Vec<Ident>,
        bitfield: bool,
    },
}

/// An enum's underlying type, of a width autocxx can copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnumUnderlying {
    Bool,
    Integer(EnumRepr),
    Character(EnumCharacter),
}

/// A character type an enum's underlying type may be, each a C++ type of its
/// own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnumCharacter {
    /// `char`, of the signedness clang gave it.
    Char(EnumRepr),
    WChar,
    Char8,
    Char16,
    Char32,
}

impl EnumCharacter {
    pub(crate) const fn cpp_name(self) -> &'static str {
        match self {
            Self::Char(_) => "char",
            Self::WChar => "wchar_t",
            Self::Char8 => "char8_t",
            Self::Char16 => "char16_t",
            Self::Char32 => "char32_t",
        }
    }
}

impl EnumUnderlying {
    /// The Rust type a newtype over this holds, and whether an integer has to
    /// be wrapped to be one: the fixed-width integer of its width and
    /// signedness, `bool`, or autocxx's newtype of a character type other
    /// than `char`.
    pub(crate) fn rust_field(self) -> (syn::Type, bool) {
        let wrapper = match self {
            Self::Bool => return (syn::parse_quote! { bool }, false),
            Self::Integer(repr) | Self::Character(EnumCharacter::Char(repr)) => {
                let repr = make_ident(repr.rust_name());
                return (syn::parse_quote! { ::core::primitive::#repr }, false);
            }
            Self::Character(EnumCharacter::WChar) => "c_wchar_t",
            Self::Character(EnumCharacter::Char8) => "c_char8_t",
            Self::Character(EnumCharacter::Char16) => "c_char16_t",
            Self::Character(EnumCharacter::Char32) => "c_char32_t",
        };
        let wrapper = make_ident(wrapper);
        (syn::parse_quote! { autocxx::#wrapper }, true)
    }

    /// The integer a value is copied across as: `bool` as `u8`, a character
    /// type as the unsigned integer of its width. `None` for `wchar_t`, whose
    /// width and signedness differ by target while `autocxx::c_wchar_t`
    /// converts only from the target's own integer.
    pub(crate) const fn repr(self) -> Option<EnumRepr> {
        match self {
            Self::Bool => Some(EnumRepr::U8),
            Self::Integer(repr) | Self::Character(EnumCharacter::Char(repr)) => Some(repr),
            Self::Character(EnumCharacter::WChar) => None,
            Self::Character(EnumCharacter::Char8) => Some(EnumRepr::U8),
            Self::Character(EnumCharacter::Char16) => Some(EnumRepr::U16),
            Self::Character(EnumCharacter::Char32) => Some(EnumRepr::U32),
        }
    }
}

/// A Rust enum over `i32`, as a test writes one.
#[cfg(test)]
impl From<syn::ItemEnum> for EnumDefinition {
    fn from(item: syn::ItemEnum) -> Self {
        Self {
            shape: EnumShape::Rust(item.into()),
            underlying: EnumUnderlying::Integer(EnumRepr::I32),
            layout: None,
            aliases: Vec::new(),
        }
    }
}

impl EnumDefinition {
    pub(crate) fn attrs(&self) -> &[syn::Attribute] {
        match &self.shape {
            EnumShape::Rust(item) => &item.attrs,
            EnumShape::Newtype { item, .. } => &item.attrs,
        }
    }

    /// The names of the enumerators Rust can name: a Rust enum's variants,
    /// which leave out an enumerator repeating an earlier one's value, or a
    /// newtype's constants, which include it.
    pub(crate) fn enumerators(&self) -> Vec<&syn::Ident> {
        match &self.shape {
            EnumShape::Rust(item) => item.variants.iter().map(|v| &v.ident).collect(),
            EnumShape::Newtype { enumerators, .. } => enumerators.iter().map(|id| &id.0).collect(),
        }
    }

    pub(crate) const fn is_rust_enum(&self) -> bool {
        matches!(self.shape, EnumShape::Rust(_))
    }

    /// Whether the Rust type may hold only some bit patterns of its size: a
    /// Rust enum, or a newtype over `bool`. Such an enum keeps every
    /// restriction protecting that.
    pub(crate) const fn has_validity_domain(&self) -> bool {
        self.is_rust_enum() || matches!(self.underlying, EnumUnderlying::Bool)
    }

    /// Whether Rust may refer to a value C++ stores: every bit pattern of the
    /// Rust type is one of its values. An enum over `wchar_t` is held to the
    /// enum restrictions with its copying.
    pub(crate) const fn holds_every_value(&self) -> bool {
        !self.has_validity_domain()
            && !matches!(
                self.underlying,
                EnumUnderlying::Character(EnumCharacter::WChar)
            )
    }
}

/// The `repr` bindgen gives a Rust enum: the size and signedness of the C++
/// enum's underlying type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnumRepr {
    U8,
    I8,
    U16,
    I16,
    U32,
    I32,
    U64,
    I64,
}

impl EnumRepr {
    /// The `repr` named `name`.
    pub(crate) fn from_rust(name: &str) -> Option<Self> {
        Some(match name {
            "u8" => Self::U8,
            "i8" => Self::I8,
            "u16" => Self::U16,
            "i16" => Self::I16,
            "u32" => Self::U32,
            "i32" => Self::I32,
            "u64" => Self::U64,
            "i64" => Self::I64,
            _ => return None,
        })
    }

    /// The Rust primitive.
    pub(crate) const fn rust_name(self) -> &'static str {
        match self {
            Self::U8 => "u8",
            Self::I8 => "i8",
            Self::U16 => "u16",
            Self::I16 => "i16",
            Self::U32 => "u32",
            Self::I32 => "i32",
            Self::U64 => "u64",
            Self::I64 => "i64",
        }
    }

    /// The representation `size` bytes wide.
    pub(crate) const fn from_size(size: usize, signed: bool) -> Option<Self> {
        Some(match (size, signed) {
            (1, false) => Self::U8,
            (1, true) => Self::I8,
            (2, false) => Self::U16,
            (2, true) => Self::I16,
            (4, false) => Self::U32,
            (4, true) => Self::I32,
            (8, false) => Self::U64,
            (8, true) => Self::I64,
            _ => return None,
        })
    }

    pub(crate) const fn size(self) -> usize {
        match self {
            Self::U8 | Self::I8 => 1,
            Self::U16 | Self::I16 => 2,
            Self::U32 | Self::I32 => 4,
            Self::U64 | Self::I64 => 8,
        }
    }

    pub(crate) const fn is_signed(self) -> bool {
        matches!(self, Self::I8 | Self::I16 | Self::I32 | Self::I64)
    }

    /// The C++ type cxx maps the Rust primitive to.
    pub(crate) const fn cpp_name(self) -> &'static str {
        match self {
            Self::U8 => "::std::uint8_t",
            Self::I8 => "::std::int8_t",
            Self::U16 => "::std::uint16_t",
            Self::I16 => "::std::int16_t",
            Self::U32 => "::std::uint32_t",
            Self::I32 => "::std::int32_t",
            Self::U64 => "::std::uint64_t",
            Self::I64 => "::std::int64_t",
        }
    }
}

/// How `index_mut` hands out a mapped value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MutableValue {
    /// `&mut V`: bool, a built-in integer, f32 or f64.
    Plain,
    /// `Pin<&mut V>`: `std::string` or a class.
    Pinned,
}

/// What a `movable!` naming `class` states, as a note withholding the
/// insertion of one says: nothrow move construction, and with `assignment`
/// nothrow move assignment, which only a map's `insert_or_assign` needs.
pub fn movable_statement(class: &str, assignment: bool) -> String {
    let assignment = if assignment {
        " and nothrow move-assignable"
    } else {
        ""
    };
    format!(
        "a movable!(\"{class}\") directive states that it is nothrow move-constructible{assignment}"
    )
}

/// How `try_insert` and `insert_or_assign` take the mapped value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsertedValue {
    /// By value: bool, a built-in integer, f32, f64 or an enum.
    ByValue,
    /// `std::string`, as any `autocxx::StringParam`: a C++ string by reference,
    /// copied by C++, or a Rust string's bytes, which C++ constructs the value
    /// from.
    ByReference,
    /// In a `UniquePtr`, moved out of by C++: a class `movable!` names.
    Moved,
}

/// One operation's (key, mapped) bridge types, or why it is withheld.
pub type MapOperation<'a> = Result<(&'a Type, &'a Type), MapLookupRefusal>;

impl MapLookup {
    /// The bridge types of every method taking a key, or why they are
    /// withheld: `get`'s, before what the mapped type asks of it.
    fn keyed(&self, policy: &UnsafePolicy) -> MapOperation<'_> {
        match self {
            Self::Withheld(refusal) => Err(refusal.clone()),
            Self::KeyUnsettled { .. } => unreachable!("settle_map_lookups settles every map"),
            // Every method taking a key, as the container table's.
            Self::Typed { .. }
                if matches!(policy, UnsafePolicy::ReferencesWrappedAllFunctionsSafe) =>
            {
                Err(MapLookupRefusal::WrappedReferences(
                    WrappedMethods::TakingAKey,
                ))
            }
            Self::Typed {
                key,
                value,
                get_withheld,
                ..
            } => get_withheld
                .clone()
                .map_or_else(|| Ok((key.as_ref(), value.as_ref())), Err),
        }
    }

    /// `get`'s and `iter`'s bridge types, or why each is withheld. Both code
    /// generators decide by this alone; [`MapLookup::copied`] says what
    /// `iter` copies.
    pub(crate) fn operations(&self, policy: &UnsafePolicy) -> (MapOperation<'_>, MapOperation<'_>) {
        let keyed = self.keyed(policy);
        match self {
            Self::Typed {
                key,
                value,
                enum_key,
                value_enum,
                ..
            } if !matches!(keyed, Err(MapLookupRefusal::WrappedReferences(_))) => {
                let get = match value_enum {
                    Some(copied) if !copied.by_reference => keyed.and_then(|_| {
                        Err(MapLookupRefusal::EnumValue(
                            copied.cpp.clone(),
                            copied.construction,
                        ))
                    }),
                    _ => keyed,
                };
                let iter = match enum_key.as_deref() {
                    Some(Err(refusal)) => Err(refusal.clone()),
                    _ => Ok((key.as_ref(), value.as_ref())),
                };
                (get, iter)
            }
            // `iter` copying out both the key and the mapped value hands out
            // no reference, and its receiver is the `&self` `len` has.
            Self::Typed {
                key,
                value,
                enum_key,
                value_enum,
                ..
            } => {
                let iter = match (enum_key.as_deref(), value_enum) {
                    (Some(Ok(_)), Some(_)) => Ok((key.as_ref(), value.as_ref())),
                    _ => Err(MapLookupRefusal::WrappedReferences(WrappedMethods::Iter)),
                };
                (keyed, iter)
            }
            _ => (keyed.clone(), keyed),
        }
    }

    /// The key and the mapped type, where each is an enum `iter` copies out.
    pub(crate) fn copied(&self) -> (Option<&CopiedEnum>, Option<&CopiedEnum>) {
        match self {
            Self::Typed {
                enum_key,
                value_enum,
                ..
            } => (
                enum_key.as_deref().and_then(|key| key.as_ref().ok()),
                value_enum.as_deref(),
            ),
            _ => (None, None),
        }
    }

    /// `get_copied`'s bridge types and the enum it copies, or why it is
    /// withheld: exactly where the mapped type is an enum.
    pub(crate) fn get_copied(
        &self,
        policy: &UnsafePolicy,
    ) -> Option<Result<(&Type, &Type, &CopiedEnum), MapLookupRefusal>> {
        match self {
            Self::Typed {
                value_enum: Some(copied),
                ..
            } => Some(
                self.keyed(policy)
                    .map(|(key, value)| (key, value, copied.as_ref())),
            ),
            _ => None,
        }
    }

    /// Every name converting the key and the mapped type met, where either
    /// was converted.
    fn deps(&self) -> Option<&HashSet<QualifiedName>> {
        match self {
            Self::Typed { deps, .. } => Some(deps),
            Self::Withheld(_) => None,
            Self::KeyUnsettled { lookup, .. } => lookup.deps(),
        }
    }

    /// Whether the key is an enum, whose comparison the key-taking shims
    /// assert is the built-in one.
    pub(crate) const fn enum_key(&self) -> bool {
        matches!(
            self,
            Self::Typed {
                enum_key: Some(_),
                ..
            }
        )
    }

    /// The mapped type's C++ spelling, where it was converted.
    pub(crate) fn value_cpp(&self) -> Option<&str> {
        match self {
            Self::Typed { value_cpp, .. } => Some(value_cpp),
            _ => None,
        }
    }

    /// Why the allocator withholds the methods allocating, constructing or
    /// destroying a node, if it does.
    fn allocator(&self) -> Result<(), MapLookupRefusal> {
        match self {
            Self::Typed {
                allocator_refusal: Some(refusal),
                ..
            } => Err(refusal.as_ref().clone()),
            _ => Ok(()),
        }
    }

    /// Whether the methods taking a key are generated: `get`, or for an enum
    /// mapped type `get_copied`.
    pub(crate) fn takes_keys(&self, policy: &UnsafePolicy) -> bool {
        self.keyed(policy).is_ok()
    }

    /// Whether the key is `std::string`, so the methods taking one take an
    /// `autocxx::StringParam` and each has a `_str` shim beside it.
    pub(crate) const fn string_key(&self) -> bool {
        matches!(
            self,
            Self::Typed {
                string_key: true,
                ..
            }
        )
    }

    /// `get_str`'s mapped bridge type: exactly where `get` is generated and
    /// the key is `std::string`. Elsewhere there is no `get_str` at all.
    pub(crate) fn get_str(&self, policy: &UnsafePolicy) -> Option<&Type> {
        match (self.operations(policy).0, self) {
            (
                Ok((_, value)),
                Self::Typed {
                    string_key: true, ..
                },
            ) => Some(value),
            _ => None,
        }
    }

    /// `index_mut`'s bridge types and return form: exactly where `get` is
    /// generated, and otherwise `get`'s refusal.
    pub(crate) fn index_mut(
        &self,
        policy: &UnsafePolicy,
    ) -> Result<(&Type, &Type, MutableValue), MapLookupRefusal> {
        let (key, value) = self.operations(policy).0?;
        match self {
            Self::Typed { value_mut, .. } => Ok((key, value, *value_mut)),
            Self::Withheld(refusal) => Err(refusal.clone()),
            Self::KeyUnsettled { .. } => unreachable!("settle_map_lookups settles every map"),
        }
    }

    /// The bridge types of `try_insert` and `insert_or_assign`, and how they
    /// take the value: where the methods taking a key are generated, the
    /// allocator is the standard one and the mapped type is not a class or is
    /// one `movable!` names, otherwise their refusal, the allocator's or the
    /// class's.
    pub(crate) fn insertion(
        &self,
        policy: &UnsafePolicy,
    ) -> Result<(&Type, &Type, InsertedValue), MapLookupRefusal> {
        let (key, value) = self.keyed(policy)?;
        self.allocator()?;
        match self {
            Self::Typed {
                value_class: Some(_),
                value_cpp,
                mapped_class,
                ..
            } => match mapped_class.as_ref() {
                MappedClass::Moved => Ok((key, value, InsertedValue::Moved)),
                MappedClass::Undestroyable { movable: true, why } => {
                    Err(MapLookupRefusal::UnmovableClass {
                        value: value_cpp.clone(),
                        why: why.clone(),
                    })
                }
                MappedClass::Undestroyable {
                    movable: false,
                    why,
                } => Err(MapLookupRefusal::UninsertableClass {
                    value: value_cpp.clone(),
                    why: why.clone(),
                }),
                MappedClass::Unsettled | MappedClass::Unstated => {
                    Err(MapLookupRefusal::ClassValueInsertion(value_cpp.clone()))
                }
            },
            Self::Typed {
                value_is_map: true,
                value_cpp,
                ..
            } => Err(MapLookupRefusal::MapValueInsertion(value_cpp.clone())),
            Self::Typed {
                value_enum: Some(_),
                ..
            }
            | Self::Typed {
                value_mut: MutableValue::Plain,
                ..
            } => Ok((key, value, InsertedValue::ByValue)),
            Self::Typed {
                value_mut: MutableValue::Pinned,
                ..
            } => Ok((key, value, InsertedValue::ByReference)),
            Self::Withheld(refusal) => Err(refusal.clone()),
            Self::KeyUnsettled { .. } => unreachable!("settle_map_lookups settles every map"),
        }
    }

    /// The key bridge type of `erase`: where the methods taking a key are
    /// generated, the allocator is the standard one and C++ may destroy the
    /// mapped type, otherwise their refusal, the allocator's or the class's.
    /// Erasing constructs nothing, so the rest of [`Self::insertion`]'s
    /// question is not its.
    pub(crate) fn erase(&self, policy: &UnsafePolicy) -> Result<&Type, MapLookupRefusal> {
        let (key, _) = self.keyed(policy)?;
        self.allocator()?;
        match self {
            Self::Typed {
                value_class: Some(_),
                value_cpp,
                mapped_class,
                ..
            }
            | Self::Typed {
                value_is_map: true,
                value_cpp,
                mapped_class,
                ..
            } => match mapped_class.as_ref() {
                MappedClass::Unstated | MappedClass::Moved => Ok(key),
                MappedClass::Undestroyable { why, .. } => {
                    Err(MapLookupRefusal::UndestroyableValue {
                        value: value_cpp.clone(),
                        why: why.clone(),
                    })
                }
                MappedClass::Unsettled => {
                    unreachable!("settle_map_lookups settles every class and map mapped type")
                }
            },
            _ => Ok(key),
        }
    }
}

/// Why a bound map has no `get` or no `iter`. Displayed as the reason on the
/// stub generated in its place.
#[derive(Debug, Clone)]
pub enum MapLookupRefusal {
    FloatKey(String, MapContainer),
    PointerKey(String),
    CharacterKey(String),
    ContainerKey(String),
    ClassOrEnumKey(String),
    OtherKey(String),
    /// A non-template comparison operator over the enum key replaces the
    /// built-in `<`.
    UserEnumOrdering(String),
    /// Nothing reported whether the enum key has a comparison operator of its
    /// own.
    UnknownEnumOrdering(String),
    /// A non-template `operator==` over the enum key replaces the built-in
    /// `==`.
    UserEnumEquality(String),
    /// A specialization of a standard functor which may replace the standard
    /// library's for the enum key.
    SpecializedFunctor {
        key: String,
        specialization: FunctorSpecialization,
    },
    /// Nothing reported whether the enum key has a standard functor
    /// specialized for it.
    UnknownSpecializations(String),
    /// An enum key or mapped type which cannot be copied out of the map.
    UncopyableEnum {
        role: &'static str,
        ty: String,
        why: &'static str,
    },
    TransparentComparator,
    UserComparator(String),
    UserHasher(String),
    UserKeyEquality(String),
    TransparentKeyEquality,
    EnumValue(String, EnumConstruction),
    /// A newtype enum key or mapped type which cannot be copied out of the
    /// map.
    UncopyableNewtypeEnum {
        role: &'static str,
        ty: String,
        why: UncopyableNewtype,
    },
    ValueNotGenerated {
        value: String,
        why: String,
    },
    PointerValue(String),
    CharacterValue(String),
    ContainerValue(String),
    OtherValue(String),
    /// The `unsafe_references_wrapped` policy, and what it withholds.
    WrappedReferences(WrappedMethods),
    ClassValueInsertion(String),
    /// A class `movable!` names, which autocxx knows cannot be moved in.
    UnmovableClass {
        value: String,
        why: String,
    },
    /// A class no `movable!` names, which autocxx knows cannot be moved in.
    UninsertableClass {
        value: String,
        why: String,
    },
    /// A class C++ may not destroy, which `erase` would.
    UndestroyableValue {
        value: String,
        why: String,
    },
    MapValueInsertion(String),
    /// An allocator other than `std::allocator` of the map's value type, by
    /// its spelling.
    UserAllocator(String),
}

/// The methods `unsafe_references_wrapped` withholds from a bound map, by
/// why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WrappedMethods {
    /// Each takes its key as a plain `&K`.
    TakingAKey,
    /// `iter`, whose items reference the map.
    Iter,
}

/// Why `unsafe_references_wrapped` withholds every method taking a key, of a
/// map and of a container in the table alike.
pub const WRAPPED_KEY: &str = "the unsafe_references_wrapped safety policy passes C++ references between Rust and C++ as CppRef, and the methods taking a key take it as a plain Rust reference: `&K`, or for a std::string key an autocxx::StringParam, which only references implement";

/// The keys both containers get `iter` and the methods taking a key for.
const MAP_KEYS: &str = "iter and the methods taking a key are generated only for bool, built-in integer, enum and std::string keys";

/// The C++ name of a standard functor.
const fn functor_name(functor: StandardFunctor) -> &'static str {
    match functor {
        StandardFunctor::Hash => "std::hash",
        StandardFunctor::Less => "std::less",
        StandardFunctor::EqualTo => "std::equal_to",
    }
}

/// What a standard functor does to keys.
const fn functor_use(functor: StandardFunctor) -> &'static str {
    match functor {
        StandardFunctor::Hash => "hashes",
        StandardFunctor::Less => "orders",
        StandardFunctor::EqualTo => "compares",
    }
}

impl std::fmt::Display for MapLookupRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::FloatKey(k, MapContainer::Ordered) => write!(
                f,
                "the key type `{k}` is floating-point; {MAP_KEYS} (NaN does not order under std::less)"
            ),
            Self::FloatKey(k, MapContainer::Unordered) => write!(
                f,
                "the key type `{k}` is floating-point; {MAP_KEYS} (NaN is not equal to itself)"
            ),
            Self::PointerKey(k) => write!(
                f,
                "the key type `{k}` is a pointer; iter and the methods taking a key are not generated for pointer keys"
            ),
            Self::CharacterKey(k) => write!(
                f,
                "the key type `{k}` is a character type; {MAP_KEYS}"
            ),
            Self::ContainerKey(k) => write!(
                f,
                "the key type `{k}` is a container; {MAP_KEYS}"
            ),
            Self::ClassOrEnumKey(k) => write!(
                f,
                "the key type `{k}` is a class, or an enum autocxx does not generate; {MAP_KEYS}"
            ),
            Self::OtherKey(k) => write!(
                f,
                "the key type `{k}` is not supported; {MAP_KEYS}"
            ),
            Self::UserEnumOrdering(k) => write!(
                f,
                "the key type `{k}` has a user-declared comparison operator, which replaces the built-in operator< std::less<Key> would call; autocxx cannot establish that it does not throw or how it orders keys, so the methods taking a key are generated only where the built-in comparison is used"
            ),
            Self::UnknownEnumOrdering(k) => write!(
                f,
                "autocxx cannot establish whether the key type `{k}` has a user-declared comparison operator, so the methods taking a key are not generated"
            ),
            Self::UserEnumEquality(k) => write!(
                f,
                "the key type `{k}` has a user-declared operator==, which replaces the built-in operator== std::equal_to<Key> would call; autocxx cannot establish that it does not throw or that it agrees with std::hash<Key>, so the methods taking a key are generated only where the built-in comparison is used"
            ),
            Self::SpecializedFunctor {
                key,
                specialization:
                    FunctorSpecialization {
                        functor,
                        of_the_enum: true,
                    },
            } => {
                let name = functor_name(*functor);
                write!(
                    f,
                    "the key type `{key}` has a specialization of {name} the program declares, which replaces the standard library's {name}<Key>; autocxx cannot establish that it does not throw or how it {} keys, so the methods taking a key are generated only where the standard library's {name}<Key> is used",
                    functor_use(*functor)
                )
            }
            Self::SpecializedFunctor {
                key,
                specialization:
                    FunctorSpecialization {
                        functor,
                        of_the_enum: false,
                    },
            } => {
                let name = functor_name(*functor);
                write!(
                    f,
                    "the program declares a partial specialization of {name}, or one over a type autocxx cannot read, which autocxx cannot rule out for the key type `{key}` and which would replace the standard library's {name}<Key>, so the methods taking a key are not generated"
                )
            }
            Self::UnknownSpecializations(k) => write!(
                f,
                "autocxx cannot establish whether the program declares a specialization of std::hash, std::less or std::equal_to for the key type `{k}`, so the methods taking a key are not generated"
            ),
            Self::UncopyableEnum { role, ty, why } => write!(
                f,
                "the {role} `{ty}` is an enum; its Rust binding is a Rust enum, which cannot represent every value C++ may store, so no reference to one is handed out, and it cannot be copied out and checked either: {why}"
            ),
            Self::TransparentComparator => write!(
                f,
                "the comparator is the transparent std::less<void>; the methods taking a key are generated only for the default std::less<Key>"
            ),
            Self::UserComparator(c) => write!(
                f,
                "the comparator `{c}` is not std::less<Key>; autocxx cannot establish that it does not throw or how it orders keys, so the methods taking a key are generated only for the default comparator"
            ),
            Self::UserHasher(h) => write!(
                f,
                "the hasher `{h}` is not std::hash<Key>; autocxx cannot establish that it does not throw or that it agrees with the key equality, so the methods taking a key are generated only for the default hasher"
            ),
            Self::UserKeyEquality(e) => write!(
                f,
                "the key equality `{e}` is not std::equal_to<Key>; autocxx cannot establish that it does not throw, so the methods taking a key are generated only for the default key equality"
            ),
            Self::TransparentKeyEquality => write!(
                f,
                "the key equality is the transparent std::equal_to<void>; the methods taking a key are generated only for the default std::equal_to<Key>"
            ),
            Self::EnumValue(v, EnumConstruction::Variants) => write!(
                f,
                "the mapped type `{v}` is an enum; its Rust binding is a Rust enum, which cannot represent every value C++ may store, so no reference to it is handed out: get_copied copies the value out and checks it"
            ),
            Self::EnumValue(v, EnumConstruction::CheckedConstants) => write!(
                f,
                "the mapped type `{v}` is an enum; no reference to it is handed out: get_copied copies the value out and checks it"
            ),
            Self::EnumValue(v, EnumConstruction::Unchecked) => write!(
                f,
                "the mapped type `{v}` is an enum; no reference to it is handed out: get_copied copies the value out"
            ),
            Self::UncopyableNewtypeEnum { role, ty, why } => write!(
                f,
                "the {role} `{ty}` is an enum which cannot be copied out: {}",
                why.why()
            ),
            Self::ValueNotGenerated { value, why } => {
                write!(f, "the mapped type `{value}` has no autocxx binding: {why}")
            }
            Self::PointerValue(v) => write!(
                f,
                "the mapped type `{v}` is a pointer; iter and the methods taking a key are not generated for pointer mapped types"
            ),
            Self::CharacterValue(v) => write!(
                f,
                "the mapped type `{v}` is a character type; iter and the methods taking a key are not generated for character mapped types"
            ),
            Self::ContainerValue(v) => write!(
                f,
                "the mapped type `{v}` is a container; iter and the methods taking a key are not generated for container mapped types"
            ),
            Self::OtherValue(v) => write!(
                f,
                "the mapped type `{v}` is not supported; iter and the methods taking a key are not generated for it"
            ),
            Self::WrappedReferences(WrappedMethods::TakingAKey) => f.write_str(WRAPPED_KEY),
            Self::WrappedReferences(WrappedMethods::Iter) => write!(
                f,
                "the unsafe_references_wrapped safety policy passes C++ references between Rust and C++ as CppRef, and iter hands out references into the map as plain Rust references"
            ),
            Self::ClassValueInsertion(v) => write!(
                f,
                "the mapped type `{v}` is a class; try_insert and insert_or_assign are generated only for bool, built-in integer, floating-point, enum and std::string mapped types, as autocxx cannot establish whether a class can be moved into the map, unless {}",
                movable_statement(v, true)
            ),
            Self::UnmovableClass { value, why } => write!(
                f,
                "the mapped type `{value}` is named by movable!, but autocxx cannot move it into the map, so try_insert and insert_or_assign are not generated: {why}"
            ),
            Self::UninsertableClass { value, why } => write!(
                f,
                "the mapped type `{value}` is a class autocxx cannot move into the map, so try_insert and insert_or_assign are not generated: {why}"
            ),
            Self::UndestroyableValue { value, why } => write!(
                f,
                "erase destroys the mapped value, and autocxx cannot establish that C++ lets it destroy a `{value}`, so erase is not generated: {why}"
            ),
            Self::MapValueInsertion(v) => write!(
                f,
                "the mapped type `{v}` is a map; try_insert and insert_or_assign are generated only for bool, built-in integer, floating-point, enum and std::string mapped types, as autocxx cannot establish whether a map can be moved into the map"
            ),
            Self::UserAllocator(allocator) => write!(
                f,
                "the allocator `{allocator}` is not std::allocator of the map's value type; inserting and erasing allocate, construct and destroy entries through it, which runs code autocxx cannot see, so try_insert, insert_or_assign and erase are generated only for the default allocator"
            ),
        }
    }
}

/// One of the C++ helper functions autocxx generates beside a bound map.
#[derive(Copy, Clone)]
pub enum MapShim {
    /// `new` of an empty map, answering a `std::unique_ptr`.
    New,
    /// `size`.
    Len,
    /// `empty`.
    IsEmpty,
    /// One `find`, answering the address of the mapped value or
    /// null.
    Get,
    /// [`MapShim::Get`] over an enum mapped type, answering whether the key
    /// is present and writing the value as its integer.
    GetCopied,
    /// [`MapShim::Get`] with the key made from a `&str`'s bytes.
    GetStr,
    /// [`MapShim::GetCopied`] with the key made from a `&str`'s bytes.
    GetCopiedStr,
    /// [`MapShim::Get`] on a mutable map, answering a mutable address.
    IndexMut,
    /// [`MapShim::IndexMut`] with the key made from a `&str`'s bytes.
    IndexMutStr,
    /// Inserts unless the key is present: with `emplace_hint` after
    /// `lower_bound` in a `std::map`, with `emplace` after `find` in a
    /// `std::unordered_map`.
    TryInsert,
    /// [`MapShim::TryInsert`] with the key made from a `&str`'s bytes and
    /// moved into a new node.
    TryInsertStr,
    /// [`MapShim::TryInsert`], assigning the value where the key is present.
    InsertOrAssign,
    /// [`MapShim::InsertOrAssign`] as [`MapShim::TryInsertStr`] is to
    /// [`MapShim::TryInsert`].
    InsertOrAssignStr,
    /// [`MapShim::TryInsert`] of a `std::string` mapped value constructed in
    /// the new node from a `&str`'s bytes.
    TryInsertStrValue,
    /// [`MapShim::InsertOrAssign`] as [`MapShim::TryInsertStrValue`] is to
    /// [`MapShim::TryInsert`], assigning the bytes where the key is present.
    InsertOrAssignStrValue,
    /// [`MapShim::TryInsertStrValue`] with the key as in
    /// [`MapShim::TryInsertStr`].
    TryInsertStrStrValue,
    /// [`MapShim::InsertOrAssignStrValue`] with the key as in
    /// [`MapShim::InsertOrAssignStr`].
    InsertOrAssignStrStrValue,
    /// `erase` by key.
    Erase,
    /// [`MapShim::Erase`] with the key made from a `&str`'s bytes.
    EraseStr,
    /// Makes the cursor `next` walks: the map's `begin` and `end`.
    Iter,
    /// Writes the addresses of the cursor's key and mapped value (or, for an
    /// enum, its integer) and advances, or answers false at the end without
    /// advancing.
    Next,
}

impl MapShim {
    /// What the method is called on the Rust side, and the tail of what the
    /// C++ function is called.
    pub(crate) const fn rust_name(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Len => "len",
            Self::IsEmpty => "is_empty",
            Self::Get => "get",
            Self::GetCopied => "get_copied",
            Self::GetStr => "get_str",
            Self::GetCopiedStr => "get_copied_str",
            Self::IndexMut => "index_mut",
            Self::IndexMutStr => "index_mut_str",
            Self::TryInsert => "try_insert",
            Self::TryInsertStr => "try_insert_str",
            Self::InsertOrAssign => "insert_or_assign",
            Self::InsertOrAssignStr => "insert_or_assign_str",
            Self::TryInsertStrValue => "try_insert_str_value",
            Self::InsertOrAssignStrValue => "insert_or_assign_str_value",
            Self::TryInsertStrStrValue => "try_insert_str_str_value",
            Self::InsertOrAssignStrStrValue => "insert_or_assign_str_str_value",
            Self::Erase => "erase",
            Self::EraseStr => "erase_str",
            Self::Iter => "iter",
            Self::Next => "next",
        }
    }

    /// The C++ function's name, and the name the `cxx::bridge` declares it
    /// by. Unique per `include_cpp!`: cxx names the symbol after the
    /// function alone, and two bridges binding one specialization both
    /// declare it.
    pub(crate) fn cpp_name(self, holder: &QualifiedName, config: &IncludeCppConfig) -> String {
        generated_names::per_bridge(config, &holder_companion_name(holder, self.rust_name()))
    }
}

impl HolderSurface {
    /// Every name the payload's conversion met: what the payload was
    /// converted from, and anything that conversion passed through on the way,
    /// which may be more than the accessors go on to spell. For a
    /// `std::weak_ptr` it is the sibling holder, which carries the payload in
    /// turn.
    ///
    /// This is the holder's whole dependency, and `deps.rs` is where it is
    /// read. Nothing else names the payload - a function handling one of these
    /// names the holder and only the holder - so without this the garbage
    /// collector may keep a holder whose payload it collected, and an ignored
    /// payload leaves accessors naming a type nothing declares.
    pub(crate) fn deps(&self) -> impl Iterator<Item = &QualifiedName> {
        let deps = match self {
            Self::SharedPtr { deps, .. }
            | Self::UniquePtr { deps, .. }
            | Self::WeakPtr { deps, .. }
            | Self::VectorOfPointers { deps, .. }
            | Self::CustomPtr { deps, .. }
            | Self::ConstRef { deps, .. } => Some(deps),
            Self::Map { lookup, .. } => lookup.deps(),
        };
        deps.into_iter().flatten()
    }
}

/// The name of a companion of `holder`: one of its shims (and the name the
/// `cxx::bridge` declares it by), a map's cursor, or a Rust type generated
/// beside it. See [`generated_names::holder_companion`].
///
/// Built rather than allocated: `BridgeNameTracker` and `fixed_bridge_names`
/// run during analysis, and the holder these belong to is manufactured after
/// that. A C++ item named where these are named is refused instead, by
/// `check_names`.
fn holder_companion_name(holder: &QualifiedName, role: &str) -> String {
    generated_names::holder_companion(holder.get_final_item(), role)
}

/// The C++ struct `iter` and `next` walk a bound map with, named as
/// [`MapShim::cpp_name`] names the functions.
pub fn map_cursor_name(holder: &QualifiedName, config: &IncludeCppConfig) -> String {
    generated_names::per_bridge(config, &holder_companion_name(holder, "cursor"))
}

/// The concrete types each bridge names through a [`bridge_alias_name`] of
/// its own, with the helpers beside a holder: every one but a type a
/// `concrete!` directive names, whose C++ name is the one its directive chose.
pub fn named_per_bridge<P: AnalysisPhase>(
    apis: &super::apivec::ApiVec<P>,
    config: &IncludeCppConfig,
) -> HashSet<QualifiedName> {
    apis.iter()
        .filter_map(|api| match api {
            Api::ConcreteType { .. } if !is_named_by_directive(api.name(), config) => {
                Some(api.name().clone())
            }
            _ => None,
        })
        .collect()
}

/// Whether the concrete type `name` has the name a `concrete!` directive
/// chose. Nothing else may have such a name: see
/// `ConcreteProbes::confirm_names_free`.
pub fn is_named_by_directive(name: &QualifiedName, config: &IncludeCppConfig) -> bool {
    name.get_namespace().is_empty()
        && config
            .concretes
            .values()
            .any(|chosen| chosen == name.get_final_item())
}

/// What a holder's helpers are named after: the holder, or its per-bridge
/// alias for one of [`named_per_bridge`].
pub fn holder_companion_base(
    holder: &QualifiedName,
    per_bridge: &HashSet<QualifiedName>,
    config: &IncludeCppConfig,
) -> QualifiedName {
    if per_bridge.contains(holder) {
        QualifiedName::new_from_cpp_name(&bridge_alias_name(holder, config))
    } else {
        holder.clone()
    }
}

/// The C++ typedef of a concrete type which its `cxx::bridge` names it by: cxx
/// names the `std::unique_ptr` support it defines for the type after the C++
/// name, so each bridge needs one of its own.
pub fn bridge_alias_name(holder: &QualifiedName, config: &IncludeCppConfig) -> String {
    generated_names::per_bridge(config, &holder_companion_name(holder, "bridged"))
}

/// The Rust type a bound map's `iter` returns, beside the map in the
/// output mod.
pub fn map_iterator_name(holder: &QualifiedName) -> String {
    holder_companion_name(holder, "iterator")
}

/// One of the C++ helper functions autocxx generates beside the opaque holder
/// it lowers a `std::shared_ptr<const T>` to.
///
/// cxx sees that holder as an ordinary opaque extern type, so nothing about it
/// being a smart pointer reaches Rust by itself: these three shims are the
/// whole of what a caller can do with one. Their names are derived from the
/// holder's, here, because the Rust and C++ halves of the codegen each write
/// one end of the same declaration and have to agree on it. See
/// google/autocxx#799.
#[derive(Copy, Clone)]
pub enum SharedPtrShim {
    /// `std::shared_ptr::get`. The payload is `const` in C++, so this reaches
    /// Rust as a `*const T` - or a `CppRef<T>` under
    /// `ReferencesWrappedAllFunctionsSafe` - and never as a `&mut`.
    Get,
    /// Copy-construction of the holder, which is what makes a second owner of
    /// the same payload and raises the reference count.
    Clone,
    /// `std::shared_ptr::use_count`, returned as an `int64_t` rather than the
    /// `long` C++ declares: `long` is 32 bits on Windows, and cxx would
    /// typecheck the shim against the wrong signature there.
    UseCount,
}

impl SharedPtrShim {
    pub(crate) const ALL: [Self; 3] = [Self::Get, Self::Clone, Self::UseCount];

    /// What the method is called on the Rust side, and the tail of what the
    /// C++ function is called.
    pub(crate) const fn rust_name(self) -> &'static str {
        match self {
            Self::Get => "get",
            Self::Clone => "clone",
            Self::UseCount => "use_count",
        }
    }

    /// The C++ function's name, and the name the `cxx::bridge` declares it by.
    pub(crate) fn cpp_name(self, holder: &QualifiedName) -> String {
        holder_companion_name(holder, self.rust_name())
    }
}

/// One of the C++ helper functions autocxx generates beside the opaque holder
/// it lowers a `std::unique_ptr<const T>` to.
///
/// The reading half of what `std::shared_ptr` gets: there is nothing to
/// copy-construct and no count to read, and the ownership a `std::unique_ptr`
/// does have cannot be handed to Rust without a `Pin<&mut>` receiver and a way
/// to build a holder, neither of which this surface has. See
/// google/autocxx#799.
#[derive(Copy, Clone)]
pub enum UniquePtrShim {
    /// `std::unique_ptr::get`. As with `std::shared_ptr`, the payload is
    /// `const` in C++, so this reaches Rust as a `*const T` - or a `CppRef<T>`
    /// under `ReferencesWrappedAllFunctionsSafe` - and never as a `&mut`.
    Get,
    /// `std::unique_ptr::operator bool`, negated. A `std::unique_ptr` may hold
    /// nothing, and this is the whole of the question `get` does not answer -
    /// which under the wrapped-references policy is what a caller has to
    /// settle before it may call `get` at all.
    ///
    /// Not called `is_null`, which is what C++ makes of `!p` and what cxx
    /// calls the same question about its own smart pointer. That is the
    /// trouble: a holder usually reaches Rust inside a `cxx::UniquePtr`, whose
    /// inherent `is_null` would win over this one and quietly answer about the
    /// wrong pointer - and the two disagree exactly when it matters, since a
    /// present holder may hold nothing.
    PayloadIsNull,
}

impl UniquePtrShim {
    pub(crate) const ALL: [Self; 2] = [Self::Get, Self::PayloadIsNull];

    /// What the method is called on the Rust side, and the tail of what the
    /// C++ function is called.
    pub(crate) const fn rust_name(self) -> &'static str {
        match self {
            Self::Get => "get",
            Self::PayloadIsNull => "payload_is_null",
        }
    }

    /// The C++ function's name, and the name the `cxx::bridge` declares it by.
    pub(crate) fn cpp_name(self, holder: &QualifiedName) -> String {
        holder_companion_name(holder, self.rust_name())
    }
}

/// The one C++ helper function autocxx generates beside the opaque holder it
/// lowers an instantiation of a user's smart pointer template to.
///
/// autocxx knows nothing about such a template beyond what `smart_pointer!`
/// claims, so this is the whole of that claim: `get()` on a `const` one yields
/// a pointer to the first template argument. Copying, emptiness and reference
/// counts are things a particular smart pointer may or may not have, and none
/// of them has one spelling across the smart pointers people write; whether the
/// pointer `get` answers with is null is the emptiness question a caller can
/// already ask. See google/autocxx#670.
#[derive(Copy, Clone)]
pub enum CustomPtrShim {
    /// The template's `get`, as a raw pointer. Raw rather than a reference for
    /// the reason every other holder's `get` is: the smart pointer may hold
    /// nothing, and nothing here knows how long what it points at lives.
    Get,
}

impl CustomPtrShim {
    pub(crate) const ALL: [Self; 1] = [Self::Get];

    /// What the method is called on the Rust side, and the tail of what the
    /// C++ function is called.
    pub(crate) const fn rust_name(self) -> &'static str {
        match self {
            Self::Get => "get",
        }
    }

    /// The C++ member function this calls. The same word as the Rust method's
    /// name, and not by coincidence: `get` is what the directive claims the
    /// template calls it.
    pub(crate) const fn cpp_member_name(self) -> &'static str {
        match self {
            Self::Get => "get",
        }
    }

    /// The C++ function's name, and the name the `cxx::bridge` declares it by.
    pub(crate) fn cpp_name(self, holder: &QualifiedName) -> String {
        holder_companion_name(holder, self.rust_name())
    }
}

/// The one C++ helper function autocxx generates beside the opaque holder it
/// lowers a `const` reference to a C++ variable to.
///
/// The holder is a `std::reference_wrapper<const T>`, which always refers to
/// something - it has no empty state - so unlike the smart-pointer holders
/// there is no null to ask about and nothing to own. Reading the referent is
/// the whole surface. See google/autocxx#94.
#[derive(Copy, Clone)]
pub enum ConstRefShim {
    /// `std::reference_wrapper::get`, as a pointer. A pointer rather than a
    /// reference because that is how every other holder hands its payload
    /// over, and because Rust's own reference would need a lifetime nothing
    /// here can supply: the referent is a C++ object of static storage
    /// duration, whose life begins and ends outside anything Rust can see.
    Get,
}

impl ConstRefShim {
    pub(crate) const ALL: [Self; 1] = [Self::Get];

    /// What the method is called on the Rust side, and the tail of what the
    /// C++ function is called.
    pub(crate) const fn rust_name(self) -> &'static str {
        match self {
            Self::Get => "get",
        }
    }

    /// The C++ function's name, and the name the `cxx::bridge` declares it by.
    pub(crate) fn cpp_name(self, holder: &QualifiedName) -> String {
        holder_companion_name(holder, self.rust_name())
    }
}

/// One of the C++ helper functions autocxx generates beside the opaque holder
/// it lowers a `std::weak_ptr<const T>` to.
///
/// A `std::weak_ptr` gives no access to the payload at all - `lock` is how C++
/// reads one, and it answers with a `std::shared_ptr` - so these two are the
/// whole surface, and `expired` is written in Rust as the `use_count() == 0`
/// C++ defines it to be. See google/autocxx#799.
#[derive(Copy, Clone)]
pub enum WeakPtrShim {
    /// `std::weak_ptr::lock`, whose result is the sibling
    /// `std::shared_ptr<const T>` holder. C++ answers with an empty
    /// `shared_ptr` where the payload is gone, and so does this: the holder is
    /// always there, and it is `get` on it which is then null.
    Lock,
    /// `std::weak_ptr::use_count`, returned as an `int64_t` for the reason
    /// [`SharedPtrShim::UseCount`] gives.
    UseCount,
}

impl WeakPtrShim {
    pub(crate) const ALL: [Self; 2] = [Self::Lock, Self::UseCount];

    /// What the method is called on the Rust side, and the tail of what the
    /// C++ function is called.
    pub(crate) const fn rust_name(self) -> &'static str {
        match self {
            Self::Lock => "lock",
            Self::UseCount => "use_count",
        }
    }

    /// The C++ function's name, and the name the `cxx::bridge` declares it by.
    pub(crate) fn cpp_name(self, holder: &QualifiedName) -> String {
        holder_companion_name(holder, self.rust_name())
    }
}

/// One of the C++ helper functions autocxx generates beside the opaque holder
/// it lowers a `std::vector<T*>` to.
///
/// Only these are shims, and none can be misused: they are the C++
/// container's own default constructor, `size` and `operator[]`, and the
/// last is reached from Rust only through an `unsafe fn` which states the
/// bound it needs. The rest
/// of the surface - `get`, `is_empty`, `iter` - is written in Rust in terms of
/// them, because a bounds check costs nothing there and an extra shim would.
/// See google/autocxx#330.
#[derive(Copy, Clone)]
pub enum VectorShim {
    /// An empty vector on the heap. Its elements are pointers, which
    /// destroying it leaves alone, and its allocator `std::allocator`.
    New,
    /// `std::vector::size`, as a `size_t`.
    Len,
    /// `std::vector::operator[]`, which is undefined out of range, so the
    /// method Rust wraps it in says so. It hands back the element by value -
    /// the stored pointer copied out, not a borrow of the slot holding it -
    /// so a later mutation of the vector cannot change what the caller got.
    GetUnchecked,
}

impl VectorShim {
    pub(crate) const ALL: [Self; 3] = [Self::New, Self::Len, Self::GetUnchecked];

    /// What the method is called on the Rust side, and the tail of what the
    /// C++ function is called.
    pub(crate) const fn rust_name(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Len => "len",
            Self::GetUnchecked => "get_unchecked",
        }
    }

    /// The C++ function's name, and the name the `cxx::bridge` declares it by.
    pub(crate) fn cpp_name(self, holder: &QualifiedName) -> String {
        holder_companion_name(holder, self.rust_name())
    }
}

/// Details about a C++ struct.
#[derive(Debug)]
pub struct StructDetails {
    pub(crate) item: ItemStruct,
    pub(crate) has_rvalue_reference_fields: bool,
    /// The size and alignment bindgen laid this struct out to, where bindgen
    /// reported them. Read by [`crate::conversion::layout_assertions`], and by
    /// the POD analysis for the alignment of a base.
    pub(crate) layout: Option<TypeLayout>,
    /// Each `operator=` the struct declares, which the parse phase makes no
    /// function of: see [`DeclaredAssignmentOperator`].
    pub(crate) assignment_operators: Vec<DeclaredAssignmentOperator>,
}

/// An `operator=` a class declares, as bindgen reported it. Read by the
/// special member analysis and by `analysis::assignment`, which binds it under
/// a name of its own: kept out of the parsed functions, its bindgen name cannot
/// meet a member's.
#[derive(Debug, Clone)]
pub struct DeclaredAssignmentOperator {
    /// The receiver, then the parameters, as bindgen wrote them.
    pub(crate) inputs: Punctuated<FnArg, Comma>,
    pub(crate) output: ReturnType,
    pub(crate) facts: FunctionFacts,
}

#[derive(Clone, Copy, Debug)]
pub enum CastMutability {
    ConstToConst,
    MutToConst,
    MutToMut,
}

/// Indicates that this function (which is synthetic) should
/// be a trait implementation rather than a method or free function.
#[derive(Clone, Debug)]
pub enum TraitSynthesis {
    Cast {
        to_type: QualifiedName,
        mutable: CastMutability,
    },
    AllocUninitialized(QualifiedName),
    FreeUninitialized(QualifiedName),
}

/// Details of a subclass constructor.
///
/// One synthesized [`Api::Function`] carries two separate things: the
/// bridge-visible wrapper Rust calls, and - in `cpp_impl` - the peer class's
/// own C++ constructor. The two are consumed independently: the C++ codegen's
/// `add_needs` collects `cpp_impl` into the constructors it writes into the
/// peer class, and generates the wrapper separately, while the Rust codegen's
/// `find_trivially_constructed_subclasses` reads `is_trivial` to decide which
/// subclasses get a `CppPeerConstructor` impl. Neither uses what the other
/// does.
///
/// The tidier shape is a separate [`Api`] variant for the peer's constructor.
/// The cost of one is not in the variant itself. Some of it the compiler
/// asks for, at every exhaustive match over [`Api`] - `Api::name_info`,
/// `error_reporter::convert_apis`, `check_names`,
/// `RsCodeGenerator::generate_rs_for_api`. The rest it doesn't: both
/// `HasDependencies::deps` impls and `needs_cpp_codegen` fall through to a
/// default, so a variant nobody remembered to add there is silently one with
/// no dependencies and no C++ to generate. That is worth paying once, as part
/// of a broader cleanup of how synthesized APIs are represented, rather than
/// for this one struct.
///
/// Decision: this stays as it is until that cleanup happens.
#[derive(Clone, Debug)]
pub struct SubclassConstructorDetails {
    pub(crate) subclass: SubclassName,
    pub(crate) is_trivial: bool,
    /// Implementation of the constructor _itself_ as distinct
    /// from any wrapper function we create to call it.
    pub(crate) cpp_impl: CppFunction,
}

/// Contributions to traits representing C++ superclasses that
/// we may implement as Rust subclasses.
#[derive(Clone, Debug)]
pub struct SuperclassMethod {
    pub(crate) name: Ident,
    pub(crate) receiver: QualifiedName,
    pub(crate) params: Punctuated<FnArg, Comma>,
    /// How each of `params` was converted for the Rust-calls-C++ direction,
    /// receiver included, so that codegen can undo the conversion for the
    /// direction a `subclass!` override is really called in. See
    /// [`TypeConversionPolicy::inverse_rust_conversion`].
    pub(crate) param_conversions: Vec<TypeConversionPolicy>,
    pub(crate) ret_type: ReturnType,
    /// How the return value was converted for the Rust-calls-C++ direction, so
    /// that codegen can undo that conversion too - a `subclass!` override
    /// produces this value rather than receiving it. See
    /// [`TypeConversionPolicy::inverse_rust_return_conversion`].
    pub(crate) ret_conversion: Option<TypeConversionPolicy>,
    pub(crate) receiver_mutability: ReceiverMutability,
    pub(crate) requires_unsafe: UnsafetyNeeded,
    /// Whether the peer class offers a `foo_super` helper by which a Rust
    /// subclass can call the superclass's own implementation of this method.
    /// It doesn't if the method is pure virtual (there is no implementation)
    /// or `private` (C++ lets a derived class override such a method but not
    /// call it), and then the `_methods` trait item has no default body and
    /// every Rust subclass has to implement it.
    pub(crate) has_super_helper: bool,
    /// How to call the superclass's own binding for this method, so that the
    /// superclass can implement its own `_methods` trait alongside its
    /// subclasses. Whether such a binding exists at all is not settled until
    /// codegen; see <https://github.com/google/autocxx/issues/609>.
    pub(crate) superclass_binding: SuperclassBinding,
}

/// Why a typedef ended up as an [`Api::OpaqueTypedef`]: which of the things it
/// was defined in terms of autocxx could not generate, and that thing's own
/// reason. Kept so that the failure a user reads about is the one that
/// actually happened, rather than the fact that a stand-in type was used.
#[derive(Clone, Debug)]
pub struct OpaqueTypedefReason {
    pub(crate) culprit: QualifiedName,
    pub(crate) reason: Box<ConvertErrorFromCpp>,
}

/// How the superclass's own binding for a virtual method differs from the
/// shape its `_methods` trait uses. The two are generated from the same
/// C++ method, so the parameters always line up - a `UniquePtr<T>` is
/// accepted wherever the superclass's binding asks for an
/// `impl ValueParam<T>` or an `impl ToCppString` - but the return value
/// need not.
#[derive(Clone, Debug)]
pub struct SuperclassBinding {
    /// The superclass's binding hands back an `impl New`, where the trait
    /// deals in `UniquePtr`, so forwarding to it has to emplace the result.
    pub(crate) returns_new: bool,
    /// The trait takes a smart pointer the method declares by rvalue
    /// reference as a reference to it, which the superclass's binding, taking
    /// an `impl RValueParam`, has no way to accept. The superclass then does
    /// not implement its own traits.
    pub(crate) takes_rvalue_reference_through_reference: bool,
}

#[derive(Clone, Debug)]
pub struct TraitImplSignature {
    pub(crate) ty: Type,
    pub(crate) trait_signature: Type,
    /// The trait is 'unsafe' itself
    pub(crate) unsafety: Option<Unsafe>,
}

impl Eq for TraitImplSignature {}

impl PartialEq for TraitImplSignature {
    fn eq(&self, other: &Self) -> bool {
        totokens_equal(&self.unsafety, &other.unsafety)
            && totokens_equal(&self.ty, &other.ty)
            && totokens_equal(&self.trait_signature, &other.trait_signature)
    }
}

fn totokens_to_string<T: ToTokens>(a: &T) -> String {
    a.to_token_stream().to_string()
}

fn totokens_equal<T: ToTokens>(a: &T, b: &T) -> bool {
    totokens_to_string(a) == totokens_to_string(b)
}

fn hash_totokens<T: ToTokens, H: std::hash::Hasher>(a: &T, state: &mut H) {
    use std::hash::Hash;
    totokens_to_string(a).hash(state);
}

impl std::hash::Hash for TraitImplSignature {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        hash_totokens(&self.ty, state);
        hash_totokens(&self.trait_signature, state);
        hash_totokens(&self.unsafety, state);
    }
}

#[derive(Clone, Debug)]
pub enum Provenance {
    Bindgen,
    SynthesizedOther,
    SynthesizedSubclassConstructor(Box<SubclassConstructorDetails>),
}

/// A static data member of a class, which bindgen generates beside the class
/// under a name joining the two, and which autocxx presents as part of the
/// class instead.
#[derive(Clone, Debug)]
pub struct StaticMember {
    /// The class C++ declares the member in.
    pub class: QualifiedName,
    /// The member's name as C++ spells it.
    pub cpp_name: String,
    /// The name bindgen generated the member under, beside its class.
    pub generated: QualifiedName,
    /// bindgen's type for the member, `const` marker included.
    pub ty: Box<crate::minisyn::Type>,
    /// Whether C++ may assign to the member.
    pub mutable: bool,
    /// Why a member C++ may assign has no setter: its name is taken.
    pub withheld_setter: Option<String>,
    /// The name its associated constant or getter takes in Rust.
    pub rust_name: String,
    /// Whether it is a class template's, which an explicit specialization may
    /// declare without `const`, so that C++ may write it whatever `mutable`
    /// says.
    pub specializable: bool,
}

/// A C++ function for which we need to generate bindings, but haven't
/// yet analyzed in depth. This is little more than a `ForeignItemFn`
/// broken down into its constituent parts, plus some metadata from the
/// surrounding bindgen parsing context.
///
/// Some parts of the code synthesize additional functions and then
/// pass them through the same pipeline _as if_ they were discovered
/// during normal bindgen parsing. If that happens, they'll create one
/// of these structures, and typically fill in some of the
/// `synthesized_*` members which are not filled in from bindgen.
#[derive(Clone, Debug)]
pub struct FuncToConvert {
    pub(crate) provenance: Provenance,
    pub(crate) ident: Ident,
    pub(crate) doc_attrs: Vec<Attribute>,
    pub(crate) inputs: Punctuated<FnArg, Comma>,
    pub(crate) variadic: bool,
    pub(crate) output: ReturnType,
    pub(crate) vis: Visibility,
    pub(crate) original_name: Option<CppOriginalName>,
    /// Used for static functions only. For all other functons,
    /// this is figured out from the receiver type in the inputs.
    pub(crate) self_ty: Option<QualifiedName>,
    /// If we wish to use a different 'this' type than the original
    /// method receiver, e.g. because we're making a subclass
    /// constructor, fill it in here.
    pub(crate) synthesized_this_type: Option<QualifiedName>,
    /// If this function should actually belong to a trait.
    pub(crate) add_to_trait: Option<TraitSynthesis>,
    /// If Some, this function didn't really exist in the original
    /// C++ and instead we're synthesizing it.
    pub(crate) synthetic_cpp: Option<(CppFunctionBody, CppFunctionKind)>,
    /// For a form leaving out arguments C++ has defaults for, the Rust name of
    /// the full function.
    pub(crate) omitted_argument_form_of: Option<String>,
    /// What C++ declares of it.
    pub(crate) facts: FunctionFacts,
    /// For each parameter, by position, the signature carried by its type if
    /// that is an instantiation over a function type, such as `std::function`,
    /// taken directly or through a typedef. Empty where there is none, and for
    /// a function we synthesize ourselves.
    pub(crate) function_type_params: Vec<Option<ParamSignature>>,
    /// The same for the return type.
    pub(crate) function_type_return: Option<ParamSignature>,
}

impl FuncToConvert {
    /// How many parameters C++ declares, the object parameter bindgen names
    /// `this` not among them.
    pub(crate) fn declared_parameters(&self) -> usize {
        self.inputs.iter().filter(|arg| !is_this(&arg.0)).count()
    }
}

/// Whether `arg` is the object parameter bindgen names `this`.
pub(crate) fn is_this(arg: &syn::FnArg) -> bool {
    matches!(arg, syn::FnArg::Typed(pt) if matches!(&*pt.pat, syn::Pat::Ident(i) if i.ident == "this"))
}

/// How Rust reaches a variable with static storage duration.
#[derive(Clone, Debug)]
pub enum VariableReach {
    /// Through the symbol bindgen declared, which Rust links against.
    Symbol,
    /// Through a getter in the generated C++ file, which reads that file's
    /// copy of a constant with internal linkage: there is no symbol.
    FileCopy {
        /// bindgen's type for the variable, `const` marker included.
        ty: Box<crate::minisyn::Type>,
    },
    /// Through an accessor returning a pointer to the calling thread's object
    /// of a `thread_local` variable, which no symbol names.
    PerThread {
        /// bindgen's type for the variable, `const` marker included.
        ty: Box<crate::minisyn::Type>,
        /// Whether C++ may write the variable.
        mutable: bool,
        /// Whether it has internal linkage, as a `static thread_local` has.
        internal: bool,
    },
}

/// What C++ declares of a function, as bindgen reported it: one record, read
/// alike for a function bindgen generated, a class template's member and an
/// `operator=`. A function autocxx synthesizes has [`Self::default`].
#[derive(Clone, Debug)]
pub struct FunctionFacts {
    pub(crate) virtualness: Option<Virtualness>,
    pub(crate) cpp_vis: CppVisibility,
    pub(crate) special_member: Option<SpecialMemberKind>,
    /// What C++ says this is: a constructor, a destructor, a static method or
    /// an ordinary one. `None` for a free function, which has no method kind,
    /// and for a function autocxx synthesized, which bindgen never saw.
    pub(crate) method_kind: Option<CppMethodKind>,
    /// =delete or =default
    pub(crate) is_deleted: Option<Explicitness>,
    /// What C++ wrote on this function: its availability and attributes.
    pub(crate) attributes: crate::attributes::AttributeFacts,
    /// How a member function takes the object it is called on.
    pub(crate) object: ObjectParameter,
    /// The exception specification C++ declared this function with;
    /// [`ExceptionSpecification::None`] where it declared none.
    pub(crate) exception_specification: ExceptionSpecification,
    /// Whether C++ declared this function `consteval`.
    pub(crate) is_consteval: bool,
    /// Whether C++ declared this member function `final`, which no override
    /// may override.
    pub(crate) is_final: bool,
    /// The name C++ gives the function where bindgen names it by an
    /// identifier of its own.
    pub(crate) special_name: Option<SpecialName>,
    /// The calling convention it is declared with. Only one with the default
    /// convention for its kind fits a pointer declared with none.
    pub(crate) calling_convention: CallingConvention,
    /// How many of its parameters, counting back from the last, have a
    /// default argument.
    pub(crate) defaulted_parameters: usize,
    /// The name C++ declares each input with, `None` for one it leaves
    /// unnamed; empty where bindgen reported none, as for a function autocxx
    /// made. [`FuncToConvert::inputs`] holds the names bindgen made fit for
    /// Rust.
    pub(crate) cpp_param_names: Vec<Option<String>>,
    /// The linkage C++ gives the function; for an accessor autocxx made, that
    /// of the variable it names where that is internal, and `None` otherwise.
    pub(crate) linkage: Option<CppLinkage>,
    /// Whether its symbol has hidden visibility and the translation unit does
    /// not define it, so that only the binary which defines it can link to it.
    pub(crate) hidden_elsewhere: bool,
    /// Whether it is inline and the translation unit does not define it. C++
    /// requires an inline function's definition in every translation unit
    /// which odr-uses it, the one autocxx generates included.
    pub(crate) inline_without_definition: bool,
}

impl Default for FunctionFacts {
    fn default() -> Self {
        Self {
            virtualness: None,
            cpp_vis: CppVisibility::Public,
            special_member: None,
            method_kind: None,
            is_deleted: None,
            attributes: crate::attributes::AttributeFacts::default(),
            object: ObjectParameter::default(),
            exception_specification: ExceptionSpecification::None,
            is_consteval: false,
            is_final: false,
            special_name: None,
            calling_convention: CallingConvention::Default,
            defaulted_parameters: 0,
            cpp_param_names: Vec::new(),
            linkage: None,
            hidden_elsewhere: false,
            inline_without_definition: false,
        }
    }
}

impl FunctionFacts {
    /// `=delete` or `=default`, as code calling the function sees it: an
    /// inline function the translation unit does not define, or a hidden one
    /// it does not define, cannot be called from the C++ autocxx generates,
    /// as a deleted one cannot.
    pub(crate) const fn explicitness_for_callers(&self) -> Option<Explicitness> {
        if self.inline_without_definition || self.hidden_elsewhere {
            Some(Explicitness::Deleted)
        } else {
            self.is_deleted
        }
    }

    /// Whether the function has no symbol outside the translation unit
    /// defining it: `static` at namespace scope, or in an anonymous namespace.
    /// Only a file including the header can call it.
    pub(crate) const fn has_internal_linkage(&self) -> bool {
        matches!(
            self.linkage,
            Some(CppLinkage::Internal | CppLinkage::UniqueExternal)
        )
    }

    /// For a conversion function, what it converts to.
    pub(crate) const fn conversion_target(&self) -> Option<&ConversionTarget> {
        match &self.special_name {
            Some(SpecialName::Conversion(target)) => Some(target),
            _ => None,
        }
    }

    pub(crate) const fn is_call_operator(&self) -> bool {
        matches!(self.special_name, Some(SpecialName::Call))
    }

    /// For a comparison operator or another overloaded operator, which one.
    pub(crate) const fn operator(&self) -> Option<CppOperator> {
        match self.special_name {
            Some(SpecialName::Operator(operator)) => Some(operator),
            _ => None,
        }
    }
}

/// How a member function takes the object it is called on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ObjectParameter {
    /// Whether this is a `void foo() &` or `void foo() &&` method. Recovered
    /// from the mangled name, because bindgen doesn't tell us; see
    /// [`crate::conversion::parse::CppRefQualifier`].
    pub(crate) ref_qualifier: CppRefQualifier,
    /// Whether C++ declared this member function `volatile`, which its `this`
    /// argument does not say.
    pub(crate) is_volatile: bool,
    /// Whether C++ declared this a C++23 explicit object member function,
    /// whose first parameter after bindgen's `this` is the object parameter.
    pub(crate) explicit_object: bool,
}

/// The C++ name of a function bindgen names by an identifier of its own,
/// because C++ names it by no identifier.
#[derive(Clone, Debug)]
pub enum SpecialName {
    /// A conversion function, by what it converts to: bindgen names every
    /// conversion function alike.
    Conversion(ConversionTarget),
    /// A call operator, which bindgen names `operator_call`.
    Call,
    /// A comparison operator or another overloaded operator bindgen generated
    /// under a reserved name, which C++ may name a function too. A non-member
    /// one is a method of the class one of its operands is by the time
    /// functions are analyzed.
    Operator(CppOperator),
}

/// The type a conversion function converts to, as C++ spells it.
#[derive(Clone, Debug)]
pub struct ConversionTarget {
    /// As the declaration wrote it, which is what names and messages use.
    pub(crate) written: String,
    /// The canonical type, fully qualified, which identifies the function: a
    /// typedef and the type it names declare conversion functions to one
    /// type.
    pub(crate) canonical: String,
    /// `canonical` read as a structure; `None` where it is not read back as
    /// clang printed it.
    pub(crate) canonical_type: Option<CppType>,
}

impl ConversionTarget {
    /// The target clang spelled `written` and `canonical`, read once here.
    pub(crate) fn new(written: String, canonical: String) -> Self {
        let canonical_type = conversion_names::read_target(&canonical);
        Self {
            written,
            canonical,
            canonical_type,
        }
    }

    /// The canonical type as generated C++ writes it after `operator`: see
    /// [`conversion_names::operator_spelling`].
    pub(crate) fn operator_spelling(&self) -> Result<String, conversion_names::NotAfterOperator> {
        conversion_names::operator_spelling(self.canonical_type.as_ref())
    }

    /// The canonical type, where generated C++ can write it after
    /// `operator`.
    pub(crate) fn operator_type(&self) -> Option<&CppType> {
        self.operator_spelling()
            .ok()
            .and(self.canonical_type.as_ref())
    }
}

/// Layers of analysis which may be applied to decorate each API.
/// See description of the purpose of this trait within `Api`.
pub trait AnalysisPhase: std::fmt::Debug {
    type TypedefAnalysis: std::fmt::Debug;
    type StructAnalysis: std::fmt::Debug;
    type FunAnalysis: std::fmt::Debug;
    type SubclassAnalysis: std::fmt::Debug;
}

/// No analysis has been applied to this API.
#[derive(std::fmt::Debug)]
pub struct NullPhase;

impl AnalysisPhase for NullPhase {
    type TypedefAnalysis = ();
    type StructAnalysis = ();
    type FunAnalysis = ();
    type SubclassAnalysis = ();
}

#[derive(Clone, Debug)]
pub enum TypedefKind {
    Use(Box<Type>),
    Type(Box<ItemType>),
}

/// Name information for an API. This includes the name by
/// which we know it in Rust, and its C++ name, which may differ.
#[derive(Clone, Hash, PartialEq, Eq)]
pub struct ApiName {
    pub(crate) name: QualifiedName,
    cpp_name: Option<CppOriginalName>,
}

impl ApiName {
    pub(crate) fn new(ns: &Namespace, id: Ident) -> Self {
        Self::new_from_qualified_name(QualifiedName::new(ns, id))
    }

    pub(crate) fn new_with_cpp_name(
        ns: &Namespace,
        id: Ident,
        cpp_name: Option<CppOriginalName>,
    ) -> Self {
        Self::new_from_qualified_name_and_cpp_name(QualifiedName::new(ns, id), cpp_name)
    }

    /// For callers which have already built the [`QualifiedName`] - typically
    /// because they needed it to look the C++ name up in the first place.
    pub(crate) const fn new_from_qualified_name_and_cpp_name(
        name: QualifiedName,
        cpp_name: Option<CppOriginalName>,
    ) -> Self {
        Self { name, cpp_name }
    }

    pub(crate) const fn new_from_qualified_name(name: QualifiedName) -> Self {
        Self::new_from_qualified_name_and_cpp_name(name, None)
    }

    pub(crate) fn new_in_root_namespace(id: Ident) -> Self {
        Self::new(&Namespace::new(), id)
    }

    /// Return the C++ name to use here, which will use the Rust
    /// name unless it's been overridden by a C++ name.
    pub(crate) fn cpp_name(&self) -> CppEffectiveName {
        CppEffectiveName::from_api_details(self.cpp_name.as_ref(), &self.name)
    }

    pub(crate) const fn cpp_name_if_present(&self) -> Option<&CppOriginalName> {
        self.cpp_name.as_ref()
    }

    /// Every C++ spelling by which one of the user's directives might name
    /// this API.
    ///
    /// Usually there is just the one. A *nested* type has two, because bindgen
    /// flattens the nesting: a `struct Inner` inside a `struct Outer` in
    /// namespace `ns` reaches us as `ns::Outer_Inner`, which is what we call it
    /// everywhere in Rust, while C++ itself calls it `ns::Outer::Inner`. Nobody
    /// writing `generate!`, `pod!` or `extern_cpp_type!` has any reason to know
    /// about the flattened spelling, so we accept either.
    /// See google/autocxx#1422.
    /// The spelling C++ itself uses, when that differs from the flattened one
    /// [`QualifiedName::to_cpp_name`] produces - that is, for a nested type.
    pub(crate) fn nested_cpp_spelling(&self) -> Option<String> {
        self.cpp_name
            .as_ref()
            .filter(|cpp_name| cpp_name.is_nested())
            .map(|cpp_name| {
                self.name
                    .get_namespace()
                    .name_of(cpp_name.for_original_name_map())
                    .written()
            })
    }

    /// The qualified C++ name of an item whose Rust name is not its C++ one:
    /// a variable or constant bindgen named after a keyword.
    pub(crate) fn renamed_cpp_spelling(&self) -> Option<String> {
        self.cpp_name
            .as_ref()
            .filter(|cpp_name| cpp_name.for_validation() != self.name.get_final_item())
            .map(|cpp_name| {
                self.name
                    .get_namespace()
                    .name_of(cpp_name.for_validation())
                    .written()
            })
    }

    /// The qualified C++ name of an item bindgen named after a Rust keyword by
    /// appending an underscore, which a directive may use for it.
    pub(crate) fn keyword_cpp_spelling(&self) -> Option<String> {
        self.renamed_cpp_spelling().filter(|_| {
            self.cpp_name.as_ref().is_some_and(|cpp_name| {
                let cpp_name = cpp_name.for_validation();
                // The suffix first: a C++ name need not be ident-shaped.
                self.name.get_final_item().strip_suffix('_') == Some(cpp_name)
                    && crate::types::validate_str_ok_for_rust(cpp_name).is_err()
            })
        })
    }

    pub(crate) fn cpp_spellings(&self) -> impl Iterator<Item = String> + '_ {
        std::iter::once(self.name.to_cpp_name()).chain(self.nested_cpp_spelling())
    }
}

/// The item a directive's spelling names, taken as
/// [`autocxx_parser::DirectiveSpelling::cpp`] gives it. A nested type answers
/// to the spelling C++ uses as well as to the flattened name we know it by.
///
/// Only nested types are held here: everything else answers to
/// [`QualifiedName::to_cpp_name`] alone, which is what
/// [`Self::is_on_allowlist`] falls back on.
pub struct NestedCppNames<'a> {
    config: &'a IncludeCppConfig,
    spellings: HashMap<QualifiedName, String>,
}

impl<'a> NestedCppNames<'a> {
    pub(crate) fn new<'n>(
        config: &'a IncludeCppConfig,
        names: impl Iterator<Item = &'n ApiName>,
    ) -> Self {
        Self {
            config,
            spellings: names
                .filter_map(|name| {
                    name.nested_cpp_spelling()
                        .map(|spelling| (name.name.clone(), spelling))
                })
                .collect(),
        }
    }

    /// Every C++ spelling this type answers to: the flattened name always,
    /// and the one C++ uses as well if the two differ.
    pub(crate) fn spellings<'s>(
        &'s self,
        name: &QualifiedName,
    ) -> impl Iterator<Item = String> + 's {
        std::iter::once(name.to_cpp_name()).chain(self.spellings.get(name).cloned())
    }

    /// `member` of the class one of [`Self::spellings`] writes as `spelling`,
    /// as a directive writes it.
    pub(crate) fn member_spelling(spelling: &str, member: &str) -> String {
        CppName::from_text(spelling, ScopeKind::Class)
            .member(member)
            .written()
    }

    /// Whether one of the user's allowlist directives names this type, by
    /// either of the spellings it answers to. See google/autocxx#1422.
    pub(crate) fn is_on_allowlist(&self, name: &QualifiedName) -> bool {
        self.spellings(name)
            .any(|spelling| self.config.is_on_allowlist(&spelling))
    }

    /// Whether `spelling` names this item, however either is spaced.
    pub(crate) fn answers_to(&self, name: &QualifiedName, spelling: &str) -> bool {
        self.spellings(name)
            .any(|own| same_cpp_name(&own, spelling))
    }

    /// The type a directive's `spelling` names: the nested type C++ spells
    /// that way, or else whatever the spelling reads as.
    pub(crate) fn name_for_spelling(&self, spelling: &str) -> QualifiedName {
        self.nested_name_for_spelling(spelling)
            .cloned()
            .unwrap_or_else(|| QualifiedName::new_from_cpp_name(spelling))
    }

    /// The nested type C++ spells as `spelling`, however either is spaced,
    /// if any.
    pub(crate) fn nested_name_for_spelling(&self, spelling: &str) -> Option<&QualifiedName> {
        self.spellings
            .iter()
            .find(|(_, nested)| same_cpp_name(nested, spelling))
            .map(|(name, _)| name)
    }
}

impl std::fmt::Debug for ApiName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.name)?;
        if let Some(cpp_name) = &self.cpp_name {
            write!(f, " (cpp={cpp_name})")?;
        }
        Ok(())
    }
}

/// A name representing a subclass.
/// This is a simple newtype wrapper which exists such that
/// we can consistently generate the names of the various subsidiary
/// types which are required both in C++ and Rust codegen.
#[derive(Clone, Hash, PartialEq, Eq, Debug)]
pub struct SubclassName(pub(crate) ApiName);

impl SubclassName {
    pub(crate) fn new(id: Ident) -> Self {
        Self(ApiName::new_in_root_namespace(id))
    }
    pub(crate) fn from_holder_name(id: &Ident) -> Self {
        Self::new(make_ident(id.to_string().strip_suffix("Holder").unwrap()))
    }
    pub(crate) fn id(&self) -> Ident {
        self.0.name.get_final_ident()
    }
    /// Generate the name for the 'Holder' type
    pub(crate) fn holder(&self) -> Ident {
        self.with_suffix("Holder")
    }
    /// Generate the name for the 'Cpp' type
    pub(crate) fn cpp(&self) -> QualifiedName {
        let id = self.with_suffix("Cpp");
        QualifiedName::new(self.0.name.get_namespace(), id)
    }
    pub(crate) fn cpp_remove_ownership(&self) -> Ident {
        self.with_suffix("Cpp_remove_ownership")
    }
    pub(crate) fn remove_ownership(&self) -> Ident {
        self.with_suffix("_remove_ownership")
    }
    fn with_suffix(&self, suffix: &str) -> Ident {
        make_ident(generated_names::subclass_item(
            self.0.name.get_final_item(),
            suffix,
        ))
    }
    pub(crate) fn get_trait_api_name(sup: &QualifiedName, method_name: &str) -> QualifiedName {
        QualifiedName::new(
            sup.get_namespace(),
            make_ident(generated_names::subclass_trait_item(
                sup.get_final_item(),
                method_name,
            )),
        )
    }
    /// The Rust name of the method on a subclass's peer class which calls the
    /// superclass implementation of `id` - `foo_super` for `foo`. Subclass
    /// authors write this, as `self.peer().foo_super(..)`, so it stays plain.
    /// Nothing else on the peer class can collide with it: the peer's C++
    /// overrides of the superclass's methods are called from C++ only.
    pub(crate) fn get_super_fn_name(superclass_namespace: &Namespace, id: &str) -> QualifiedName {
        let id = make_ident(generated_names::super_fn(id, ""));
        QualifiedName::new(superclass_namespace, id)
    }
    /// The C++ name of that same method, which has to differ: the peer class
    /// declares each of the superclass's virtual methods under its real C++
    /// name in order to override it, and one of those may well be called
    /// `foo_super` already. So this name carries an `autocxx` marker, and cxx
    /// bridges the two names with a `#[cxx_name]`.
    ///
    /// One marker is not by itself enough - a superclass is free to have a
    /// method called `foo_autocxx_super` too, and then the peer class would
    /// declare that name twice. So keep adding markers until `is_taken` says
    /// the name is free, which is what the Rust `_supers` trait does with the
    /// plain `foo_super` spelling. The caller owns that judgement because only
    /// it knows which names the peer class has already spoken for.
    pub(crate) fn get_cpp_super_fn_name(
        superclass_namespace: &Namespace,
        id: &str,
        is_taken: impl Fn(&str) -> bool,
    ) -> QualifiedName {
        let (name, _) = first_free_by(
            1,
            |marks| generated_names::super_fn_marked(id, marks),
            is_taken,
        );
        QualifiedName::new(superclass_namespace, make_ident(name))
    }
    pub(crate) fn get_methods_trait_name(superclass_name: &QualifiedName) -> QualifiedName {
        Self::with_qualified_name_suffix(superclass_name, "methods")
    }
    pub(crate) fn get_supers_trait_name(superclass_name: &QualifiedName) -> QualifiedName {
        Self::with_qualified_name_suffix(superclass_name, "supers")
    }
    /// The `_methods` trait of a `sync` subclass, or the plain one.
    pub(crate) fn methods_trait_name(superclass_name: &QualifiedName, sync: bool) -> QualifiedName {
        if sync {
            Self::with_qualified_name_suffix(superclass_name, "sync_methods")
        } else {
            Self::get_methods_trait_name(superclass_name)
        }
    }
    /// The `_supers` trait of a `sync` subclass, or the plain one.
    pub(crate) fn supers_trait_name(superclass_name: &QualifiedName, sync: bool) -> QualifiedName {
        if sync {
            Self::with_qualified_name_suffix(superclass_name, "sync_supers")
        } else {
            Self::get_supers_trait_name(superclass_name)
        }
    }

    fn with_qualified_name_suffix(name: &QualifiedName, suffix: &str) -> QualifiedName {
        let id = make_ident(generated_names::member_item(name.get_final_item(), suffix));
        QualifiedName::new(name.get_namespace(), id)
    }
}

/// Where the template arguments an [`Api::ConcreteType`] is named by came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConcreteProvenance {
    /// As bindgen wrote the instantiation: the arguments for the parameters
    /// its definition uses, under the names the header spelled them with.
    Written,
    /// Every argument of the specialization as clang's canonical type has
    /// it, read from bindgen's specialization marker. Only for a template
    /// [`crate::known_types::TypeDatabase::is_identity_template`] names.
    CanonicalSpecialization,
    /// As a `concrete!` directive wrote the instantiation, under the name it
    /// gave it.
    Directive,
}

/// The signature of a `std::function`, as C++ declares its types.
#[derive(Clone, Debug)]
pub struct FunctionValueCpp {
    pub params: Vec<DeclaredCppType>,
    /// `None` for `void`.
    pub ret: Option<DeclaredCppType>,
}

#[derive(std::fmt::Debug)]
/// Different types of API we might encounter.
///
/// This type is parameterized over an `ApiAnalysis`. This is any additional
/// information which we wish to apply to our knowledge of our APIs later
/// during analysis phases.
///
/// This is not as high-level as the equivalent types in `cxx` or `bindgen`,
/// because sometimes we pass on the `bindgen` output directly in the
/// Rust codegen output.
///
/// Any `syn` types represented in this `Api` type, or any of the types from
/// which it is composed, should be wrapped in `crate::minisyn` equivalents
/// to avoid excessively verbose `Debug` logging.
pub enum Api<T: AnalysisPhase> {
    /// A forward declaration, which we mustn't store in a `UniquePtr`.
    ForwardDeclaration {
        name: ApiName,
        /// If we found a problem parsing this forward declaration, we'll
        /// ephemerally store the error here, as opposed to immediately
        /// converting it to an `IgnoredItem`. That's because the
        /// `replace_hopeless_typedef_targets` analysis phase needs to spot
        /// cases where there was an error which was _also_ a forward declaration.
        /// That phase will then discard such `Api::ForwardDeclarations`
        /// and replace them with normal `Api::IgnoredItems`.
        err: Option<ConvertErrorWithContext>,
    },
    /// We found a typedef to something that we didn't fully understand.
    /// We'll treat it as an opaque unsized type.
    OpaqueTypedef {
        name: ApiName,
        /// Further store whether this was a typedef to a forward declaration.
        /// If so we can't allow it to live in a `UniquePtr`, just like a regular
        /// `Api::ForwardDeclaration`.
        forward_declaration: bool,
        /// What was wrong with the thing this typedef named, where we know.
        /// Anything which goes on to use the typedef has to be refused, and
        /// this is what it gets told - see
        /// [`ConvertErrorFromCpp::TypeContainingUngeneratableTypedef`].
        reason: Option<OpaqueTypedefReason>,
    },
    /// A synthetic type we've manufactured in order to
    /// concretize some templated C++ type.
    ConcreteType {
        name: ApiName,
        rs_definition: Option<Box<Type>>,
        cpp_definition: String,
        /// For a `std::function` autocxx made, its signature, from which
        /// generated C++ writes the definition: `cpp_definition` names the
        /// type and is compared as a person writes it.
        function_value: Option<Box<FunctionValueCpp>>,
        /// What this concrete type is, where it is an opaque holder we lower a
        /// template instantiation cxx cannot spell to. `None` for every other
        /// concrete type.
        holder_surface: Option<HolderSurface>,
        /// The special members and allocators autocxx synthesized for this
        /// instantiation, which the garbage collector must keep alongside it.
        /// A method is a garbage-collection root only where its type is named
        /// by an allowlist directive, and a concrete type usually is not: the
        /// user names the typedef which resolves to it. Empty until
        /// [`crate::conversion::analysis::constructor_deps::decorate_types_with_constructor_deps`],
        /// as for the same field on a struct.
        constructor_and_allocator_deps: Vec<QualifiedName>,
        /// A template argument of this instantiation which the header only
        /// declares, if there is one.
        ///
        /// Such an instantiation is a complete type - it can be named, and
        /// referred to - but whether its destructor can be instantiated
        /// depends on what the template does with the argument, and nothing
        /// autocxx sees says which. Anything which would instantiate that
        /// destructor is therefore withheld: see
        /// [`ConvertErrorFromCpp::InstantiationOnIncompleteType`].
        incomplete_argument: Option<QualifiedName>,
        /// Where the template arguments this instantiation is named by came
        /// from.
        provenance: ConcreteProvenance,
        /// For an instantiation of a standard container which gets
        /// operations with no directive, what its element is. `None` for any
        /// other concrete type, and until function analysis settles it.
        std_container: Option<Box<StdContainerFacts>>,
    },
    /// A simple note that we want to make a constructor for
    /// a `std::string` on the heap.
    StringConstructor { name: ApiName },
    /// A function. May include some analysis.
    Function {
        name: ApiName,
        fun: Box<FuncToConvert>,
        analysis: T::FunAnalysis,
    },
    /// A constant.
    Const {
        name: ApiName,
        const_item: ItemConst,
        /// Written into the output as `const_item` rather than re-exported
        /// from the bindgen mod: an enumerator of an anonymous enum, retyped
        /// as its integer, since nothing outside the bindgen mod names the
        /// enum.
        written: bool,
        /// The static data member this is, presented as an associated
        /// constant of its class rather than under bindgen's name for it.
        member: Option<Box<StaticMember>>,
    },
    /// A variable with static storage duration: either a C++ variable at
    /// namespace scope, or a static data member of a class. `bindgen`
    /// declares these as `extern "C"` statics inside the mod we emit
    /// verbatim, so all we have to do is re-export them - see
    /// google/autocxx#93.
    Static {
        name: ApiName,
        /// The C++ type of the variable, if it is a type which `autocxx`
        /// itself generates (as opposed to a plain Rust type such as
        /// `std::os::raw::c_int`, which `bindgen` emits directly). We record
        /// it so that the garbage collector keeps that type alive, and so
        /// that we can insist it is POD before re-exporting the variable.
        cpp_ty: Option<QualifiedName>,
        /// Whether the identifier `bindgen` gave the variable is also the name
        /// C++ knows it by. It is not for a static data member, whose name
        /// `bindgen` flattens into the enclosing namespace: `Anna::HELD`
        /// arrives as `Anna_HELD`, which names nothing in C++. Nothing needs
        /// the C++ name to re-export the variable - `bindgen`'s declaration
        /// carries the mangled symbol - but the getter we generate for a
        /// variable of non-POD type has to write the name out.
        name_is_cpp_name: bool,
        /// The static data member this is, reached through accessors on its
        /// class rather than under bindgen's name for it.
        member: Option<Box<StaticMember>>,
        /// How Rust reaches the variable.
        reach: VariableReach,
    },
    /// A typedef found in the bindgen output which we wish
    /// to pass on in our output
    Typedef {
        name: ApiName,
        item: TypedefKind,
        old_tyname: Option<QualifiedName>,
        analysis: T::TypedefAnalysis,
    },
    /// An enum encountered in the
    /// `bindgen` output.
    Enum { name: ApiName, item: EnumDefinition },
    /// A struct encountered in the
    /// `bindgen` output.
    Struct {
        name: ApiName,
        details: Box<StructDetails>,
        analysis: T::StructAnalysis,
    },
    /// A C type the generated C++ has to typedef for itself, because cxx has
    /// no spelling of its own for it: the variable-length integers (`int`,
    /// `unsigned long`), `void`, and the C++ character types (`char16_t`,
    /// `char32_t`, `char8_t`, `wchar_t`). See `KnownTypes::as_ctype`
    /// for which types those are; `typename` is the canonical name to declare
    /// it under, which need not be the alias it reached us as.
    CType {
        name: ApiName,
        typename: QualifiedName,
    },
    /// Some item which couldn't be processed by autocxx for some reason.
    /// We will have emitted a warning message about this, but we want
    /// to mark that it's ignored so that we don't attempt to process
    /// dependent items.
    IgnoredItem {
        name: ApiName,
        err: ConvertErrorFromCpp,
        note: Note,
    },
    /// A Rust type which is not a C++ type.
    RustType { name: ApiName, path: RustPath },
    /// A function for the 'extern Rust' block which is not a C++ type.
    RustFn {
        name: ApiName,
        details: RustFun,
        deps: Vec<QualifiedName>,
    },
    /// Some function for the extern "Rust" block.
    RustSubclassFn {
        name: ApiName,
        subclass: SubclassName,
        details: Box<RustSubclassFnDetails>,
    },
    /// A Rust subclass of a C++ class.
    Subclass {
        name: SubclassName,
        superclass: QualifiedName,
        analysis: T::SubclassAnalysis,
    },
    /// Contributions to the traits representing superclass methods that we might
    /// subclass in Rust.
    SubclassTraitItem {
        name: ApiName,
        details: SuperclassMethod,
    },
    /// A type which we shouldn't ourselves generate, but can use in functions
    /// and so-forth by referring to some definition elsewhere.
    ExternCppType {
        name: ApiName,
        details: ExternCppType,
        pod: bool,
        /// What this block's headers define it as.
        definition: ImportedDefinition,
        /// The instantiation this block declares `name` a typedef of, where
        /// the headers do not declare it.
        instantiation_typedef: Option<String>,
    },
}

/// What the headers of a block taking a type with `extern_cpp_type!` define
/// it as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportedDefinition {
    Class,
    /// An enum, as bindgen wrote it from this block's headers.
    Enum(Box<EnumDefinition>),
    /// An instantiation of a class template, which the importing block
    /// recognises however a signature spells it. Its Rust type is the
    /// defining block's, which may be owned only where that block made
    /// ownership support for it.
    Instantiation,
    /// Anything else, or nothing.
    Other,
}

#[derive(Debug)]
pub struct RustSubclassFnDetails {
    pub(crate) params: Punctuated<FnArg, Comma>,
    pub(crate) ret: ReturnType,
    pub(crate) cpp_impl: CppFunction,
    pub(crate) method_name: Ident,
    pub(crate) superclass: QualifiedName,
    pub(crate) receiver_mutability: ReceiverMutability,
    pub(crate) dependencies: Vec<QualifiedName>,
    pub(crate) requires_unsafe: UnsafetyNeeded,
    /// The C++ name of the peer class's `_super` helper for this method, or
    /// `None` if it doesn't get one - see
    /// [`SuperclassMethod::has_super_helper`].
    ///
    /// Settled during analysis rather than recomputed at codegen, because the
    /// same name also has to appear in the cxx bridge as a `#[cxx_name]`: two
    /// derivations of it could disagree, and then Rust would call a C++
    /// function which doesn't exist.
    pub(crate) cpp_super_fn_name: Option<Ident>,
    /// Whether C++ declares the method `noreturn`, so that C++ calling it
    /// assumes it never returns: the call aborts should the Rust one return.
    pub(crate) never_returns: bool,
}

#[derive(Clone, Debug)]
pub enum UnsafetyNeeded {
    None,
    JustBridge,
    Always,
}

impl<T: AnalysisPhase> Api<T> {
    pub(crate) const fn name_info(&self) -> &ApiName {
        match self {
            Self::ForwardDeclaration { name, .. } => name,
            Self::OpaqueTypedef { name, .. } => name,
            Self::ConcreteType { name, .. } => name,
            Self::StringConstructor { name } => name,
            Self::Function { name, .. } => name,
            Self::Const { name, .. } => name,
            Self::Static { name, .. } => name,
            Self::Typedef { name, .. } => name,
            Self::Enum { name, .. } => name,
            Self::Struct { name, .. } => name,
            Self::CType { name, .. } => name,
            Self::IgnoredItem { name, .. } => name,
            Self::RustType { name, .. } => name,
            Self::RustFn { name, .. } => name,
            Self::RustSubclassFn { name, .. } => name,
            Self::Subclass { name, .. } => &name.0,
            Self::SubclassTraitItem { name, .. } => name,
            Self::ExternCppType { name, .. } => name,
        }
    }

    /// The name of this API as used in Rust code.
    /// For types, it's important that this never changes, since
    /// functions or other types may refer to this.
    /// Yet for functions, this may not actually be the name
    /// used in the [`cxx::bridge`] mod -  see
    /// [`Api<FnAnalysis>::cxxbridge_name`]
    pub(crate) const fn name(&self) -> &QualifiedName {
        &self.name_info().name
    }

    /// The name recorded for use in C++, if and only if
    /// it differs from Rust.
    pub(crate) const fn cpp_name(&self) -> Option<&CppOriginalName> {
        self.name_info().cpp_name.as_ref()
    }

    /// The name for use in C++, whether or not it differs
    /// from Rust.
    pub(crate) fn effective_cpp_name(&self) -> CppEffectiveName {
        self.name_info().cpp_name()
    }

    /// If this API turns out to have the same `QualifiedName` as another,
    /// whether it's OK to just discard it?
    ///
    /// A variable can clash with a type of the same name - C++ allows
    /// `struct stat {...}; extern struct stat stat;` and `bindgen` calls both
    /// of them `stat` - and in that case we would much rather keep the type,
    /// since other APIs may depend on it.
    ///
    /// [`ApiVec::push`] only asks this of the API being added, so the answer
    /// keeps the type only if the type was added first. It always is:
    /// `ParseBindgen::parse_mod_items` pushes each struct as it walks the mod,
    /// and hands over the mod's variables afterwards, in
    /// `ParseForeignMod::finished`.
    ///
    /// The tests for this live in `apivec`, not the integration suite, because
    /// such a header can't get as far as Rust: our generated C++ names a type
    /// without the `struct` tag which would rescue it, so
    /// `autocxx_new_appropriately<stat>` and cxx's `is_complete<::stat>` both
    /// resolve to the variable and fail to compile. That is true whether or not we make an [`Api`] for
    /// the variable at all, so it's a separate limitation of our C++ codegen.
    ///
    /// [`ApiVec::push`]: crate::conversion::apivec::ApiVec::push
    pub(crate) const fn discard_duplicates(&self) -> bool {
        matches!(self, Self::IgnoredItem { .. } | Self::Static { .. })
    }

    pub(crate) fn valid_types(&self) -> Box<dyn Iterator<Item = QualifiedName>> {
        match self {
            Self::Subclass { name, .. } => Box::new(
                vec![
                    self.name().clone(),
                    QualifiedName::new(&Namespace::new(), name.holder()),
                    name.cpp(),
                ]
                .into_iter(),
            ),
            _ => Box::new(std::iter::once(self.name().clone())),
        }
    }
}

pub type UnanalyzedApi = Api<NullPhase>;

impl<T: AnalysisPhase> Api<T> {
    pub(crate) fn typedef_unchanged(
        name: ApiName,
        item: TypedefKind,
        old_tyname: Option<QualifiedName>,
        analysis: T::TypedefAnalysis,
    ) -> Result<Box<dyn Iterator<Item = Self>>, ConvertErrorWithContext>
    where
        T: 'static,
    {
        Ok(Box::new(std::iter::once(Self::Typedef {
            name,
            item,
            old_tyname,
            analysis,
        })))
    }

    pub(crate) fn struct_unchanged(
        name: ApiName,
        details: Box<StructDetails>,
        analysis: T::StructAnalysis,
    ) -> Result<Box<dyn Iterator<Item = Self>>, ConvertErrorWithContext>
    where
        T: 'static,
    {
        Ok(Box::new(std::iter::once(Self::Struct {
            name,
            details,
            analysis,
        })))
    }

    pub(crate) fn fun_unchanged(
        name: ApiName,
        fun: Box<FuncToConvert>,
        analysis: T::FunAnalysis,
    ) -> Result<Box<dyn Iterator<Item = Self>>, ConvertErrorWithContext>
    where
        T: 'static,
    {
        Ok(Box::new(std::iter::once(Self::Function {
            name,
            fun,
            analysis,
        })))
    }

    pub(crate) fn enum_unchanged(
        name: ApiName,
        item: EnumDefinition,
    ) -> Result<Box<dyn Iterator<Item = Self>>, ConvertErrorWithContext>
    where
        T: 'static,
    {
        Ok(Box::new(std::iter::once(Self::Enum { name, item })))
    }

    pub(crate) fn subclass_unchanged(
        name: SubclassName,
        superclass: QualifiedName,
        analysis: T::SubclassAnalysis,
    ) -> Result<Box<dyn Iterator<Item = Self>>, ConvertErrorWithContext>
    where
        T: 'static,
    {
        Ok(Box::new(std::iter::once(Self::Subclass {
            name,
            superclass,
            analysis,
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::{is_named_by_directive, Explicitness, FunctionFacts, SubclassName};
    use crate::types::{Namespace, QualifiedName};
    use std::collections::HashSet;

    /// The names `concrete!` chose, at the root, and nothing else.
    #[test]
    fn named_by_directive_is_the_chosen_name_at_the_root() {
        let config: autocxx_parser::IncludeCppConfig = syn::parse_quote! {
            concrete!("std::set<Item>", ItemSet)
        };
        assert!(is_named_by_directive(
            &QualifiedName::new_from_cpp_name("ItemSet"),
            &config
        ));
        assert!(!is_named_by_directive(
            &QualifiedName::new_from_cpp_name("ns::ItemSet"),
            &config
        ));
        assert!(!is_named_by_directive(
            &QualifiedName::new_from_cpp_name("std_set_Item_AutocxxConcrete"),
            &config
        ));
    }

    /// The escape which keeps a peer class's `_super` helper clear of the
    /// superclass method names the peer also has to declare.
    #[test]
    fn cpp_super_fn_name_dodges_names_already_spoken_for() {
        let taken: HashSet<&str> = ["foo_autocxx_super", "foo_autocxx_autocxx_super"]
            .into_iter()
            .collect();
        let name = |id| {
            SubclassName::get_cpp_super_fn_name(&Namespace::new(), id, |c| taken.contains(c))
                .get_final_item()
                .to_string()
        };
        // Nothing in the way: one marker is enough.
        assert_eq!(name("bar"), "bar_autocxx_super");
        // Two names in the way, so it takes three markers to get clear.
        assert_eq!(name("foo"), "foo_autocxx_autocxx_autocxx_super");
    }

    /// A function the generated C++ cannot link to or cannot define reads
    /// as deleted to the rules which ask whether it may be called.
    #[test]
    fn uncallable_functions_read_as_deleted_to_callers() {
        let callers = |facts: FunctionFacts| facts.explicitness_for_callers();
        assert_eq!(callers(FunctionFacts::default()), None);
        assert_eq!(
            callers(FunctionFacts {
                hidden_elsewhere: true,
                ..FunctionFacts::default()
            }),
            Some(Explicitness::Deleted)
        );
        assert_eq!(
            callers(FunctionFacts {
                inline_without_definition: true,
                ..FunctionFacts::default()
            }),
            Some(Explicitness::Deleted)
        );
        assert_eq!(
            callers(FunctionFacts {
                is_deleted: Some(Explicitness::Defaulted),
                ..FunctionFacts::default()
            }),
            Some(Explicitness::Defaulted)
        );
    }
}
